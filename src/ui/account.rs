//! The warframe.market account: sign-in, the account's orders, and the
//! requests that change them.
//!
//! Interactive actions (sign-in, posting, editing, repricing, deleting) run on
//! a priority worker that pauses background quote lookups and pipelines bulk
//! requests across up to 3 concurrent connections sharing `wfm::pace()`.
//! Background quote lookups run on a separate 3-thread pool so network RTT is
//! overlapped with the API rate limit and never blocks account actions.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use ahash::{AHashMap, AHashSet};
use eframe::egui::{self, RichText};

use super::Live;
use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, fmt_plat};
use crate::bincache;
use crate::market::LiveOrders;
use crate::model::MarketKey;
use crate::trades::{self, OrderAction, SetRecipes, Trade};
use crate::wfm::{self, Draft, ItemIndex, MyOrder, Patch, Session, User};

const WORKER_CONCURRENCY: usize = 3;
const MAX_TRADE_HISTORY: usize = 10;

fn auto_sync_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("auto_trade_sync")
}

fn load_auto_sync() -> bool {
    match std::fs::read_to_string(auto_sync_path()) {
        Ok(s) => s.trim() != "0",
        Err(_) => true,
    }
}

fn save_auto_sync(enabled: bool) {
    bincache::write_atomic(&auto_sync_path(), if enabled { b"1" } else { b"0" });
}

/// Summary of automatic warframe.market updates performed for one completed trade.
#[derive(Clone, Debug)]
pub struct TradeSyncReport {
    pub partner: String,
    pub platinum: u64,
    pub applied: Vec<String>,
    pub errors: Vec<String>,
}

impl TradeSyncReport {
    pub fn summary(&self) -> String {
        let mut head = if self.partner.is_empty() {
            "Trade detected".to_owned()
        } else {
            format!("Trade with {}", self.partner)
        };
        if self.platinum > 0 {
            head.push_str(&format!(" (+{}p)", self.platinum));
        }
        if !self.applied.is_empty() {
            format!("{head}  ·  {}", self.applied.join(", "))
        } else if !self.errors.is_empty() {
            format!("{head}  ·  failed to update listings")
        } else {
            head
        }
    }
}

/// An item variant to price: slug, rank and subtype.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct QuoteKey {
    pub slug: String,
    pub rank: Option<u64>,
    pub subtype: Option<String>,
}

impl From<&MarketKey> for QuoteKey {
    fn from(k: &MarketKey) -> Self {
        Self {
            slug: k.slug.clone(),
            rank: k.rank,
            subtype: k.subtype.map(str::to_owned),
        }
    }
}

/// The cheapest sell order from a player in game, other than you.
pub enum Quote {
    Loading,
    /// `None` when nobody in game sells the item.
    Lowest(Option<u64>),
    Failed(String),
}

impl Quote {
    /// One platinum under the cheapest seller in game.
    pub fn suggested(&self) -> Option<u64> {
        match self {
            Self::Lowest(Some(p)) => Some(wfm::undercut(*p)),
            _ => None,
        }
    }
}

/// A sell order to post, or to apply to the existing order `existing`.
#[derive(Clone, Debug)]
pub struct SellLine {
    pub name: String,
    pub draft: Draft,
    pub existing: Option<String>,
}

/// An existing order to change.
#[derive(Clone, Debug)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub key: QuoteKey,
}

enum Op {
    Resume(String),
    SignIn(String, String),
    Token(String),
    SignOut,
    Orders,
    Sell(Vec<SellLine>),
    Update(Vec<(Target, Patch)>),
    Reprice(Vec<(Target, u64)>),
    Delete(Vec<Target>),
    SyncTrade {
        trade: Trade,
        sets: Arc<SetRecipes>,
    },
}

enum Msg {
    SignedIn(User, u64),
    AuthFailed(String),
    SignedOut(u64),
    Items(Arc<ItemIndex>),
    Orders(Result<Vec<MyOrder>, String>),
    OrderUpsert(MyOrder),
    OrderRemoved(String),
    Quote(u64, QuoteKey, Result<Option<u64>, String>),
    Progress(usize),
    Finished(String, Vec<String>),
    TradeSynced(TradeSyncReport),
}

/// A bulk action in progress.
pub struct Job {
    pub label: String,
    pub done: usize,
    pub total: usize,
}

struct QuoteState {
    pending: VecDeque<(u64, QuoteKey)>,
    in_queue: AHashSet<QuoteKey>,
    generation: u64,
    paused: usize,
    user_id: String,
    platform: String,
    crossplay: bool,
    closed: bool,
}

struct QuotePool {
    state: Mutex<QuoteState>,
    cvar: Condvar,
}

impl QuotePool {
    fn new() -> Self {
        Self {
            state: Mutex::new(QuoteState {
                pending: VecDeque::new(),
                in_queue: AHashSet::new(),
                generation: 0,
                paused: 0,
                user_id: String::new(),
                platform: "pc".to_owned(),
                crossplay: true,
                closed: false,
            }),
            cvar: Condvar::new(),
        }
    }

