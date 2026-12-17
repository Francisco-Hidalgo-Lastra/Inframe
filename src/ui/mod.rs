mod account;
mod art;
mod groups_tab;
mod icons;
mod inventory_tab;
mod listings_tab;
mod market_tab;
mod relics_tab;
mod rewards_panel;
mod sets_tab;
mod settings;
mod stats_tab;
mod traders_view;
mod weapons_tab;
mod widgets;
mod world_tab;

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ahash::{AHashMap, AHashSet};
use eframe::egui::{self, RichText};

use crate::api::{self, Fetcher};
use crate::catalog::Catalog;
use crate::inventory::{self, Inventory};
use crate::market::{self, LiveOrders, PriceBook};
use crate::model::{MarketKey, Model};
use crate::rewards;
use crate::traders::{self, Shop};
use crate::trades::{SetRecipes, Trade};
use crate::trends::History;
use crate::world::{self, World};
use widgets::{ACCENT, BAD, GOOD, MUTED};

enum Job {
    Catalog(Result<Arc<Catalog>, String>),
    Market(Result<(Arc<PriceBook>, History), String>),
    Inventory(Result<Arc<Vec<u8>>, String>, Source),
    Parsed {
        rev: u64,
        res: Result<(Arc<Inventory>, Model), String>,
    },
    Built {
        rev: u64,
        model: Model,
    },
    Orders(MarketKey, Result<LiveOrders, String>),
    Reward(rewards::Event),
    Trade(Trade),
    World(Result<(Arc<world::Names>, World), String>),
    Shops(Result<Vec<Shop>, String>),
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Game,
    Disk,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Tab {
    Inventory,
    Relics,
    Sets,
    World,
    Market,
    Groups,
    Listings,
    Weapons,
    Stats,
}

impl Tab {
    /// The default order of the top bar.
    const ALL: [Self; 9] = [
        Self::Sets,
        Self::Listings,
        Self::Relics,
        Self::World,
        Self::Groups,
        Self::Market,
        Self::Inventory,
        Self::Stats,
        Self::Weapons,
    ];

    fn nav(self) -> (&'static str, art::Icon) {
        match self {
            Self::Inventory => ("Inventory", art::Icon::Box),
            Self::Relics => ("Relics", art::Icon::Relic),
            Self::Sets => ("Prime sets", art::Icon::Layers),
            Self::World => ("World", art::Icon::Planet),
            Self::Market => ("Market", art::Icon::Trend),
            Self::Groups => ("Groups", art::Icon::Grid),
            Self::Listings => ("Listings", art::Icon::Tag),
            Self::Weapons => ("Weapons", art::Icon::Bolt),
            Self::Stats => ("Stats", art::Icon::Bars),
        }
    }

    fn tint(self) -> egui::Color32 {
        match self {
            Self::Inventory | Self::Stats => ACCENT,
            Self::Relics => widgets::GOOD,
            Self::Sets => widgets::RARE,
            Self::Market => market_tab::TINT,
            Self::Groups => groups_tab::TINT,
            Self::Listings => listings_tab::TINT,
            Self::Weapons => weapons_tab::TINT,
            Self::World => world_tab::TINT,
        }
    }
}

pub enum Live {
    Loading,
    Done(LiveOrders),
    Failed(String),
}

/// State the tabs share: data, live order lookups, and pending actions.
pub struct Shared {
    pub model: Option<Model>,
    pub model_rev: u64,
    pub prices: Option<Arc<PriceBook>>,
    pub prices_loading: bool,
    live: AHashMap<MarketKey, Live>,
    pub live_rev: u64,
    /// The item whose live orders the detail panel wants, and since when.
    wanted: Option<(MarketKey, Instant)>,
    /// Items whose live orders a tab wants without a debounce, sent one at
    /// a time.
    queue: VecDeque<MarketKey>,
    /// O(1) membership index matching `queue`.
    queued: AHashSet<MarketKey>,
    /// When the last live order request went out.
    sent_at: Option<Instant>,
    pub icons: icons::Icons,
    /// The warframe.market account and its orders.
    pub account: account::Account,
}

impl Shared {
    /// Asks for live orders of an item. The request goes out once the
    /// selection has stayed put briefly, so arrow-key browsing stays under
    /// warframe.market's rate limit.
    pub fn want_orders(&mut self, key: &MarketKey) -> Option<&Live> {
        self.request_orders(key);
        self.live.get(key)
    }

    /// Like `want_orders`, without borrowing the result, for callers that
    /// read the model at the same time. The answer lands in `live`.
    pub fn request_orders(&mut self, key: &MarketKey) {
        if !self.live.contains_key(key) && self.wanted.as_ref().is_none_or(|(k, _)| k != key) {
            self.wanted = Some((key.clone(), Instant::now()));
        }
    }

    /// Asks for live orders of an item behind any earlier requests. Each
    /// request waits for the one before to have gone out a moment ago, to
    /// stay under warframe.market's rate limit.
    pub fn queue_orders(&mut self, key: &MarketKey) {
        if !self.live.contains_key(key)
            && self.wanted.as_ref().is_none_or(|(k, _)| k != key)
            && self.queued.insert(key.clone())
        {
            self.queue.push_back(key.clone());
        }
    }
}

pub struct App {
    tx: Sender<Job>,
    rx: Receiver<Job>,
    catalog: Option<Arc<Catalog>>,
    prices: Option<Arc<PriceBook>>,
    raw: Option<Arc<Vec<u8>>>,
    inv: Option<Arc<Inventory>>,
    /// Generation counter to drop stale async inventory parse / model builds.
    build_gen: u64,
    shared: Shared,
    busy: Option<&'static str>,
    error: Option<String>,
    fetcher: Arc<Mutex<Fetcher>>,
    tab: Tab,
    settings: settings::Settings,
    settings_open: bool,
    /// When prices last reloaded, for the automatic price refresh.
    prices_at: Instant,
    banners: art::Banners,
    source: Option<Source>,
    inventory_tab: inventory_tab::State,
    relics_tab: relics_tab::State,
    sets_tab: sets_tab::State,
    market_tab: market_tab::State,
    groups_tab: groups_tab::State,
    listings_tab: listings_tab::State,
    weapons_tab: weapons_tab::State,
    world_tab: world_tab::State,
    /// The last world state, the names it was parsed with, and when it
    /// was fetched.
    world: Option<World>,
    world_names: Option<Arc<world::Names>>,
    world_at: Option<Instant>,
    world_loading: bool,
    world_error: Option<String>,
    history: Option<History>,
    /// What syndicate and vendor shops sell.
    shops: Option<Vec<Shop>>,
    /// Reward names mapped to their paths, set once the watcher runs.
    reward_paths: Option<AHashMap<String, String>>,
    reward_screen: Option<rewards_panel::Screen>,
    /// Prime set recipes built from `Catalog` for matching traded sets.
    set_recipes: Option<Arc<SetRecipes>>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        widgets::style(&cc.egui_ctx);
        let (tx, rx) = channel();
        let settings = settings::Settings::load();
        cc.egui_ctx.set_zoom_factor(settings.zoom);
        let mut app = Self {
            tx,
            rx,
            catalog: None,
            prices: None,
            raw: None,
            inv: None,
            build_gen: 0,
            shared: Shared {
                model: None,
                model_rev: 0,
                prices: None,
                prices_loading: false,
                live: AHashMap::new(),
                live_rev: 0,
                wanted: None,
                queue: VecDeque::new(),
                queued: AHashSet::new(),
                sent_at: None,
                icons: Default::default(),
                account: account::Account::new(&cc.egui_ctx),
            },
            busy: None,
            error: None,
            fetcher: Arc::default(),
            tab: settings.start_tab(),
            settings,
            settings_open: false,
            prices_at: Instant::now(),
            banners: art::Banners::load(&cc.egui_ctx),
            source: None,
            inventory_tab: Default::default(),
            relics_tab: Default::default(),
            sets_tab: Default::default(),
            market_tab: Default::default(),
            groups_tab: Default::default(),
            listings_tab: Default::default(),
            weapons_tab: Default::default(),
            world_tab: Default::default(),
            world: None,
            world_names: None,
            world_at: None,
            world_loading: false,
            world_error: None,
            history: None,
            shops: None,
            reward_paths: None,
            reward_screen: None,
            set_recipes: None,
        };
        app.shared.account.resume_saved();
        app.load_catalog(false, &cc.egui_ctx);
        app.load_prices(false, &cc.egui_ctx);
        app
    }