    fn generation(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).generation
    }

    fn set_user(&self, user: Option<&User>) -> u64 {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.generation = st.generation.wrapping_add(1);
        st.pending.clear();
        st.in_queue.clear();
        match user {
            Some(u) => {
                st.user_id = u.id.clone();
                st.platform = u.platform.clone();
                st.crossplay = u.crossplay;
            }
            None => {
                st.user_id.clear();
                st.platform = "pc".to_owned();
                st.crossplay = true;
            }
        }
        st.generation
    }

    fn cancel_pending(&self) -> u64 {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.generation = st.generation.wrapping_add(1);
        st.pending.clear();
        st.in_queue.clear();
        st.generation
    }

    fn enqueue(&self, keys: Vec<QuoteKey>) -> u64 {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = st.generation;
        for k in keys {
            if st.in_queue.insert(k.clone()) {
                st.pending.push_back((epoch, k));
            }
        }
        self.cvar.notify_all();
        epoch
    }

    fn pause(self: &Arc<Self>) -> PauseGuard {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.paused += 1;
        }
        PauseGuard {
            pool: Arc::clone(self),
        }
    }

    fn close(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        st.pending.clear();
        st.in_queue.clear();
        self.cvar.notify_all();
    }
}

struct PauseGuard {
    pool: Arc<QuotePool>,
}

impl Drop for PauseGuard {
    fn drop(&mut self) {
        let mut st = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
        st.paused = st.paused.saturating_sub(1);
        if st.paused == 0 {
            self.pool.cvar.notify_all();
        }
    }
}

pub struct Account {
    ops: Sender<Op>,
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    quote_pool: Arc<QuotePool>,
    quote_gen: u64,
    pub user: Option<User>,
    /// A sign-in or token check is running.
    pub signing_in: bool,
    pub auth_error: Option<String>,
    pub items: Option<Arc<ItemIndex>>,
    pub orders: Option<Vec<MyOrder>>,
    /// Index of `orders` by `item_id` for O(1) `my_order()` lookups.
    order_idx: AHashMap<String, Vec<usize>>,
    order_idx_built: bool,
    /// Bumped whenever `orders`, `items`, or sign-in state changes.
    pub revision: u64,
    pub orders_loading: bool,
    pub orders_error: Option<String>,
    pub quotes: AHashMap<QuoteKey, Quote>,
    /// When the most recent quote arrived, for displaying freshness.
    pub quotes_updated_at: Option<Instant>,
    pub job: Option<Job>,
    /// What the last bulk action did, and what failed.
    pub result: Option<(String, Vec<String>)>,
    /// Automatically remove or decrement matching sell orders when a trade completes.
    pub auto_sync_trades: bool,
    /// Dismissible notice for the most recent automatic trade update.
    pub trade_banner: Option<TradeSyncReport>,
    /// Recent automatic trade updates in this session (newest first).
    pub trade_history: VecDeque<TradeSyncReport>,
    /// The sell form of the item detail panels.
    form: Option<Form>,
}

impl Drop for Account {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.quote_pool.close();
    }
}

struct Form {
    key: QuoteKey,
    sell: bool,
    since: Instant,
    platinum: u64,
    quantity: u64,
    /// The price was typed, so a quote arriving later leaves it alone.
    touched: bool,
}

impl Account {
    pub fn new(ctx: &egui::Context) -> Self {
        let (ops, op_rx) = channel();
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let quote_pool = Arc::new(QuotePool::new());

        for _ in 0..WORKER_CONCURRENCY {
            let pool = Arc::clone(&quote_pool);
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || quote_worker(pool, tx, ctx));
        }

        let worker_cancel = Arc::clone(&cancel);
        let worker_pool = Arc::clone(&quote_pool);
        let worker_ctx = ctx.clone();
        std::thread::spawn(move || action_worker(op_rx, tx, worker_ctx, worker_cancel, worker_pool));

        Self {
            ops,
            rx,
            cancel,
            quote_pool,
            quote_gen: 0,
            user: None,
            signing_in: false,
            auth_error: None,
            items: None,
            orders: None,
            order_idx: AHashMap::new(),
            order_idx_built: false,
            revision: 0,
            orders_loading: false,
            orders_error: None,
            quotes: AHashMap::new(),
            quotes_updated_at: None,
            job: None,
            result: None,
            auto_sync_trades: load_auto_sync(),
            trade_banner: None,
            trade_history: VecDeque::new(),
            form: None,
        }
    }

    /// Signs in with the token the last session saved, if any.
    pub fn resume_saved(&mut self) {
        if let Some(t) = wfm::saved_token() {
            self.signing_in = true;
            self.orders_loading = true;
            let _ = self.ops.send(Op::Resume(t));
        }
    }

    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::SignedIn(u, epoch) => {
                    self.signing_in = false;
                    self.auth_error = None;
                    self.user = Some(u);
                    self.orders_loading = self.orders.is_none();
                    // Quotes leave out your own orders and use your account's
                    // platform/crossplay setting, so ask again.
                    self.quote_gen = epoch;
                    self.quotes.clear();
                    self.quotes_updated_at = None;
                }
                Msg::AuthFailed(e) => {
                    self.signing_in = false;
                    self.orders_loading = false;
                    self.auth_error = Some(e);
                }
                Msg::SignedOut(epoch) => {
                    self.user = None;
                    self.orders = None;
                    self.order_idx.clear();
                    self.order_idx_built = false;
                    self.revision = self.revision.wrapping_add(1);
                    self.orders_error = None;
                    self.orders_loading = false;
                    self.quote_gen = epoch;
                    self.quotes.clear();
                    self.quotes_updated_at = None;
                }
                Msg::Items(i) => {
                    self.items = Some(i);
                    self.revision = self.revision.wrapping_add(1);
                }
                Msg::Orders(res) => {
                    self.orders_loading = false;
                    match res {
                        Ok(o) => {
                            self.rebuild_order_index(&o);
                            self.orders = Some(o);
                            self.orders_error = None;
                            self.revision = self.revision.wrapping_add(1);
                        }
                        Err(e) => self.orders_error = Some(e),
                    }
                }
                Msg::OrderUpsert(order) => {
                    self.upsert_order(order);
                }
                Msg::OrderRemoved(id) => {
                    self.remove_order(&id);
                }
                Msg::Quote(epoch, key, res) => {
                    if epoch != self.quote_gen {
                        continue;
                    }
                    let q = match res {
                        Ok(p) => {
                            self.quotes_updated_at = Some(Instant::now());
                            Quote::Lowest(p)
                        }
                        Err(e) => Quote::Failed(e),
                    };
                    self.quotes.insert(key, q);
                }
                Msg::Progress(done) => {
                    if let Some(j) = &mut self.job {
                        j.done = done;
                    }
                }
                Msg::Finished(summary, errors) => {
                    self.job = None;
                    self.result = Some((summary, errors));
                }
                Msg::TradeSynced(report) => {
                    self.trade_banner = Some(report.clone());
                    self.trade_history.push_front(report);
                    while self.trade_history.len() > MAX_TRADE_HISTORY {
                        self.trade_history.pop_back();
                    }
                }
            }
        }
    }

    pub fn sign_in(&mut self, email: &str, password: &str) {
        self.signing_in = true;
        self.auth_error = None;
        let _ = self.ops.send(Op::SignIn(email.to_owned(), password.to_owned()));
    }

    pub fn use_token(&mut self, token: &str) {
        self.signing_in = true;
        self.auth_error = None;
        let _ = self.ops.send(Op::Token(token.to_owned()));
    }

    pub fn sign_out(&mut self) {
        self.cancel_job();
        self.quote_gen = self.quote_pool.cancel_pending();
        self.quotes.clear();
        self.quotes_updated_at = None;
        let _ = self.ops.send(Op::SignOut);
    }

    pub fn reload_orders(&mut self) {
        if self.user.is_some() && !self.orders_loading {
            self.orders_loading = true;
            let _ = self.ops.send(Op::Orders);
        }
    }

    /// Cancels any pending quote fetches and clears fetched quotes so the next
    /// render asks warframe.market for fresh live prices.
    pub fn clear_quotes(&mut self) {
        self.quote_gen = self.quote_pool.cancel_pending();
        self.quotes.clear();
        self.quotes_updated_at = None;
    }

    /// Drops unfetched pending quote requests without discarding quotes that
    /// have already arrived. Used when switching Listings sub-tabs so the newly
    /// opened tab starts quoting immediately.
    pub fn cancel_pending_quotes(&mut self) {
        self.quote_gen = self.quote_pool.cancel_pending();
        self.quotes.retain(|_, q| !matches!(q, Quote::Loading));
    }

    /// Asks for the cheapest in-game seller of each key without a quote.
    /// `force` cancels pending quotes and asks again for every given key.
    pub fn request_quotes(&mut self, keys: impl IntoIterator<Item = QuoteKey>, force: bool) {
        if force {
            self.quote_gen = self.quote_pool.cancel_pending();
            self.quotes.retain(|_, q| !matches!(q, Quote::Loading));
            self.quotes_updated_at = None;
        }
        let keys: Vec<QuoteKey> = keys
            .into_iter()
            .filter(|k| match self.quotes.get(k) {
                None => true,
                Some(Quote::Loading) => force,
                Some(_) => force,
            })
            .collect();
        if keys.is_empty() {
            return;
        }
        for k in &keys {
            self.quotes.insert(k.clone(), Quote::Loading);
        }
        self.quote_gen = self.quote_pool.enqueue(keys);
    }

    fn start(&mut self, label: &str, total: usize, op: Op) {
        if total == 0 {
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.result = None;
        self.job = Some(Job {
            label: label.to_owned(),
            done: 0,
            total,
        });
        let _ = self.ops.send(op);
    }

    pub fn sell(&mut self, lines: Vec<SellLine>) {
        let n = lines.len();
        self.start("Posting listings", n, Op::Sell(lines));
    }

    pub fn update(&mut self, changes: Vec<(Target, Patch)>) {
        let n = changes.len();
        self.start("Updating listings", n, Op::Update(changes));
    }

    /// Sets each order to 1p under the cheapest seller in game.
    pub fn reprice(&mut self, targets: Vec<(Target, u64)>) {
        let n = targets.len();
        self.start("Repricing listings", n, Op::Reprice(targets));
    }

    pub fn delete(&mut self, targets: Vec<Target>) {
        let n = targets.len();
        self.start("Removing listings", n, Op::Delete(targets));
    }

    pub fn set_auto_sync_trades(&mut self, enabled: bool) {
        self.auto_sync_trades = enabled;
        save_auto_sync(enabled);
    }

    /// Reconciles a completed in-game trade against the account's active sell
    /// orders on warframe.market when auto-sync is enabled and signed in.
    pub fn sync_trade(&mut self, trade: Trade, sets: Arc<SetRecipes>) {
        if !self.auto_sync_trades || self.user.is_none() || trade.offered.is_empty() {
            return;
        }
        let _ = self.ops.send(Op::SyncTrade { trade, sets });
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Stops a bulk action after the requests in flight.
    pub fn cancel_job(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn rebuild_order_index(&mut self, orders: &[MyOrder]) {
        self.order_idx = index_orders(orders);
        self.order_idx_built = true;
    }

    fn upsert_order(&mut self, order: MyOrder) {
        let orders = self.orders.get_or_insert_with(Vec::new);
        if let Some(slot) = orders.iter_mut().find(|o| o.id == order.id) {
            *slot = order;
        } else {
            orders.push(order);
        }
        self.order_idx = index_orders(orders);
        self.order_idx_built = true;
        self.revision = self.revision.wrapping_add(1);
    }

    fn remove_order(&mut self, id: &str) {
        let Some(orders) = &mut self.orders else {
            return;
        };
        let before = orders.len();
        orders.retain(|o| o.id != id);
        if orders.len() == before {
            return;
        }
        self.order_idx = index_orders(orders);
        self.order_idx_built = true;
        self.revision = self.revision.wrapping_add(1);
    }

    /// The account's sell order for an item variant.
    pub fn sell_order(&self, key: &QuoteKey) -> Option<&MyOrder> {
        self.my_order(key, true)
    }

    /// The account's sell or buy order for an item variant (O(1) via `order_idx`).
    pub fn my_order(&self, key: &QuoteKey, sell: bool) -> Option<&MyOrder> {
        let id = &self.items.as_ref()?.by_slug(&key.slug)?.id;
        let orders = self.orders.as_ref()?;
        let matches = |o: &&MyOrder| {
            o.sell == sell
                && &o.item_id == id
                && (key.rank.is_none() || o.rank == key.rank)
                && (key.subtype.is_none() || o.subtype == key.subtype)
        };
        if self.order_idx_built {
            let indices = self.order_idx.get(id)?;
            return indices
                .iter()
                .filter_map(|&i| orders.get(i))
                .find(|o| matches(o));
        }
        orders.iter().find(matches)
    }

    /// The name and variant key of an order's item.
    pub fn order_item(&self, o: &MyOrder) -> (String, Option<QuoteKey>) {
        match self.items.as_ref().and_then(|i| i.by_id(&o.item_id)) {
            Some(it) => (
                it.name.clone(),
                Some(QuoteKey {
                    slug: it.slug.clone(),
                    rank: o.rank,
                    subtype: o.subtype.clone(),
                }),
            ),
            None => (o.item_id.clone(), None),
        }
    }

    /// Progress of the running bulk action and the result of the last one.
    pub fn job_status(&mut self, ui: &mut egui::Ui) {
        if let Some(j) = &self.job {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{} {} of {}", j.label, (j.done + 1).min(j.total), j.total));
                if ui.small_button("Cancel").clicked() {
                    self.cancel_job();
                }
            });
            ui.add(egui::ProgressBar::new(j.done as f32 / j.total.max(1) as f32).desired_height(6.0));
            return;
        }
        let mut dismiss = false;
        if let Some((summary, errors)) = &self.result {
            ui.horizontal_wrapped(|ui| {
                let color = if errors.is_empty() { GOOD } else { BAD };
                ui.label(RichText::new(summary).color(color));
                dismiss = ui.small_button("Dismiss").clicked();
            });
            for e in errors.iter().take(12) {
                ui.label(RichText::new(e).size(12.5).color(BAD));
            }
            if errors.len() > 12 {
                ui.label(RichText::new(format!("and {} more", errors.len() - 12)).size(12.5).color(BAD));
            }
        }
        if dismiss {
            self.result = None;
        }
    }
}