    fn spawn(&self, ctx: &egui::Context, f: impl FnOnce() -> Job + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    fn load_catalog(&mut self, refresh: bool, ctx: &egui::Context) {
        self.busy = Some(if refresh {
            "Downloading item data"
        } else {
            "Loading item data"
        });
        self.spawn(ctx, move || {
            Job::Catalog(
                Catalog::load(refresh)
                    .map(Arc::new)
                    .map_err(|e| format!("{e:#}")),
            )
        });
        self.spawn(ctx, move || {
            Job::Shops(traders::load(refresh).map_err(|e| format!("{e:#}")))
        });
    }

    fn load_prices(&mut self, refresh: bool, ctx: &egui::Context) {
        self.shared.prices_loading = true;
        self.spawn(ctx, move || {
            Job::Market(
                market::load_bundle(refresh)
                    .map(|(p, h)| (Arc::new(p), h))
                    .map_err(|e| format!("{e:#}")),
            )
        });
    }

    /// Downloads the world state. The node names load once, with the first
    /// download.
    fn load_world(&mut self, ctx: &egui::Context) {
        if self.world_loading {
            return;
        }
        self.world_loading = true;
        self.world_at = Some(Instant::now());
        let names = self.world_names.clone();
        self.spawn(ctx, move || {
            let res = (|| {
                let names = match names {
                    Some(n) => n,
                    None => Arc::new(world::Names::load(false)?),
                };
                let world = World::fetch(&names)?;
                anyhow::Ok((names, world))
            })();
            Job::World(res.map_err(|e| format!("{e:#}")))
        });
    }

    /// Reads the inventory from the game and reloads prices, both the daily
    /// price file and the live orders shown in detail panels. On the World
    /// tab it reloads the world state too.
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.tab == Tab::World {
            self.load_world(ctx);
        }
        self.fetch(ctx);
        self.refresh_prices(ctx);
        if self.tab == Tab::Listings && !self.shared.account.busy() {
            self.shared.account.reload_orders();
        }
    }

    /// Drops the live orders and listing quotes so they download again,
    /// and reloads the daily price file.
    fn refresh_prices(&mut self, ctx: &egui::Context) {
        self.prices_at = Instant::now();
        self.shared.live.clear();
        self.shared.queue.clear();
        self.shared.queued.clear();
        self.shared.live_rev = self.shared.live_rev.wrapping_add(1);
        self.shared.account.clear_quotes();
        if !self.shared.prices_loading {
            self.load_prices(false, ctx);
        }
    }

    fn fetch(&mut self, ctx: &egui::Context) {
        self.busy = Some("Reading your session from the game");
        self.error = None;
        let fetcher = self.fetcher.clone();
        self.spawn(ctx, move || {
            let res = fetcher
                .lock()
                .unwrap()
                .fetch_bytes()
                .map(Arc::new)
                .map_err(|e| format!("{e:#}"));
            Job::Inventory(res, Source::Game)
        });
    }