fn index_orders(orders: &[MyOrder]) -> AHashMap<String, Vec<usize>> {
    let mut idx: AHashMap<String, Vec<usize>> = AHashMap::new();
    for (i, o) in orders.iter().enumerate() {
        idx.entry(o.item_id.clone()).or_default().push(i);
    }
    idx
}

/// Most a buy order asks for in one form.
const MAX_BUY_QUANTITY: u64 = 999;

/// The sell form in an item detail panel: price, quantity, and post,
/// update or remove the account's order for the item.
pub fn sell_box(ui: &mut egui::Ui, acc: &mut Account, key: &QuoteKey, name: &str, owned: u64) {
    ui.add_space(12.0);
    widgets::eyebrow(ui, "Sell on warframe.market");
    ui.add_space(2.0);
    if signed_in(ui, acc) {
        order_form(ui, acc, key, name, owned, true, None);
    }
}

/// True when an account is signed in. Otherwise shows where to sign in.
pub fn signed_in(ui: &mut egui::Ui, acc: &Account) -> bool {
    if acc.user.is_some() {
        return true;
    }
    let text = if acc.signing_in {
        "Signing in…"
    } else {
        "Sign in on the Listings tab to post this item."
    };
    ui.label(RichText::new(text).color(MUTED));
    false
}

/// The highest bid from a player in game other than `me`.
fn highest_bid(live: &LiveOrders, me: &str) -> Option<u64> {
    live.buy
        .iter()
        .filter(|o| o.status == "ingame" && o.user != me)
        .map(|o| o.platinum)
        .max()
}

/// Price, quantity, and post, update or remove the account's sell order
/// (`sell`) or buy order for an item. A sell order's price starts 1p under
/// the cheapest seller in game. A buy order's price starts 1p over the
/// highest bid in game, read from `live`.
pub fn order_form(
    ui: &mut egui::Ui,
    acc: &mut Account,
    key: &QuoteKey,
    name: &str,
    owned: u64,
    sell: bool,
    live: Option<&Live>,
) {
    let Some(me) = acc.user.as_ref().map(|u| u.ingame_name.clone()) else {
        return;
    };
    let owned = owned.max(1);
    let existing = acc
        .my_order(key, sell)
        .map(|o| (o.id.clone(), o.platinum, o.quantity, o.visible));
    if acc.form.as_ref().is_none_or(|f| &f.key != key || f.sell != sell) {
        acc.form = Some(Form {
            key: key.clone(),
            sell,
            since: Instant::now(),
            platinum: existing.as_ref().map_or(0, |o| o.1),
            quantity: existing.as_ref().map_or(if sell { owned } else { 1 }, |o| o.2),
            touched: existing.is_some(),
        });
    }
    let (suggested, quote_text) = if sell {
        sell_quote(ui, acc, key)
    } else {
        match live {
            None | Some(Live::Loading) => (None, "Checking buyers in game…".to_owned()),
            Some(Live::Failed(e)) => (None, e.clone()),
            Some(Live::Done(o)) => match highest_bid(o, &me) {
                Some(p) => (
                    Some(wfm::outbid(p)),
                    format!("Highest bid in game: {}", fmt_plat(p as f64)),
                ),
                None => (None, "Nobody in game buys it now".to_owned()),
            },
        }
    };
    let busy = acc.busy();
    let Some(form) = acc.form.as_mut() else { return };
    if !form.touched
        && let Some(p) = suggested
    {
        form.platinum = p;
    }
    if let Some((_, plat, qty, visible)) = &existing {
        ui.label(
            RichText::new(format!(
                "{} at {} × {}{}",
                if sell { "Listed" } else { "Buying" },
                fmt_plat(*plat as f64),
                qty,
                if *visible { "" } else { ", hidden" }
            ))
            .color(ACCENT),
        );
    }
    ui.label(RichText::new(quote_text).size(12.5).color(MUTED));
    egui::Grid::new("sell-form").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
        ui.label("Price");
        let r = ui.add(egui::DragValue::new(&mut form.platinum).range(0..=99_999).suffix("p"));
        form.touched |= r.changed();
        ui.end_row();
        ui.label("Quantity");
        let max = if sell { owned } else { MAX_BUY_QUANTITY }.max(form.quantity);
        ui.add(egui::DragValue::new(&mut form.quantity).range(1..=max));
        ui.end_row();
    });
    let (platinum, quantity) = (form.platinum, form.quantity);
    ui.horizontal(|ui| {
        let label = match (existing.is_some(), sell) {
            (true, _) => "Update listing",
            (false, true) => "Post sell listing",
            (false, false) => "Post buy listing",
        };
        let can = platinum > 0 && !busy;
        if ui
            .add_enabled(can, widgets::primary_button(label))
            .on_disabled_hover_text("Set a price first")
            .clicked()
        {
            acc.sell(vec![SellLine {
                name: name.to_owned(),
                draft: Draft {
                    sell,
                    slug: key.slug.clone(),
                    platinum,
                    quantity,
                    rank: key.rank,
                    subtype: key.subtype.clone(),
                },
                existing: existing.as_ref().map(|o| o.0.clone()),
            }]);
        }
        if let Some((id, _, _, _)) = &existing
            && ui.add_enabled(!busy, egui::Button::new("Remove")).clicked()
        {
            acc.delete(vec![Target {
                id: id.clone(),
                name: name.to_owned(),
                key: key.clone(),
            }]);
        }
        let hint = if sell {
            "1p under the cheapest seller in game"
        } else {
            "1p over the highest buyer in game"
        };
        if let Some(p) = suggested
            && p != platinum
            && ui
                .small_button(format!("Use {}", fmt_plat(p as f64)))
                .on_hover_text(hint)
                .clicked()
            && let Some(f) = acc.form.as_mut()
        {
            f.platinum = p;
        }
    });
    acc.job_status(ui);
}

/// The suggested sell price and a line about the cheapest seller in game.
/// Asks for the quote once the form has shown the item for a moment.
fn sell_quote(ui: &egui::Ui, acc: &mut Account, key: &QuoteKey) -> (Option<u64>, String) {
    // Wait until the selection settles before asking, so browsing with the
    // arrow keys doesn't queue a request per row.
    if !acc.quotes.contains_key(key) {
        let settle = std::time::Duration::from_millis(600);
        let elapsed = acc
            .form
            .as_ref()
            .map_or(settle, |f| f.since.elapsed());
        if elapsed >= settle {
            acc.request_quotes([key.clone()], false);
        } else {
            ui.ctx()
                .request_repaint_after(settle.saturating_sub(elapsed));
        }
    }
    let suggested = acc.quotes.get(key).and_then(Quote::suggested);
    let quote_text = match acc.quotes.get(key) {
        None | Some(Quote::Loading) => "Checking sellers in game…".to_owned(),
        Some(Quote::Lowest(Some(p))) => format!("Cheapest in game: {}", fmt_plat(*p as f64)),
        Some(Quote::Lowest(None)) => "Nobody in game sells it now".to_owned(),
        Some(Quote::Failed(e)) => e.clone(),
    };
    (suggested, quote_text)
}