    fn load_saved(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, || {
            Job::Inventory(
                api::load_saved_bytes()
                    .map(Arc::new)
                    .map_err(|e| format!("{e:#}")),
                Source::Disk,
            )
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.shared.account.poll();
        while let Ok(job) = self.rx.try_recv() {
            match job {
                Job::Catalog(res) => {
                    self.busy = None;
                    match res {
                        Ok(c) => {
                            self.set_recipes = Some(Arc::new(SetRecipes::from_catalog(&c)));
                            self.start_reward_watcher(&c, ctx);
                            self.catalog = Some(c);
                            self.weapons_tab.dirty = true;
                            if self.raw.is_none() {
                                self.load_saved(ctx);
                            }
                            self.reparse(ctx);
                        }
                        Err(e) => self.error = Some(format!("Item data: {e}")),
                    }
                }
                Job::Market(res) => {
                    self.shared.prices_loading = false;
                    match res {
                        Ok((p, h)) => {
                            self.shared.prices = Some(Arc::clone(&p));
                            self.prices = Some(p);
                            self.history = Some(h);
                            self.market_tab.dirty = true;
                            self.market_tab.owned_dirty = true;
                            self.groups_tab.dirty = true;
                            self.rebuild_model(ctx);
                            self.refresh_rewards_banner();
                        }
                        Err(e) => self.error = Some(format!("Prices: {e}")),
                    }
                }
                Job::Inventory(Ok(v), source) => {
                    self.source = Some(source);
                    self.busy = None;
                    self.raw = Some(v);
                    self.reparse(ctx);
                }
                // No saved copy on first start is normal.
                Job::Inventory(Err(_), Source::Disk) => self.busy = None,
                Job::Inventory(Err(e), Source::Game) => {
                    self.busy = None;
                    self.error = Some(e);
                }
                Job::Parsed { rev, res } => {
                    if rev == self.build_gen {
                        match res {
                            Ok((inv, model)) => {
                                self.inv = Some(inv);
                                self.apply_model(model);
                            }
                            Err(e) => self.error = Some(format!("Inventory: {e}")),
                        }
                    }
                }
                Job::Built { rev, model } => {
                    if rev == self.build_gen {
                        self.apply_model(model);
                    }
                }
                Job::Orders(key, res) => {
                    let live = match res {
                        Ok(o) => Live::Done(o),
                        Err(e) => Live::Failed(e),
                    };
                    self.shared.live.insert(key, live);
                }
                Job::World(res) => {
                    self.world_loading = false;
                    match res {
                        Ok((names, w)) => {
                            self.world_names = Some(names);
                            self.world = Some(w);
                            self.groups_tab.world_dirty = true;
                            self.world_error = None;
                        }
                        Err(e) => self.world_error = Some(format!("World state: {e}")),
                    }
                }
                Job::Shops(res) => match res {
                    Ok(s) => {
                        self.shops = Some(s);
                        self.groups_tab.dirty = true;
                    }
                    Err(e) => self.error = Some(format!("Shop lists: {e}")),
                },
                Job::Reward(event) => {
                    use rewards_panel::Screen;
                    self.reward_screen = match event {
                        rewards::Event::Opened => Some(Screen::Reading),
                        rewards::Event::Choices(c) => {
                            if let (Some(paths), Some(cat)) = (&self.reward_paths, &self.catalog) {
                                Some(Screen::from_choices(
                                    c,
                                    paths,
                                    cat,
                                    self.prices.as_deref(),
                                    self.shared.model.as_ref(),
                                ))
                            } else {
                                None
                            }
                        }
                        rewards::Event::NotFound => Some(Screen::NotFound),
                        rewards::Event::Closed => None,
                    };
                }
                Job::Trade(trade) => {
                    if let Some(sets) = &self.set_recipes {
                        self.shared.account.sync_trade(trade, Arc::clone(sets));
                    }
                }
            }
        }

        // Send the debounced live order request, then the queued ones, each
        // a moment after the last.
        let gap = Duration::from_millis(350);
        let ready = self.shared.sent_at.is_none_or(|t| t.elapsed() >= gap);
        let mut wait = gap.saturating_sub(self.shared.sent_at.map_or(gap, |t| t.elapsed()));
        if let Some((key, since)) = &self.shared.wanted {
            if since.elapsed() >= gap && ready {
                let key = key.clone();
                self.shared.wanted = None;
                self.send_orders(key, ctx);
            } else {
                wait = wait.max(gap.saturating_sub(since.elapsed()));
                ctx.request_repaint_after(wait);
            }
        } else if ready {
            while let Some(key) = self.shared.queue.pop_front() {
                self.shared.queued.remove(&key);
                if !self.shared.live.contains_key(&key) {
                    self.send_orders(key, ctx);
                    break;
                }
            }
        }
        if !self.shared.queue.is_empty() {
            let since = self.shared.sent_at.map_or(gap, |t| t.elapsed());
            ctx.request_repaint_after(gap.saturating_sub(since).max(Duration::from_millis(20)));
        }
    }

    fn send_orders(&mut self, key: MarketKey, ctx: &egui::Context) {
        self.shared.sent_at = Some(Instant::now());
        self.shared.live.insert(key.clone(), Live::Loading);
        self.spawn(ctx, move || {
            let res = market::live_orders(&key.slug, key.rank, key.subtype)
                .map_err(|e| format!("{e:#}"));
            Job::Orders(key, res)
        });
    }

    /// Starts watching for relic reward screens and completed trades. Runs once;
    /// a later "Update item names" refreshes `set_recipes` while keeping the watcher.
    fn start_reward_watcher(&mut self, cat: &Catalog, ctx: &egui::Context) {
        if self.reward_paths.is_some() {
            return;
        }
        let paths = cat.reward_paths_by_name();
        let names = paths.keys().cloned().collect();
        self.reward_paths = Some(paths);
        let tx_reward = self.tx.clone();
        let ctx_reward = ctx.clone();
        let tx_trade = self.tx.clone();
        let ctx_trade = ctx.clone();
        rewards::watch(
            names,
            move |event| {
                let _ = tx_reward.send(Job::Reward(event));
                ctx_reward.request_repaint();
            },
            move |trade| {
                let _ = tx_trade.send(Job::Trade(trade));
                ctx_trade.request_repaint();
            },
        );
    }

    fn apply_model(&mut self, model: Model) {
        self.shared.model = Some(model);
        self.shared.model_rev = self.shared.model_rev.wrapping_add(1);
        self.inventory_tab.dirty = true;
        self.relics_tab.dirty = true;
        self.sets_tab.dirty = true;
        self.market_tab.dirty = true;
        self.market_tab.owned_dirty = true;
        self.refresh_rewards_banner();
    }

    fn refresh_rewards_banner(&mut self) {
        if let (Some(screen), Some(paths), Some(cat)) =
            (&mut self.reward_screen, &self.reward_paths, &self.catalog)
        {
            screen.refresh(paths, cat, self.prices.as_deref(), self.shared.model.as_ref());
        }
    }

    fn reparse(&mut self, ctx: &egui::Context) {
        if let (Some(raw), Some(cat)) = (&self.raw, &self.catalog) {
            self.build_gen = self.build_gen.wrapping_add(1);
            let rev = self.build_gen;
            let raw = Arc::clone(raw);
            let cat = Arc::clone(cat);
            let prices = self.prices.clone();
            self.spawn(ctx, move || {
                let res = inventory::parse_bytes(&raw, &cat)
                    .map(|inv| {
                        let inv = Arc::new(inv);
                        let model = Model::new(&inv, &cat, prices.as_deref());
                        (inv, model)
                    })
                    .map_err(|e| format!("{e:#}"));
                Job::Parsed { rev, res }
            });
        }
    }

    fn rebuild_model(&mut self, ctx: &egui::Context) {
        if let (Some(inv), Some(cat)) = (&self.inv, &self.catalog) {
            self.build_gen = self.build_gen.wrapping_add(1);
            let rev = self.build_gen;
            let inv = Arc::clone(inv);
            let cat = Arc::clone(cat);
            let prices = self.prices.clone();
            self.spawn(ctx, move || {
                let model = Model::new(&inv, &cat, prices.as_deref());
                Job::Built { rev, model }
            });
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            let (mark, _) = ui.allocate_exact_size(egui::vec2(29.0, 38.0), egui::Sense::hover());
            art::icon(ui.painter(), mark.center(), 29.0, art::Icon::Brand, ACCENT);
            ui.label(
                RichText::new("INFRAME")
                    .font(widgets::display_font(23.0))
                    .extra_letter_spacing(1.6),
            );
            ui.add_space(3.0);
            ui.separator();
            ui.spacing_mut().item_spacing.x = 4.0;
            let tabs: Vec<Tab> = self.settings.visible().collect();
            let labels: Vec<_> = tabs
                .iter()
                .map(|tab| {
                    ui.painter().layout_no_wrap(
                        tab.nav().0.to_owned(),
                        egui::FontId::proportional(15.0),
                        if self.tab == *tab { widgets::TEXT } else { MUTED },
                    )
                })
                .collect();
            let tab_space = ui.available_width() - 190.0;
            let labels_width: f32 = labels.iter().map(|t| t.size().x + 16.0).sum();
            let with_icons = labels_width + tabs.len() as f32 * 22.0 <= tab_space;
            if labels_width > tab_space {
                ui.menu_button(self.tab.nav().0, |ui| {
                    for &tab in &tabs {
                        if ui.selectable_label(self.tab == tab, tab.nav().0).clicked() {
                            self.tab = tab;
                            self.settings.last = tab;
                            self.settings.save();
                            ui.close();
                        }
                    }
                });
            } else {
                for (tab, text) in tabs.into_iter().zip(labels) {
                    let (label, glyph) = tab.nav();
                    let active = self.tab == tab;
                    let width = text.size().x + if with_icons { 34.0 } else { 12.0 };
                    let (r, response) =
                        ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
                    response
                        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, label));
                    if active || response.hovered() {
                        ui.painter().rect_filled(
                            r,
                            5.0,
                            if active {
                                tab.tint().linear_multiply(0.19)
                            } else {
                                widgets::RAISED
                            },
                        );
                    }
                    if with_icons {
                        art::icon(
                            ui.painter(),
                            egui::pos2(r.left() + 15.0, r.center().y),
                            15.0,
                            glyph,
                            if active { tab.tint() } else { MUTED },
                        );
                    }
                    let text_x = r.left() + if with_icons { 28.0 } else { 6.0 };
                    ui.painter().galley(
                        egui::pos2(text_x, r.center().y - text.size().y / 2.0),
                        text,
                        widgets::TEXT,
                    );
                    if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.tab = tab;
                        if self.settings.last != tab {
                            self.settings.last = tab;
                            self.settings.save();
                        }
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (r, response) =
                    ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, "Settings")
                });
                let lit = self.settings_open || response.hovered();
                if lit {
                    ui.painter().rect_filled(r, 5.0, widgets::RAISED);
                }
                art::icon(ui.painter(), r.center(), 17.0, art::Icon::Gear, if lit { widgets::TEXT } else { MUTED });
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Settings")
                    .clicked()
                {
                    self.settings_open = true;
                }
                let can = self.busy.is_none() && self.catalog.is_some();
                if ui
                    .add_enabled(can, widgets::primary_button("Refresh from game"))
                    .on_hover_text("Read your inventory and refresh market prices (F5)")
                    .clicked()
                {
                    self.refresh(&ctx);
                }
            });
        });

        if let Some(e) = self.error.clone() {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(BAD.linear_multiply(0.15))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&e).color(BAD));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                self.error = None;
                            }
                        });
                    });
                });
        }

        if let Some(report) = self.shared.account.trade_banner.clone() {
            let color = if report.errors.is_empty() { GOOD } else { BAD };
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(color.linear_multiply(0.14))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(report.summary()).color(color));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                self.shared.account.trade_banner = None;
                            }
                        });
                    });
                    for err in &report.errors {
                        ui.label(RichText::new(err).size(12.5).color(BAD));
                    }
                });
        }
    }

    fn settings_dialog(&mut self, ctx: &egui::Context) {
        let auto_sync = self.shared.account.auto_sync_trades;
        let (changed, actions) = settings::dialog(ctx, &mut self.settings, auto_sync);
        if changed {
            ctx.set_zoom_factor(self.settings.zoom);
            self.settings.save();
        }
        if actions.update_names {
            self.load_catalog(true, ctx);
            // The world tab reads node names again with its next download.
            self.world_names = None;
        }
        if actions.update_prices {
            self.load_prices(true, ctx);
        }
        if let Some(on) = actions.auto_sync {
            self.shared.account.set_auto_sync_trades(on);
        }
        if actions.close {
            self.settings_open = false;
        }
    }

    fn footer(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let loading = self
                .busy
                .or(self.shared.prices_loading.then_some("Loading prices"));
            let label = loading.unwrap_or(match self.source {
                Some(Source::Game) => "Inventory refreshed",
                Some(Source::Disk) => "Saved inventory",
                None => "Awaiting inventory",
            });
            let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 16.0), egui::Sense::hover());
            ui.painter().circle_filled(
                r.center(),
                3.0,
                if loading.is_some() {
                    widgets::RARE
                } else if self.source.is_some() {
                    widgets::GOOD
                } else {
                    MUTED
                },
            );
            ui.label(RichText::new(label).size(12.0).color(MUTED));
            if loading.is_some() {
                ui.add(egui::Spinner::new().size(12.0));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("F5   Refresh").monospace().size(11.0).color(MUTED));
                let searchable = self.shared.model.is_some()
                    || self.tab == Tab::Weapons && self.catalog.is_some()
                    || self.tab == Tab::World && self.world.is_some()
                    || self.tab == Tab::Groups && self.history.is_some()
                    || self.tab == Tab::Listings && self.shared.account.user.is_some();
                if self.tab != Tab::Stats && searchable {
                    ui.separator();
                    ui.label(
                        RichText::new("Ctrl F   Search")
                            .monospace()
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            });
        });
    }

    fn banner(&mut self, ui: &mut egui::Ui) {
        use widgets::fmt_num;
        let summary = if let Some(m) = &self.shared.model {
            match self.tab {
                Tab::Inventory => format!(
                    "{} item entries    /    {} tradable entries",
                    fmt_num(m.items.len() as u64),
                    fmt_num(m.stats.tradable_entries)
                ),
                Tab::Relics => format!(
                    "{} relics owned    /    {} relic types",
                    fmt_num(m.stats.total_relics_owned),
                    fmt_num(m.relics.len() as u64)
                ),
                Tab::Sets => format!(
                    "{} sets in your collection    /    {} complete copies",
                    fmt_num(m.sets.len() as u64),
                    fmt_num(m.stats.complete_sets)
                ),
                Tab::World => self.world_summary(),
                Tab::Market => self.market_summary(),
                Tab::Groups => self.groups_summary(),
                Tab::Listings => listings_tab::State::summary(&self.shared.account),
                Tab::Weapons => self.weapons_summary(),
                Tab::Stats => self
                    .inv
                    .as_ref()
                    .map(|i| {
                        format!(
                            "Mastery rank {}    /    {} trades left today",
                            i.summary.mastery_rank, i.summary.trades_left
                        )
                    })
                    .unwrap_or_default(),
            }
        } else {
            match self.tab {
                Tab::Market => self.market_summary(),
                Tab::Groups => self.groups_summary(),
                Tab::Listings => listings_tab::State::summary(&self.shared.account),
                Tab::Weapons => self.weapons_summary(),
                Tab::World => self.world_summary(),
                _ => "Warframe inventory companion".into(),
            }
        };
        self.banners.show(ui, self.tab, &summary);
    }

    fn weapons_summary(&self) -> String {
        let Some(cat) = &self.catalog else {
            return "Damage, fire rate, crit and status for every weapon".into();
        };
        let (incarnon, rank40) = cat.weapon_counts();
        format!(
            "{} weapons    /    {} with Incarnon    /    {} reach rank 40",
            widgets::fmt_num(cat.weapons().len() as u64),
            incarnon,
            rank40
        )
    }

    fn world_summary(&self) -> String {
        let Some(w) = &self.world else {
            return if self.world_loading {
                "Downloading the world state".into()
            } else {
                "Void fissures, sorties and Baro Ki'Teer".into()
            };
        };
        let now = world::now_ms();
        let (mut normal, mut sp, mut storm) = (0usize, 0usize, 0usize);
        for f in &w.fissures {
            if f.expiry > now {
                match f.kind {
                    world::FissureKind::Normal => normal += 1,
                    world::FissureKind::SteelPath => sp += 1,
                    world::FissureKind::Storm => storm += 1,
                }
            }
        }
        format!("{normal} fissures open    /    {sp} Steel Path    /    {storm} void storms")
    }

    fn groups_summary(&self) -> String {
        let groups = self.groups_tab.group_count();
        if groups == 0 {
            return "Follow the prices of items you pick".into();
        }
        let items = self.groups_tab.item_count();
        format!(
            "{} {}    /    {} {} followed",
            widgets::fmt_num(groups as u64),
            if groups == 1 { "group" } else { "groups" },
            widgets::fmt_num(items as u64),
            if items == 1 { "item" } else { "items" },
        )
    }

    fn market_summary(&self) -> String {
        match &self.history {
            Some(h) if !h.dates.is_empty() => format!(
                "{} items tracked    /    {} days of sales",
                widgets::fmt_num(h.entries.len() as u64),
                h.dates.len()
            ),
            _ if self.shared.prices_loading => "Downloading two weeks of market statistics".into(),
            _ => "Prices over time from warframe.market".into(),
        }
    }

    fn empty_state(&self, ui: &mut egui::Ui) {
        ui.add_space((ui.available_height() * 0.24).max(12.0));
        ui.vertical_centered(|ui| {
            if self.busy.is_some() {
                ui.spinner();
                return;
            }
            let (r, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
            art::icon(ui.painter(), r.center(), 38.0, art::Icon::Box, ACCENT);
            widgets::heading(ui, "No inventory yet");
            ui.add_space(6.0);
            ui.label(
                RichText::new("Start Warframe and log in, then press Refresh from game.").color(MUTED),
            );
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);

        let refresh = ctx.input(|i| i.key_pressed(egui::Key::F5));
        if refresh && self.busy.is_none() && self.catalog.is_some() {
            self.refresh(&ctx);
        }
        let every = self.settings.price_refresh_secs;
        if every > 0 {
            let every = Duration::from_secs(every);
            let since = self.prices_at.elapsed();
            if since >= every {
                self.refresh_prices(&ctx);
            } else {
                ctx.request_repaint_after(every - since);
            }
        }

        egui::Panel::top("header")
            .frame(widgets::header_frame())
            .show(ui, |ui| self.header(ui));

        egui::Panel::bottom("status-bar")
            .frame(widgets::header_frame())
            .show(ui, |ui| self.footer(ui));
        if self.settings_open {
            self.settings_dialog(&ctx);
        }
        if self.reward_screen.is_none() {
            egui::Panel::top("section-banner")
                .frame(egui::Frame::new().fill(widgets::BG).inner_margin(egui::Margin {
                    left: 18,
                    right: 18,
                    top: 5,
                    bottom: 13,
                }))
                .show(ui, |ui| self.banner(ui));
        }

        if let Some(screen) = &self.reward_screen {
            let mut dismissed = false;
            egui::Panel::top("rewards")
                .frame(widgets::header_frame())
                .show(ui, |ui| {
                    dismissed = rewards_panel::show(ui, screen);
                });
            if dismissed {
                self.reward_screen = None;
            }
        }

        // The Market tab needs no inventory.
        if self.tab == Tab::Market {
            let loading = self.shared.prices_loading;
            self.market_tab.show(
                ui,
                &mut self.shared,
                self.history.as_ref(),
                loading,
                self.catalog.as_deref(),
            );
            return;
        }
        // Nor does the Groups tab, which shows market prices only.
        // Baro's group reads the world state, downloaded as on the World tab.
        if self.tab == Tab::Groups {
            let stale = self
                .world_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(self.settings.world_refresh_secs));
            if self.groups_tab.wants_world() && stale {
                self.load_world(&ctx);
            }
            let loading = self.shared.prices_loading;
            self.groups_tab.show(
                ui,
                &mut self.shared,
                groups_tab::Input {
                    history: self.history.as_ref(),
                    loading,
                    shops: self.shops.as_deref(),
                    world: self.world.as_ref(),
                    world_loading: self.world_loading,
                    catalog: self.catalog.as_deref(),
                },
            );
            return;
        }
        // Nor does the World tab. It downloads the world state when opened
        // and again every two minutes while it stays open.
        if self.tab == Tab::World {
            let stale = self
                .world_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(self.settings.world_refresh_secs));
            if stale {
                self.load_world(&ctx);
            }
            self.world_tab.show(
                ui,
                world_tab::Input {
                    world: self.world.as_ref(),
                    loading: self.world_loading,
                    error: self.world_error.as_deref(),
                    catalog: self.catalog.as_deref(),
                    model: self.shared.model.as_ref(),
                },
            );
            return;
        }
        // The Listings tab signs in without an inventory. Its set list
        // says when it needs one.
        if self.tab == Tab::Listings {
            self.listings_tab.show(ui, &mut self.shared);
            return;
        }
        // So does the Weapons tab, which reads the item data only.
        if self.tab == Tab::Weapons {
            self.weapons_tab
                .show(ui, self.catalog.as_deref(), self.busy.is_some(), &mut self.shared.icons);
            return;
        }
        if self.shared.model.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.empty_state(ui));
            return;
        }

        match self.tab {
            Tab::Inventory => self.inventory_tab.show(ui, &mut self.shared),
            Tab::Relics => self.relics_tab.show(ui, &mut self.shared),
            Tab::Sets => self.sets_tab.show(ui, &mut self.shared),
            Tab::World | Tab::Market | Tab::Groups | Tab::Listings | Tab::Weapons => {}
            Tab::Stats => {
                if let (Some(inv), Some(model)) = (&self.inv, &self.shared.model) {
                    stats_tab::show(ui, &inv.summary, model);
                }
            }
        }
    }
}