fn quote_worker(pool: Arc<QuotePool>, tx: Sender<Msg>, ctx: egui::Context) {
    loop {
        let (epoch, key, me, platform, crossplay) = {
            let mut st = pool.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.closed {
                    return;
                }
                if st.paused == 0
                    && let Some((g, k)) = st.pending.pop_front()
                {
                    st.in_queue.remove(&k);
                    if g != st.generation {
                        continue;
                    }
                    break (g, k, st.user_id.clone(), st.platform.clone(), st.crossplay);
                }
                st = pool.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        let res = wfm::lowest_in_game(
            &key.slug,
            key.rank,
            key.subtype.as_deref(),
            &me,
            &platform,
            crossplay,
        )
        .map_err(|e| format!("{e:#}"));
        if pool.generation() == epoch {
            let _ = tx.send(Msg::Quote(epoch, key, res));
            ctx.request_repaint();
        }
    }
}

/// Runs `f` over every element of `items` using up to `WORKER_CONCURRENCY`
/// scoped threads, stopping early when `cancel` is set.
fn run_parallel<T: Sync>(
    items: &[T],
    cancel: &AtomicBool,
    f: impl Fn(&T) + Sync,
) {
    let threads = WORKER_CONCURRENCY.min(items.len());
    if threads <= 1 {
        for item in items {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            f(item);
        }
        return;
    }
    let cursor = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = cursor.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(idx) else {
                        break;
                    };
                    f(item);
                }
            });
        }
    });
}

fn action_worker(
    ops: Receiver<Op>,
    tx: Sender<Msg>,
    ctx: egui::Context,
    cancel: Arc<AtomicBool>,
    quote_pool: Arc<QuotePool>,
) {
    let send = |m: Msg| {
        let _ = tx.send(m);
        ctx.request_repaint();
    };
    let mut session: Option<Arc<Session>> = None;
    let mut index: Option<Arc<ItemIndex>> = None;
    let mut orders_loaded = false;
    let load_index = |index: &mut Option<Arc<ItemIndex>>| -> Result<Arc<ItemIndex>, String> {
        if let Some(i) = index {
            return Ok(i.clone());
        }
        let i = Arc::new(ItemIndex::load().map_err(|e| format!("{e:#}"))?);
        *index = Some(i.clone());
        send(Msg::Items(i.clone()));
        Ok(i)
    };
    let load_orders = |s: &Session, orders_loaded: &mut bool| {
        let res = s.my_orders().map_err(|e| format!("{e:#}"));
        if res.is_ok() {
            *orders_loaded = true;
        }
        send(Msg::Orders(res));
    };

    while let Ok(op) = ops.recv() {
        let _pause = quote_pool.pause();
        match op {
            Op::Resume(token) | Op::Token(token) => {
                // Overlap `/v2/me`, `/v2/orders/my`, and the local item index read.
                let need_index = index.is_none();
                let (sess_res, orders_res, idx_res) = std::thread::scope(|scope| {
                    let t_orders = scope.spawn(|| {
                        wfm::my_orders_with_token(&token).map_err(|e| format!("{e:#}"))
                    });
                    let t_idx = scope.spawn(|| {
                        if need_index {
                            Some(ItemIndex::load().map(Arc::new).map_err(|e| format!("{e:#}")))
                        } else {
                            None
                        }
                    });
                    let sess = Session::with_token(&token);
                    (sess, t_orders.join().unwrap(), t_idx.join().unwrap())
                });
                match sess_res {
                    Ok(s) => {
                        let epoch = quote_pool.set_user(Some(&s.user));
                        send(Msg::SignedIn(s.user.clone(), epoch));
                        if let Some(Ok(i)) = idx_res {
                            index = Some(i.clone());
                            send(Msg::Items(i));
                        }
                        if orders_res.is_ok() {
                            orders_loaded = true;
                        }
                        send(Msg::Orders(orders_res));
                        session = Some(Arc::new(s));
                    }
                    Err(e) => send(Msg::AuthFailed(format!("{e:#}"))),
                }
            }
            Op::SignIn(email, password) => match Session::sign_in(&email, &password) {
                Ok(s) => {
                    let epoch = quote_pool.set_user(Some(&s.user));
                    send(Msg::SignedIn(s.user.clone(), epoch));
                    let need_index = index.is_none();
                    let (orders_res, idx_res) = std::thread::scope(|scope| {
                        let t_idx = scope.spawn(|| {
                            if need_index {
                                Some(ItemIndex::load().map(Arc::new).map_err(|e| format!("{e:#}")))
                            } else {
                                None
                            }
                        });
                        let orders = s.my_orders().map_err(|e| format!("{e:#}"));
                        (orders, t_idx.join().unwrap())
                    });
                    if let Some(Ok(i)) = idx_res {
                        index = Some(i.clone());
                        send(Msg::Items(i));
                    }
                    if orders_res.is_ok() {
                        orders_loaded = true;
                    }
                    send(Msg::Orders(orders_res));
                    session = Some(Arc::new(s));
                }
                Err(e) => send(Msg::AuthFailed(format!("{e:#}"))),
            },
            Op::SignOut => {
                session = None;
                orders_loaded = false;
                wfm::forget_token();
                let epoch = quote_pool.set_user(None);
                send(Msg::SignedOut(epoch));
            }
            Op::Orders => match &session {
                Some(s) => load_orders(s, &mut orders_loaded),
                None => send(Msg::Orders(Err("Not signed in".into()))),
            },
            Op::Sell(lines) => {
                let Some(s) = session.clone() else {
                    send(Msg::Finished("Not signed in".into(), Vec::new()));
                    continue;
                };
                let total = lines.len();
                let idx = load_index(&mut index);
                let posted = AtomicUsize::new(0);
                let updated = AtomicUsize::new(0);
                let done = AtomicUsize::new(0);
                let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
                run_parallel(&lines, &cancel, |line| {
                    let d = &line.draft;
                    let res = match &line.existing {
                        Some(id) => s
                            .update(
                                id,
                                &Patch {
                                    platinum: Some(d.platinum),
                                    quantity: Some(d.quantity),
                                    visible: Some(true),
                                },
                            )
                            .map(|order| {
                                updated.fetch_add(1, Ordering::Relaxed);
                                send(Msg::OrderUpsert(order));
                            }),
                        None => match idx.as_ref().map(|i| i.by_slug(&d.slug)) {
                            Ok(Some(item)) => s.create(item, d).map(|order| {
                                posted.fetch_add(1, Ordering::Relaxed);
                                send(Msg::OrderUpsert(order));
                            }),
                            Ok(None) => Err(anyhow::anyhow!("not on warframe.market")),
                            Err(e) => Err(anyhow::anyhow!("{e}")),
                        },
                    };
                    if let Err(e) = res {
                        errors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(format!("{}: {e:#}", line.name));
                    }
                    send(Msg::Progress(done.fetch_add(1, Ordering::Relaxed) + 1));
                });
                let p = posted.load(Ordering::Relaxed);
                let u = updated.load(Ordering::Relaxed);
                let summary = match (p, u) {
                    (p, 0) => format!("Posted {p} of {total} listings"),
                    (0, u) => format!("Updated {u} of {total} listings"),
                    (p, u) => format!("Posted {p} and updated {u} of {total} listings"),
                };
                if !orders_loaded {
                    load_orders(&s, &mut orders_loaded);
                }
                send(Msg::Finished(summary, errors.into_inner().unwrap_or_default()));
            }
            Op::Update(changes) => {
                let Some(s) = session.clone() else {
                    send(Msg::Finished("Not signed in".into(), Vec::new()));
                    continue;
                };
                let total = changes.len();
                let ok_count = AtomicUsize::new(0);
                let done = AtomicUsize::new(0);
                let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
                run_parallel(&changes, &cancel, |(t, patch)| {
                    match s.update(&t.id, patch) {
                        Ok(order) => {
                            ok_count.fetch_add(1, Ordering::Relaxed);
                            send(Msg::OrderUpsert(order));
                        }
                        Err(e) => errors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(format!("{}: {e:#}", t.name)),
                    }
                    send(Msg::Progress(done.fetch_add(1, Ordering::Relaxed) + 1));
                });
                if !orders_loaded {
                    load_orders(&s, &mut orders_loaded);
                }
                send(Msg::Finished(
                    format!("Updated {} of {total} listings", ok_count.load(Ordering::Relaxed)),
                    errors.into_inner().unwrap_or_default(),
                ));
            }
            Op::Reprice(targets) => {
                let Some(s) = session.clone() else {
                    send(Msg::Finished("Not signed in".into(), Vec::new()));
                    continue;
                };
                let total = targets.len();
                let quote_gen = quote_pool.generation();
                let changed = AtomicUsize::new(0);
                let same = AtomicUsize::new(0);
                let done = AtomicUsize::new(0);
                let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
                run_parallel(&targets, &cancel, |(t, current)| {
                    let k = &t.key;
                    let lowest = match wfm::lowest_in_game(
                        &k.slug,
                        k.rank,
                        k.subtype.as_deref(),
                        &s.user.id,
                        &s.user.platform,
                        s.user.crossplay,
                    ) {
                        Ok(l) => l,
                        Err(e) => {
                            errors
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(format!("{}: {e:#}", t.name));
                            send(Msg::Progress(done.fetch_add(1, Ordering::Relaxed) + 1));
                            return;
                        }
                    };
                    send(Msg::Quote(quote_gen, k.clone(), Ok(lowest)));
                    let Some(lowest) = lowest else {
                        errors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(format!("{}: nobody in game sells it, price kept", t.name));
                        send(Msg::Progress(done.fetch_add(1, Ordering::Relaxed) + 1));
                        return;
                    };
                    let price = wfm::undercut(lowest);
                    if price == *current {
                        same.fetch_add(1, Ordering::Relaxed);
                        send(Msg::Progress(done.fetch_add(1, Ordering::Relaxed) + 1));
                        return;
                    }
                    let patch = Patch {
                        platinum: Some(price),
                        ..Default::default()
                    };
                    match s.update(&t.id, &patch) {
                        Ok(order) => {
                            changed.fetch_add(1, Ordering::Relaxed);
                            send(Msg::OrderUpsert(order));
                        }
                        Err(e) => errors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(format!("{}: {e:#}", t.name)),
                    }
                    send(Msg::Progress(done.fetch_add(1, Ordering::Relaxed) + 1));
                });
                let c = changed.load(Ordering::Relaxed);
                let sm = same.load(Ordering::Relaxed);
                let mut summary = format!("Repriced {c} of {total} listings");
                if sm > 0 {
                    summary.push_str(&format!(", {sm} already at that price"));
                }
                if !orders_loaded {
                    load_orders(&s, &mut orders_loaded);
                }
                send(Msg::Finished(summary, errors.into_inner().unwrap_or_default()));
            }
            Op::Delete(targets) => {
                let Some(s) = session.clone() else {
                    send(Msg::Finished("Not signed in".into(), Vec::new()));
                    continue;
                };
                let total = targets.len();
                let ok_count = AtomicUsize::new(0);
                let done = AtomicUsize::new(0);
                let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
                run_parallel(&targets, &cancel, |t| {
                    match s.delete(&t.id) {
                        Ok(()) => {
                            ok_count.fetch_add(1, Ordering::Relaxed);
                            send(Msg::OrderRemoved(t.id.clone()));
                        }
                        Err(e) => errors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(format!("{}: {e:#}", t.name)),
                    }
                    send(Msg::Progress(done.fetch_add(1, Ordering::Relaxed) + 1));
                });
                if !orders_loaded {
                    load_orders(&s, &mut orders_loaded);
                }
                send(Msg::Finished(
                    format!("Removed {} of {total} listings", ok_count.load(Ordering::Relaxed)),
                    errors.into_inner().unwrap_or_default(),
                ));
            }
            Op::SyncTrade { trade, sets } => {
                let Some(s) = session.clone() else {
                    continue;
                };
                let idx = match load_index(&mut index) {
                    Ok(i) => i,
                    Err(e) => {
                        send(Msg::TradeSynced(TradeSyncReport {
                            partner: trade.partner,
                            platinum: trade.received_platinum,
                            applied: Vec::new(),
                            errors: vec![format!("Could not load warframe.market items: {e}")],
                        }));
                        continue;
                    }
                };
                // Reload orders before matching so quantities stay accurate even if
                // edited on warframe.market directly.
                let fresh = match s.my_orders() {
                    Ok(o) => {
                        orders_loaded = true;
                        send(Msg::Orders(Ok(o.clone())));
                        o
                    }
                    Err(e) => {
                        send(Msg::TradeSynced(TradeSyncReport {
                            partner: trade.partner,
                            platinum: trade.received_platinum,
                            applied: Vec::new(),
                            errors: vec![format!("Could not refresh your orders: {e:#}")],
                        }));
                        continue;
                    }
                };
                let plans = trades::plan_order_updates(&trade, &fresh, &idx, &sets);
                if plans.is_empty() {
                    continue;
                }
                let mut applied = Vec::with_capacity(plans.len());
                let mut errors = Vec::new();
                for plan in plans {
                    match plan.action {
                        OrderAction::Remove => match s.delete(&plan.order_id) {
                            Ok(()) => {
                                applied.push(plan.describe());
                                send(Msg::OrderRemoved(plan.order_id));
                            }
                            Err(e) => errors.push(format!("{}: {e:#}", plan.item_name)),
                        },
                        OrderAction::Decrement { to, .. } => {
                            let patch = Patch {
                                quantity: Some(to),
                                ..Default::default()
                            };
                            match s.update(&plan.order_id, &patch) {
                                Ok(order) => {
                                    applied.push(plan.describe());
                                    send(Msg::OrderUpsert(order));
                                }
                                Err(e) => errors.push(format!("{}: {e:#}", plan.item_name)),
                            }
                        }
                    }
                }
                send(Msg::TradeSynced(TradeSyncReport {
                    partner: trade.partner,
                    platinum: trade.received_platinum,
                    applied,
                    errors,
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_order(id: &str, item_id: &str, plat: u64, sell: bool) -> MyOrder {
        MyOrder {
            id: id.into(),
            item_id: item_id.into(),
            sell,
            platinum: plat,
            quantity: 1,
            rank: None,
            subtype: None,
            visible: true,
        }
    }

    #[test]
    fn upsert_and_remove_maintain_sell_index_and_revision() {
        let ctx = egui::Context::default();
        let mut acc = Account::new(&ctx);
        let rev0 = acc.revision;

        acc.upsert_order(sample_order("o1", "item_a", 50, true));
        assert_eq!(acc.orders.as_ref().unwrap().len(), 1);
        assert_eq!(acc.order_idx.get("item_a").map(Vec::as_slice), Some(&[0][..]));
        assert!(acc.revision > rev0);

        // Updating existing order keeps index valid and updates price.
        acc.upsert_order(sample_order("o1", "item_a", 45, true));
        assert_eq!(acc.orders.as_ref().unwrap().len(), 1);
        assert_eq!(acc.orders.as_ref().unwrap()[0].platinum, 45);

        // Adding a second order and removing the first shifts index 1 -> 0.
        acc.upsert_order(sample_order("o2", "item_b", 80, true));
        acc.remove_order("o1");
        assert_eq!(acc.orders.as_ref().unwrap().len(), 1);
        assert!(acc.order_idx.get("item_a").is_none());
        assert_eq!(acc.order_idx.get("item_b").map(Vec::as_slice), Some(&[0][..]));
    }
}
