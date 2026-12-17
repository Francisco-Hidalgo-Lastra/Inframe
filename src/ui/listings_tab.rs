//! Signing into warframe.market, posting sell orders for complete prime sets,
//! duplicate mods, and duplicate arcanes in bulk, and changing or removing
//! the account's orders.

use ahash::{AHashMap, AHashSet};
use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use super::account::{Account, Quote, QuoteKey, SellLine, Target};
use super::icons::{self, Icons};
use super::inventory_tab;
use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, ROW_H, SearchQuery, fmt_num, fmt_plat};
use super::{Live, Shared};
use crate::market::{self, PriceBook};
use crate::model::{Item, MarketKey, Model, PrimeSet};
use crate::wfm::{Draft, MyOrder, Patch};

pub const TINT: Color32 = Color32::from_rgb(232, 181, 98);

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Sets,
    Mods,
    Arcanes,
    Orders,
}

impl View {
    const ALL: [(Self, &'static str); 4] = [
        (Self::Sets, "Prime sets"),
        (Self::Mods, "Duplicate mods"),
        (Self::Arcanes, "Duplicate arcanes"),
        (Self::Orders, "Your orders"),
    ];

    fn idx(self) -> usize {
        match self {
            Self::Sets => 0,
            Self::Mods => 1,
            Self::Arcanes => 2,
            Self::Orders => 3,
        }
    }

    fn item_col_label(self) -> &'static str {
        match self {
            Self::Sets => "Set",
            Self::Mods => "Mod",
            Self::Arcanes => "Arcane",
            Self::Orders => "Item",
        }
    }

    fn qty_col_label(self) -> &'static str {
        match self {
            Self::Sets => "Owned",
            Self::Mods | Self::Arcanes => "Spare",
            Self::Orders => "Qty",
        }
    }

    fn noun_plural(self) -> &'static str {
        match self {
            Self::Sets => "sets",
            Self::Mods => "mods",
            Self::Arcanes => "arcanes",
            Self::Orders => "orders",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Plat,
    Qty,
}

#[derive(Clone, PartialEq, Eq)]
enum DetailTarget {
    Set(String),
    Item(QuoteKey),
}

struct CachedEntry {
    /// Name displayed in the table row.
    name: String,
    /// Full name used in bulk job summaries/errors (e.g. "Mesa Prime Set").
    sell_name: String,
    /// Optional inline badge ("vaulted" or "rank 5").
    badge: Option<String>,
    badge_color: Color32,
    /// Complete copies (sets) or spare duplicate copies (mods/arcanes).
    owned: u64,
    /// Daily completed-sales median from `PriceBook`, used for instant
    /// min-plat filtering and sorting before live quotes arrive.
    avg_plat: Option<f64>,
    key: QuoteKey,
    detail: DetailTarget,
}

struct CachedOrder {
    order_idx: usize,
    name: String,
    key: Option<QuoteKey>,
}

pub struct State {
    account_open: bool,
    view: View,
    email: String,
    password: String,
    token: String,
    /// Prices typed in the sell tables, by variant key.
    prices: AHashMap<QuoteKey, u64>,
    /// Quantities typed in the sell tables, by variant key.
    quantities: AHashMap<QuoteKey, u64>,
    /// Items left out of the next post, by variant key.
    unchecked: AHashSet<QuoteKey>,
    /// Price and quantity typed for an order, by order id.
    edits: AHashMap<String, (u64, u64)>,
    /// Orders picked for a bulk action, by id.
    picked: AHashSet<String>,
    only_sets: bool,
    /// "Remove" was clicked once; the next click removes.
    confirm_remove: bool,
    /// Search query per sub-tab (`Sets`, `Mods`, `Arcanes`, `Orders`).
    search: [String; 4],
    /// Minimum plat filter per sub-tab (`Sets`, `Mods`, `Arcanes`, `Orders`).
    min_plat: [u64; 4],
    /// Sort column and direction per sub-tab.
    sort_by: [SortBy; 4],
    sort_desc: [bool; 4],
    /// Cached unfiltered entries for the active sell sub-tab, invalidated on model/price/view change.
    cached_entries: Vec<CachedEntry>,
    cached_entries_sig: Option<(usize, usize, u64, usize, View)>,
    /// Cached resolved account orders, invalidated on order/item/filter change.
    cached_orders: Vec<CachedOrder>,
    cached_orders_sig: Option<(u64, usize, usize, bool)>,
    /// Item or set currently shown in the left detail panel.
    selected_detail: Option<DetailTarget>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            account_open: false,
            view: View::Sets,
            email: String::new(),
            password: String::new(),
            token: String::new(),
            prices: AHashMap::new(),
            quantities: AHashMap::new(),
            unchecked: AHashSet::new(),
            edits: AHashMap::new(),
            picked: AHashSet::new(),
            only_sets: false,
            confirm_remove: false,
            // Default to 10p on Mods so hundreds of 1p common mods aren't
            // queued for live WFM quotes until the user lowers it.
            search: Default::default(),
            min_plat: [0, 10, 0, 0],
            sort_by: [SortBy::Name; 4],
            sort_desc: [false; 4],
            cached_entries: Vec::new(),
            cached_entries_sig: None,
            cached_orders: Vec::new(),
            cached_orders_sig: None,
            selected_detail: None,
        }
    }
}

fn set_key(slug: &str) -> QuoteKey {
    QuoteKey {
        slug: slug.to_owned(),
        rank: None,
        subtype: None,
    }
}

fn quote_text(q: Option<&Quote>) -> (String, Color32) {
    match q {
        None => ("–".into(), MUTED),
        Some(Quote::Loading) => ("…".into(), MUTED),
        Some(Quote::Lowest(Some(p))) => (fmt_plat(*p as f64), widgets::TEXT),
        Some(Quote::Lowest(None)) => ("none".into(), MUTED),
        Some(Quote::Failed(_)) => ("error".into(), BAD),
    }
}

/// Effective platinum used for filtering and sorting a sellable entry:
/// live in-game price when known, otherwise the completed-sales median.
fn effective_plat(entry: &CachedEntry, quote: Option<&Quote>) -> Option<f64> {
    match quote {
        Some(Quote::Lowest(Some(p))) => Some(*p as f64),
        _ => entry.avg_plat,
    }
}

fn build_sell_entries(model: &Model, prices: Option<&PriceBook>, view: View) -> Vec<CachedEntry> {
    match view {
        View::Sets => {
            let mut out: Vec<CachedEntry> = model
                .sets
                .iter()
                .filter_map(|s| {
                    if s.complete == 0 {
                        return None;
                    }
                    let slug = s.slug.as_deref()?;
                    let key = set_key(slug);
                    Some(CachedEntry {
                        name: s.name.clone(),
                        sell_name: format!("{} Set", s.name),
                        badge: s.vaulted.then(|| "vaulted".to_owned()),
                        badge_color: BAD,
                        owned: s.complete,
                        avg_plat: s.price.and_then(|p| p.value()),
                        key,
                        detail: DetailTarget::Set(slug.to_owned()),
                    })
                })
                .collect();
            out.sort_by(|a, b| widgets::cmp_ignore_case(&a.name, &b.name));
            out
        }
        View::Mods => {
            let spares = inventory_tab::spare_quantities(&model.items);
            let mut merged: AHashMap<QuoteKey, usize> = AHashMap::new();
            let mut out: Vec<CachedEntry> = Vec::new();
            for (item, &spare) in model.items.iter().zip(&spares) {
                if spare == 0 || item.row.category != "Mods" || !item.row.tradable {
                    continue;
                }
                let Some(mk) = &item.market else {
                    continue;
                };
                let key = QuoteKey::from(mk);
                if let Some(&idx) = merged.get(&key) {
                    out[idx].owned += spare;
                    if out[idx].avg_plat.is_none() {
                        out[idx].avg_plat = item.unit_value();
                    }
                    continue;
                }
                let rank_badge = key.rank.filter(|&r| r > 0).map(|r| format!("rank {r}"));
                let sell_name = match &rank_badge {
                    Some(b) => format!("{} ({b})", item.row.name),
                    None => item.row.name.clone(),
                };
                merged.insert(key.clone(), out.len());
                out.push(CachedEntry {
                    name: item.row.name.clone(),
                    sell_name,
                    badge: rank_badge,
                    badge_color: MUTED,
                    owned: spare,
                    avg_plat: item.unit_value(),
                    detail: DetailTarget::Item(key.clone()),
                    key,
                });
            }
            out.sort_by(|a, b| {
                widgets::cmp_ignore_case(&a.name, &b.name).then(a.key.rank.cmp(&b.key.rank))
            });
            out
        }
        View::Arcanes => {
            // Group all stacks of each tradable arcane to count total unranked-equivalent
            // copies; show only when the player has enough for a 2nd max-rank arcane,
            // and price/list at max rank only.
            struct ArcaneGroup<'a> {
                item: &'a Item,
                slug: &'a str,
                max_rank: u64,
                total_copies: u64,
                max_rank_price: Option<f64>,
            }
            let mut groups: AHashMap<&str, ArcaneGroup<'_>> = AHashMap::new();
            for item in &model.items {
                if item.row.category != "Arcanes" || !item.row.tradable {
                    continue;
                }
                let Some(mk) = &item.market else {
                    continue;
                };
                let max_rank = item.row.max_rank.unwrap_or(5);
                let copies =
                    item.row.count * inventory_tab::arcane_copies(item.row.rank.unwrap_or(0));
                let entry = groups
                    .entry(mk.slug.as_str())
                    .or_insert_with(|| ArcaneGroup {
                        item,
                        slug: mk.slug.as_str(),
                        max_rank,
                        total_copies: 0,
                        max_rank_price: None,
                    });
                entry.total_copies += copies;
                entry.max_rank = entry.max_rank.max(max_rank);
                if item.row.rank == Some(entry.max_rank) && entry.max_rank_price.is_none() {
                    entry.max_rank_price = item.unit_value();
                }
            }
            let mut out: Vec<CachedEntry> = groups
                .into_values()
                .filter_map(|g| {
                    let need_one = inventory_tab::arcane_copies(g.max_rank);
                    let spare_max_sets = (g.total_copies / need_one).saturating_sub(1);
                    if spare_max_sets == 0 {
                        return None;
                    }
                    let key = QuoteKey {
                        slug: g.slug.to_owned(),
                        rank: Some(g.max_rank),
                        subtype: None,
                    };
                    let avg_plat = prices
                        .and_then(|p| p.price_exact_rank(&g.item.row.path, Some(g.max_rank), None))
                        .and_then(|p| p.value())
                        .or(g.max_rank_price);
                    let badge = format!("rank {}", g.max_rank);
                    Some(CachedEntry {
                        name: g.item.row.name.clone(),
                        sell_name: format!("{} ({badge})", g.item.row.name),
                        badge: Some(badge),
                        badge_color: MUTED,
                        owned: spare_max_sets,
                        avg_plat,
                        detail: DetailTarget::Item(key.clone()),
                        key,
                    })
                })
                .collect();
            out.sort_by(|a, b| widgets::cmp_ignore_case(&a.name, &b.name));
            out
        }
        View::Orders => Vec::new(),
    }
}

fn filter_and_sort_entries(
    entries: &[CachedEntry],
    quotes: &AHashMap<QuoteKey, Quote>,
    search: &str,
    min_plat: u64,
    sort_by: SortBy,
    sort_desc: bool,
) -> Vec<usize> {
    let query = SearchQuery::new(search);
    let min_f = min_plat as f64;
    let mut visible: Vec<usize> = (0..entries.len())
        .filter(|&i| {
            let e = &entries[i];
            if !query.is_empty() {
                let matches = match &e.badge {
                    Some(b) => query.matches_multi(&[&e.name, b]),
                    None => query.matches(&e.name),
                };
                if !matches {
                    return false;
                }
            }
            if min_plat == 0 {
                return true;
            }
            effective_plat(e, quotes.get(&e.key)).is_some_and(|p| p >= min_f)
        })
        .collect();
    visible.sort_by(|&ai, &bi| {
        let (a, b) = (&entries[ai], &entries[bi]);
        let tie = widgets::cmp_ignore_case(&a.name, &b.name).then(a.key.rank.cmp(&b.key.rank));
        let ord = match sort_by {
            SortBy::Name => tie,
            SortBy::Plat => {
                let pa = effective_plat(a, quotes.get(&a.key)).unwrap_or(-1.0);
                let pb = effective_plat(b, quotes.get(&b.key)).unwrap_or(-1.0);
                pa.total_cmp(&pb).then(tie)
            }
            SortBy::Qty => a.owned.cmp(&b.owned).then(tie),
        };
        if sort_desc { ord.reverse() } else { ord }
    });
    visible
}

fn filter_and_sort_orders(
    cached: &[CachedOrder],
    orders: &[MyOrder],
    search: &str,
    min_plat: u64,
    sort_by: SortBy,
    sort_desc: bool,
) -> Vec<usize> {
    let query = SearchQuery::new(search);
    let mut visible: Vec<usize> = (0..cached.len())
        .filter(|&i| {
            let r = &cached[i];
            let o = &orders[r.order_idx];
            if o.platinum < min_plat {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            match &o.subtype {
                Some(sub) => query.matches_multi(&[&r.name, sub]),
                None => query.matches(&r.name),
            }
        })
        .collect();
    visible.sort_by(|&ai, &bi| {
        let (a, b) = (&cached[ai], &cached[bi]);
        let (oa, ob) = (&orders[a.order_idx], &orders[b.order_idx]);
        let tie = widgets::cmp_ignore_case(&a.name, &b.name).then(ob.sell.cmp(&oa.sell));
        let ord = match sort_by {
            SortBy::Name => tie,
            SortBy::Plat => oa.platinum.cmp(&ob.platinum).then(tie),
            SortBy::Qty => oa.quantity.cmp(&ob.quantity).then(tie),
        };
        if sort_desc { ord.reverse() } else { ord }
    });
    visible
}

/// Renders the search bar and `Min plat` filter bar shared by all sub-tabs.
/// Returns `(search_changed, min_plat_changed)`.
fn filter_bar(
    ui: &mut egui::Ui,
    search: &mut String,
    hint: &str,
    min_plat: &mut u64,
    shown: usize,
    total: usize,
) -> (bool, bool) {
    let mut search_changed = false;
    let mut min_changed = false;
    ui.horizontal_wrapped(|ui| {
        search_changed = widgets::search_box(ui, search, hint, 260.0);
        ui.separator();
        ui.label(RichText::new("Min plat").color(MUTED));
        min_changed = ui
            .add(egui::DragValue::new(min_plat).range(0..=99_999).suffix("p"))
            .on_hover_text("Only show rows at or above this platinum price")
            .changed();
        if *min_plat > 0
            && ui
                .small_button("×")
                .on_hover_text("Clear minimum plat")
                .clicked()
        {
            *min_plat = 0;
            min_changed = true;
        }
        if shown < total {
            ui.separator();
            ui.label(
                RichText::new(format!("{shown} of {total} shown"))
                    .size(12.5)
                    .color(MUTED),
            );
        }
    });
    (search_changed, min_changed)
}

/// Finds the inventory item for `key` and either the total owned at that exact
/// rank (for mods/items) or total raw copies across all stacks (for arcanes).
fn find_item_for_key<'a>(model: &'a Model, key: &QuoteKey) -> Option<(&'a Item, u64, bool)> {
    let mut exact_first: Option<&Item> = None;
    let mut exact_owned = 0u64;
    let mut slug_first: Option<&Item> = None;
    let mut arcane_total_copies = 0u64;
    for it in &model.items {
        let Some(mk) = &it.market else {
            continue;
        };
        if mk.slug != key.slug {
            continue;
        }
        if slug_first.is_none() {
            slug_first = Some(it);
        }
        if it.row.category == "Arcanes" {
            arcane_total_copies +=
                it.row.count * inventory_tab::arcane_copies(it.row.rank.unwrap_or(0));
        }
        if mk.rank == key.rank && mk.subtype == key.subtype.as_deref() {
            if exact_first.is_none() {
                exact_first = Some(it);
            }
            exact_owned += it.row.count;
        }
    }
    if let Some(it) = slug_first
        && it.row.category == "Arcanes"
    {
        return Some((exact_first.unwrap_or(it), arcane_total_copies, true));
    }
    exact_first.map(|it| (it, exact_owned, false))
}

fn market_key_for_detail(model: &Model, detail: &DetailTarget) -> Option<MarketKey> {
    match detail {
        DetailTarget::Set(slug) => model
            .sets
            .iter()
            .find(|s| s.slug.as_deref() == Some(slug.as_str()))
            .and_then(|s| s.slug.clone())
            .map(|slug| MarketKey {
                slug,
                rank: None,
                subtype: None,
            }),
        DetailTarget::Item(key) => find_item_for_key(model, key).map(|(it, _, _)| MarketKey {
            slug: key.slug.clone(),
            rank: key.rank,
            subtype: it.market.as_ref().and_then(|m| m.subtype),
        }),
    }
}

impl State {
    pub fn show(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        // Resolve the detail panel's target and request its live orders.
        let live_key = self.selected_detail.as_ref().and_then(|d| {
            shared
                .model
                .as_ref()
                .and_then(|m| market_key_for_detail(m, d))
        });
        if self.selected_detail.is_some() && shared.model.is_some() && live_key.is_none() {
            self.selected_detail = None;
        }
        if let Some(k) = &live_key {
            shared.request_orders(k);
        }

        let compact_account = shared.account.user.is_some()
            && ui.available_width() < if self.selected_detail.is_some() { 1510.0 } else { 1160.0 };
        if compact_account {
            let mut open = self.account_open;
            egui::Window::new("Market account")
                .open(&mut open)
                .default_width(330.0)
                .vscroll(true)
                .show(ui.ctx(), |ui| self.account(ui, &mut shared.account));
            self.account_open = open;
        } else {
            let max_left = (ui.available_width() - 800.0).clamp(330.0, 420.0);
            egui::Panel::left("listings-account")
                .resizable(true)
                .default_size(345.0)
                .size_range(330.0..=max_left)
                .frame(widgets::side_frame())
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.account(ui, &mut shared.account));
                });
        }
        let detail = self
            .selected_detail
            .clone()
            .filter(|_| shared.account.user.is_some() && shared.model.is_some());
        if let Some(detail) = detail {
            let full = widgets::inspector(ui, "listings-detail", 790.0, |ui| {
                let Shared {
                    model,
                    prices,
                    live,
                    icons,
                    account,
                    ..
                } = shared;
                if let Some(model) = model.as_ref() {
                    let live_orders = live_key.as_ref().and_then(|k| live.get(k));
                    let mut close = false;
                    match &detail {
                        DetailTarget::Set(slug) => {
                            if let Some(s) =
                                model.sets.iter().find(|s| s.slug.as_deref() == Some(slug))
                            {
                                let quote = account.quotes.get(&set_key(slug));
                                set_details(
                                    ui,
                                    s,
                                    model,
                                    live_orders,
                                    quote,
                                    icons,
                                    &mut close,
                                );
                            }
                        }
                        DetailTarget::Item(key) => {
                            if let Some((item, total_owned, is_arcane)) =
                                find_item_for_key(model, key)
                            {
                                let quote = account.quotes.get(key);
                                let spare = self
                                    .cached_entries
                                    .iter()
                                    .find(|e| &e.key == key)
                                    .map(|e| e.owned);
                                let avg_plat = prices
                                    .as_deref()
                                    .and_then(|p| {
                                        p.price_exact_rank(
                                            &item.row.path,
                                            key.rank,
                                            key.subtype.as_deref(),
                                        )
                                    })
                                    .and_then(|p| p.value())
                                    .or_else(|| {
                                        (!is_arcane || item.row.rank == key.rank)
                                            .then(|| item.unit_value())
                                            .flatten()
                                    });
                                item_details(
                                    ui,
                                    item,
                                    total_owned,
                                    is_arcane,
                                    spare,
                                    avg_plat,
                                    key,
                                    live_orders,
                                    quote,
                                    &mut close,
                                );
                            }
                        }
                    }
                    if close {
                        self.selected_detail = None;
                    }
                }
            });
            if full {
                return;
            }
        }
        widgets::workspace(ui, 1180.0, |ui| {
            ui.horizontal_wrapped(|ui| {
                if compact_account && ui.button("Account").clicked() {
                    self.account_open = true;
                }
                for (v, label) in View::ALL {
                    let active = self.view == v;
                    let text = RichText::new(label).font(widgets::display_font(20.0));
                    let text = if active {
                        text.color(TINT)
                    } else {
                        text.color(MUTED)
                    };
                    if ui.add(egui::Button::selectable(active, text)).clicked() && !active {
                        self.view = v;
                        self.confirm_remove = false;
                        shared.account.cancel_pending_quotes();
                    }
                }
            });
            ui.add_space(6.0);
            if shared.account.user.is_none() {
                ui.add_space(30.0);
                ui.label(
                    RichText::new(
                        "Sign in to warframe.market on the left to post and manage listings.",
                    )
                    .color(MUTED),
                );
                return;
            }
            match self.view {
                View::Sets | View::Mods | View::Arcanes => {
                    self.sell_view(ui, shared, self.view)
                }
                View::Orders => self.orders(ui, shared),
            }
        });
    }

    fn account(&mut self, ui: &mut egui::Ui, acc: &mut Account) {
        widgets::heading(ui, "warframe.market");
        if let Some(user) = &acc.user {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Signed in as").color(MUTED));
                ui.label(RichText::new(&user.ingame_name).strong().color(TINT));
            });
            ui.add_space(6.0);
            if let Some(orders) = &acc.orders {
                let mut sell_count = 0usize;
                let mut visible = 0usize;
                let mut value = 0u64;
                for o in orders {
                    if o.sell {
                        sell_count += 1;
                        if o.visible {
                            visible += 1;
                        }
                        value += o.platinum * o.quantity;
                    }
                }
                widgets::metrics(
                    ui,
                    &[
                        ("Sell orders", fmt_num(sell_count as u64), widgets::TEXT),
                        ("Listed value", fmt_plat(value as f64), ACCENT),
                    ],
                );
                ui.label(
                    RichText::new(format!(
                        "{visible} visible, {} hidden, {} buy orders",
                        sell_count - visible,
                        orders.len() - sell_count
                    ))
                    .size(12.5)
                    .color(MUTED),
                );
            } else if acc.orders_loading {
                ui.spinner();
            }
            if let Some(e) = &acc.orders_error {
                ui.label(RichText::new(e).color(BAD));
            }
            ui.add_space(8.0);
            let mut auto_sync = acc.auto_sync_trades;
            if ui
                .checkbox(&mut auto_sync, "Auto-update listings on trade")
                .on_hover_text(
                    "Watches Warframe's EE.log for completed trades and automatically \
                     removes or reduces the quantity of matching visible sell orders.",
                )
                .changed()
            {
                acc.set_auto_sync_trades(auto_sync);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !acc.orders_loading && !acc.busy(),
                        egui::Button::new("Reload orders"),
                    )
                    .clicked()
                {
                    acc.reload_orders();
                }
                if ui
                    .button("Sign out")
                    .on_hover_text("Forgets the saved session")
                    .clicked()
                {
                    acc.sign_out();
                }
            });
            ui.add_space(10.0);
            acc.job_status(ui);
            if !acc.trade_history.is_empty() {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    widgets::eyebrow(ui, "Recent trade updates");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Clear").clicked() {
                            acc.trade_history.clear();
                        }
                    });
                });
                ui.add_space(2.0);
                for report in &acc.trade_history {
                    let color = if report.errors.is_empty() { GOOD } else { BAD };
                    ui.label(RichText::new(report.summary()).size(12.5).color(color));
                    for e in &report.errors {
                        ui.label(RichText::new(e).size(12.0).color(BAD));
                    }
                }
            }
            return;
        }

        ui.label(RichText::new("Sign in to post sell orders from Inframe.").color(MUTED));
        ui.add_space(8.0);
        let mut submit = false;
        egui::Grid::new("signin")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                ui.label("Email");
                ui.add(egui::TextEdit::singleline(&mut self.email).desired_width(210.0));
                ui.end_row();
                ui.label("Password");
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(210.0),
                );
                submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.end_row();
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let can = !acc.signing_in && !self.email.trim().is_empty() && !self.password.is_empty();
            submit |= ui
                .add_enabled(can, widgets::primary_button("Sign in"))
                .clicked();
            if acc.signing_in {
                ui.spinner();
            }
            if submit && can {
                acc.sign_in(&self.email, &self.password);
                self.password.clear();
            }
        });
        if let Some(e) = &acc.auth_error {
            ui.add_space(4.0);
            ui.label(RichText::new(e).color(BAD));
        }
        ui.add_space(10.0);
        egui::CollapsingHeader::new("Sign in with a token instead").show(ui, |ui| {
            ui.label(
                RichText::new(
                    "Sign in on warframe.market in your browser, then copy the value of its JWT cookie here.",
                )
                .size(12.5)
                .color(MUTED),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.token)
                    .password(true)
                    .hint_text("JWT cookie value")
                    .desired_width(ui.available_width()),
            );
            if ui
                .add_enabled(!acc.signing_in && !self.token.trim().is_empty(), egui::Button::new("Use token"))
                .clicked()
            {
                acc.use_token(&self.token);
                self.token.clear();
            }
        });
        ui.add_space(10.0);
        ui.label(
            RichText::new(
                "Inframe sends your email and password to warframe.market only and never saves them. \
                 It saves the session token in ~/.local/share/inframe/wfm_token, readable by you only. \
                 Sign out to delete it.",
            )
            .size(12.0)
            .color(MUTED),
        );
    }

    fn sell_view(&mut self, ui: &mut egui::Ui, shared: &mut Shared, view: View) {
        let Shared {
            model,
            model_rev,
            prices,
            account: acc,
            ..
        } = shared;
        let Some(model) = model.as_ref() else {
            ui.label(
                RichText::new(
                    "Load your inventory with Refresh from game to see what you can sell.",
                )
                .color(MUTED),
            );
            return;
        };
        let prices_ptr = prices
            .as_ref()
            .map(|p| std::sync::Arc::as_ptr(p) as usize)
            .unwrap_or(0);
        let sig = (
            model.sets.as_ptr() as usize,
            model.items.len(),
            *model_rev,
            prices_ptr,
            view,
        );
        if self.cached_entries_sig != Some(sig) {
            self.cached_entries_sig = Some(sig);
            self.cached_entries = build_sell_entries(model, prices.as_deref(), view);
        }
        if self.cached_entries.is_empty() {
            let empty = match view {
                View::Sets => "You have no complete prime sets.",
                View::Mods => "You have no spare duplicate tradable mods.",
                View::Arcanes => "You have no arcanes with enough copies for a second max rank.",
                View::Orders => "",
            };
            ui.label(RichText::new(empty).color(MUTED));
            return;
        }

        let intro = match view {
            View::Sets => {
                "Each price starts 1p under the cheapest seller in game now, leaving out your own \
                 orders. Posting a set you already list updates that order's price and quantity."
            }
            View::Mods => {
                "Holds back one copy of each mod (your highest ranked copy). Each price starts 1p \
                 under the cheapest seller in game for the same rank."
            }
            View::Arcanes => {
                "Arcanes with enough copies for at least one spare max-rank set (holding back one \
                 max-rank set for yourself). Prices and listings are for max rank only."
            }
            View::Orders => "",
        };
        ui.label(RichText::new(intro).size(13.0).color(MUTED));
        ui.add_space(6.0);

        let v_idx = view.idx();
        let visible_preview = filter_and_sort_entries(
            &self.cached_entries,
            &acc.quotes,
            &self.search[v_idx],
            self.min_plat[v_idx],
            self.sort_by[v_idx],
            self.sort_desc[v_idx],
        );
        let hint = match view {
            View::Sets => "Search prime sets",
            View::Mods => "Search duplicate mods",
            View::Arcanes => "Search duplicate arcanes",
            View::Orders => "Search orders",
        };
        let (search_changed, min_changed) = filter_bar(
            ui,
            &mut self.search[v_idx],
            hint,
            &mut self.min_plat[v_idx],
            visible_preview.len(),
            self.cached_entries.len(),
        );
        if min_changed {
            acc.cancel_pending_quotes();
        }
        ui.add_space(4.0);

        let visible = if search_changed || min_changed {
            filter_and_sort_entries(
                &self.cached_entries,
                &acc.quotes,
                &self.search[v_idx],
                self.min_plat[v_idx],
                self.sort_by[v_idx],
                self.sort_desc[v_idx],
            )
        } else {
            visible_preview
        };

        // Only request live quotes for rows passing the current min-plat filter.
        if visible
            .iter()
            .any(|&i| !acc.quotes.contains_key(&self.cached_entries[i].key))
        {
            acc.request_quotes(
                visible.iter().map(|&i| self.cached_entries[i].key.clone()),
                false,
            );
        }

        let mut total_ready = 0usize;
        let mut updates = 0usize;
        let mut checking = 0usize;
        let mut all_checked = !visible.is_empty();
        for &i in &visible {
            let e = &self.cached_entries[i];
            let quote = acc.quotes.get(&e.key);
            if matches!(quote, Some(Quote::Loading)) {
                checking += 1;
            }
            if self.unchecked.contains(&e.key) {
                all_checked = false;
                continue;
            }
            let price = self
                .prices
                .get(&e.key)
                .copied()
                .or_else(|| quote.and_then(Quote::suggested))
                .unwrap_or(0);
            if price > 0 {
                total_ready += 1;
                if acc.sell_order(&e.key).is_some() {
                    updates += 1;
                }
            }
        }

        ui.horizontal_wrapped(|ui| {
            let listings = |n: usize| {
                if n == 1 {
                    "1 listing".to_owned()
                } else {
                    format!("{n} listings")
                }
            };
            let label = match (total_ready - updates, updates) {
                (n, 0) => format!("Post {}", listings(n)),
                (0, u) => format!("Update {}", listings(u)),
                (n, u) => format!("Post {n}, update {u}"),
            };
            if ui
                .add_enabled(
                    total_ready > 0 && !acc.busy(),
                    widgets::primary_button(&label),
                )
                .on_disabled_hover_text("Tick rows that have a price")
                .clicked()
            {
                let mut lines = Vec::with_capacity(total_ready);
                for &i in &visible {
                    let e = &self.cached_entries[i];
                    if self.unchecked.contains(&e.key) {
                        continue;
                    }
                    let price = self
                        .prices
                        .get(&e.key)
                        .copied()
                        .or_else(|| acc.quotes.get(&e.key).and_then(Quote::suggested))
                        .unwrap_or(0);
                    if price > 0 {
                        let qty = self.quantities.get(&e.key).copied().unwrap_or(e.owned);
                        lines.push(SellLine {
                            name: e.sell_name.clone(),
                            draft: Draft {
                                sell: true,
                                slug: e.key.slug.clone(),
                                platinum: price,
                                quantity: qty,
                                rank: e.key.rank,
                                subtype: e.key.subtype.clone(),
                            },
                            existing: acc.sell_order(&e.key).map(|o| o.id.clone()),
                        });
                    }
                }
                acc.sell(lines);
                for &i in &visible {
                    self.prices.remove(&self.cached_entries[i].key);
                }
            }
            if ui
                .add_enabled(
                    checking == 0 && !visible.is_empty(),
                    egui::Button::new("Check prices again"),
                )
                .on_hover_text(
                    "Asks warframe.market again for the cheapest seller in game of each shown row",
                )
                .clicked()
            {
                acc.request_quotes(
                    visible.iter().map(|&i| self.cached_entries[i].key.clone()),
                    true,
                );
                for &i in &visible {
                    self.prices.remove(&self.cached_entries[i].key);
                }
            }
            if checking > 0 {
                ui.spinner();
                let total = visible.len();
                let done = total.saturating_sub(checking);
                ui.label(
                    RichText::new(format!("Checking {done} of {total} {}", view.noun_plural()))
                        .color(MUTED),
                );
            } else if let Some(at) = acc.quotes_updated_at {
                let secs = at.elapsed().as_secs();
                let age = if secs < 60 {
                    "Checked just now".to_owned()
                } else {
                    format!("Checked {}m ago", secs / 60)
                };
                ui.label(RichText::new(age).size(12.5).color(MUTED));
            }
        });
        ui.add_space(4.0);
        acc.job_status(ui);
        ui.add_space(4.0);

        if visible.is_empty() {
            ui.label(
                RichText::new(format!(
                    "No {} match the current filter.",
                    view.noun_plural()
                ))
                .color(MUTED),
            );
            return;
        }

        // Let clicking any non-control part of a row open its details on the left.
        ui.style_mut().interaction.selectable_labels = false;
        let mut clicked_detail: Option<DetailTarget> = None;
        let right = egui::Layout::right_to_left(egui::Align::Center);
        let sort_by = &mut self.sort_by[v_idx];
        let sort_desc = &mut self.sort_desc[v_idx];

        listing_table(ui, "sell-table-scroll", |ui| {
            TableBuilder::new(ui)
                .id_salt(("sell-table", v_idx))
                .striped(true)
                .sense(egui::Sense::click())
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::exact(28.0))
                .column(Column::remainder().at_least(150.0).clip(true))
                .column(Column::exact(62.0))
                .column(Column::exact(96.0))
                .column(Column::exact(92.0))
                .column(Column::exact(64.0))
                .column(Column::exact(104.0))
                .header(ROW_H, |mut h| {
                    h.col(|ui| {
                        let mut all = all_checked;
                        if ui
                            .checkbox(&mut all, "")
                            .on_hover_text("Tick or untick every shown row")
                            .changed()
                        {
                            if all {
                                for &i in &visible {
                                    self.unchecked.remove(&self.cached_entries[i].key);
                                }
                            } else {
                                for &i in &visible {
                                    self.unchecked.insert(self.cached_entries[i].key.clone());
                                }
                            }
                        }
                    });
                    h.col(|ui| {
                        widgets::sort_header(
                            ui,
                            view.item_col_label(),
                            SortBy::Name,
                            sort_by,
                            sort_desc,
                            false,
                        );
                    });
                    h.col(|ui| {
                        ui.with_layout(right, |ui| {
                            widgets::sort_header(
                                ui,
                                view.qty_col_label(),
                                SortBy::Qty,
                                sort_by,
                                sort_desc,
                                true,
                            );
                        });
                    });
                    h.col(|ui| {
                        ui.with_layout(right, |ui| {
                            widgets::sort_header(ui, "In game", SortBy::Plat, sort_by, sort_desc, true);
                        });
                    })
                    .1
                    .on_hover_text("Cheapest sell order from a player in game now");
                    h.col(|ui| {
                        ui.with_layout(right, |ui| widgets::eyebrow(ui, "Your price"));
                    });
                    h.col(|ui| {
                        ui.with_layout(right, |ui| widgets::eyebrow(ui, "Qty"));
                    });
                    h.col(|ui| {
                        ui.with_layout(right, |ui| widgets::eyebrow(ui, "Listed"));
                    })
                    .1
                    .on_hover_text("Your current order for this item");
                })
                .body(|body| {
                    body.rows(ROW_H, visible.len(), |mut row| {
                        let e = &self.cached_entries[visible[row.index()]];
                        let quote = acc.quotes.get(&e.key);
                        row.set_selected(self.selected_detail.as_ref() == Some(&e.detail));
                        row.col(|ui| {
                            ui.push_id(&e.key, |ui| {
                                let mut on = !self.unchecked.contains(&e.key);
                                if ui.checkbox(&mut on, "").changed() {
                                    if on {
                                        self.unchecked.remove(&e.key);
                                    } else {
                                        self.unchecked.insert(e.key.clone());
                                    }
                                }
                            });
                        });
                        row.col(|ui| {
                            ui.label(&e.name);
                            if let Some(badge) = &e.badge {
                                ui.label(RichText::new(badge).size(11.5).color(e.badge_color));
                            }
                        });
                        row.col(|ui| {
                            ui.with_layout(right, |ui| {
                                ui.label(RichText::new(fmt_num(e.owned)).monospace().color(GOOD));
                            });
                        });
                        row.col(|ui| {
                            ui.with_layout(right, |ui| {
                                let (text, color) = quote_text(quote);
                                let r = ui.label(RichText::new(text).monospace().color(color));
                                if let Some(Quote::Failed(err)) = quote {
                                    r.on_hover_text(err);
                                }
                            });
                        });
                        row.col(|ui| {
                            ui.push_id((&e.key, "price"), |ui| {
                                ui.with_layout(right, |ui| {
                                    let suggested = quote.and_then(Quote::suggested);
                                    let mut p =
                                        self.prices.get(&e.key).copied().or(suggested).unwrap_or(0);
                                    let r = ui.add(
                                        egui::DragValue::new(&mut p).range(0..=99_999).suffix("p"),
                                    );
                                    if r.changed() {
                                        self.prices.insert(e.key.clone(), p);
                                    }
                                });
                            });
                        });
                        row.col(|ui| {
                            ui.push_id((&e.key, "qty"), |ui| {
                                ui.with_layout(right, |ui| {
                                    let mut q = self.quantities.get(&e.key).copied().unwrap_or(e.owned);
                                    if ui
                                        .add(egui::DragValue::new(&mut q).range(1..=e.owned.max(1)))
                                        .changed()
                                    {
                                        self.quantities.insert(e.key.clone(), q);
                                    }
                                });
                            });
                        });
                        row.col(|ui| {
                            ui.with_layout(right, |ui| match acc.sell_order(&e.key) {
                                Some(o) => {
                                    let text =
                                        format!("{} × {}", fmt_plat(o.platinum as f64), o.quantity);
                                    let color = if o.visible { ACCENT } else { MUTED };
                                    ui.label(RichText::new(text).monospace().color(color))
                                        .on_hover_text(if o.visible { "Visible" } else { "Hidden" });
                                }
                                None => {
                                    ui.label(RichText::new("–").color(MUTED));
                                }
                            });
                        });
                        if row.response().clicked() {
                            clicked_detail = Some(e.detail.clone());
                        }
                    });
                });
        });
        if let Some(detail) = clicked_detail {
            self.selected_detail = Some(detail);
        }
    }

    fn orders(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let Shared {
            model,
            account: acc,
            ..
        } = shared;
        let Some(orders_slice) = acc.orders.as_deref() else {
            if acc.orders_loading {
                ui.spinner();
            } else if let Some(e) = &acc.orders_error {
                ui.label(RichText::new(e).color(BAD));
            }
            return;
        };
        let sig = (
            acc.revision,
            orders_slice.as_ptr() as usize,
            orders_slice.len(),
            self.only_sets,
        );
        if self.cached_orders_sig != Some(sig) {
            self.cached_orders_sig = Some(sig);
            self.cached_orders = orders_slice
                .iter()
                .enumerate()
                .filter_map(|(order_idx, o)| {
                    let (name, key) = acc.order_item(o);
                    if self.only_sets && !key.as_ref().is_some_and(|k| k.slug.ends_with("_set")) {
                        return None;
                    }
                    Some(CachedOrder {
                        order_idx,
                        name,
                        key,
                    })
                })
                .collect();
            let ids: AHashSet<&str> = self
                .cached_orders
                .iter()
                .map(|r| orders_slice[r.order_idx].id.as_str())
                .collect();
            self.picked.retain(|id| ids.contains(id.as_str()));
            self.edits.retain(|id, _| ids.contains(id.as_str()));
        }

        if self.cached_orders.is_empty() && !self.only_sets {
            ui.label(RichText::new("You have no orders on warframe.market.").color(MUTED));
            return;
        }

        let v_idx = View::Orders.idx();
        let visible = filter_and_sort_orders(
            &self.cached_orders,
            orders_slice,
            &self.search[v_idx],
            self.min_plat[v_idx],
            self.sort_by[v_idx],
            self.sort_desc[v_idx],
        );

        let target = |r: &CachedOrder, o: &MyOrder| {
            r.key.clone().map(|key| Target {
                id: o.id.clone(),
                name: r.name.clone(),
                key,
            })
        };

        let mut picked_count = 0usize;
        let mut has_picked_sell = false;
        let mut all_picked = !visible.is_empty();
        for &ci in &visible {
            let r = &self.cached_orders[ci];
            let o = &orders_slice[r.order_idx];
            if self.picked.contains(&o.id) {
                picked_count += 1;
                if o.sell && r.key.is_some() {
                    has_picked_sell = true;
                }
            } else {
                all_picked = false;
            }
        }
        let busy = acc.busy();

        let mut reprice_targets: Option<Vec<(Target, u64)>> = None;
        let mut update_changes: Option<Vec<(Target, Patch)>> = None;
        let mut delete_targets: Option<Vec<Target>> = None;

        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.only_sets, "Only prime sets");
            ui.separator();
            ui.label(RichText::new(format!("{picked_count} picked")).color(MUTED));
            let any = picked_count > 0 && !busy;
            if ui
                .add_enabled(any && has_picked_sell, egui::Button::new("Reprice 1p under"))
                .on_hover_text(
                    "Sets each picked sell order to 1p under the cheapest seller in game now, \
                     leaving out your own orders. Orders nobody in game undercuts keep their price.",
                )
                .clicked()
            {
                reprice_targets = Some(
                    visible
                        .iter()
                        .filter_map(|&ci| {
                            let r = &self.cached_orders[ci];
                            let o = &orders_slice[r.order_idx];
                            if o.sell && self.picked.contains(&o.id) {
                                target(r, o).map(|t| (t, o.platinum))
                            } else {
                                None
                            }
                        })
                        .collect(),
                );
                self.confirm_remove = false;
            }
            for (label, visible_flag) in [("Hide", false), ("Show", true)] {
                if ui.add_enabled(any, egui::Button::new(label)).clicked() {
                    update_changes = Some(
                        visible
                            .iter()
                            .filter_map(|&ci| {
                                let r = &self.cached_orders[ci];
                                let o = &orders_slice[r.order_idx];
                                if self.picked.contains(&o.id) && o.visible != visible_flag {
                                    target(r, o).map(|t| {
                                        (
                                            t,
                                            Patch {
                                                visible: Some(visible_flag),
                                                ..Default::default()
                                            },
                                        )
                                    })
                                } else {
                                    None
                                }
                            })
                            .collect(),
                    );
                    self.confirm_remove = false;
                }
            }
            let remove_label = if self.confirm_remove {
                format!("Confirm: remove {picked_count}")
            } else {
                "Remove".to_owned()
            };
            let remove = egui::Button::new(RichText::new(remove_label).color(BAD));
            if ui.add_enabled(any, remove).clicked() {
                if self.confirm_remove {
                    delete_targets = Some(
                        visible
                            .iter()
                            .filter_map(|&ci| {
                                let r = &self.cached_orders[ci];
                                let o = &orders_slice[r.order_idx];
                                self.picked.contains(&o.id).then(|| target(r, o)).flatten()
                            })
                            .collect(),
                    );
                    self.picked.clear();
                    self.confirm_remove = false;
                } else {
                    self.confirm_remove = true;
                }
            }
        });
        if picked_count == 0 {
            self.confirm_remove = false;
        }
        ui.add_space(4.0);
        filter_bar(
            ui,
            &mut self.search[v_idx],
            "Search your orders",
            &mut self.min_plat[v_idx],
            visible.len(),
            self.cached_orders.len(),
        );

        let right = egui::Layout::right_to_left(egui::Align::Center);
        let mut actions: Vec<(Target, Patch)> = Vec::new();
        let mut removals: Vec<Target> = Vec::new();

        ui.add_space(4.0);
        let _ = orders_slice;
        acc.job_status(ui);
        ui.add_space(4.0);

        let Some(orders_slice) = acc.orders.as_deref() else {
            return;
        };
        let quotes = &acc.quotes;
        let visible = filter_and_sort_orders(
            &self.cached_orders,
            orders_slice,
            &self.search[v_idx],
            self.min_plat[v_idx],
            self.sort_by[v_idx],
            self.sort_desc[v_idx],
        );

        ui.style_mut().interaction.selectable_labels = false;
        let mut clicked_detail: Option<DetailTarget> = None;
        let sort_by = &mut self.sort_by[v_idx];
        let sort_desc = &mut self.sort_desc[v_idx];

        listing_table(ui, "my-orders-scroll", |ui| {
            TableBuilder::new(ui)
                .id_salt("my-orders")
                .striped(true)
                .sense(egui::Sense::click())
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::exact(28.0))
                .column(Column::remainder().at_least(150.0).clip(true))
                .column(Column::exact(44.0))
                .column(Column::exact(80.0))
                .column(Column::exact(92.0))
                .column(Column::exact(64.0))
                .column(Column::exact(58.0))
                .column(Column::exact(96.0))
                .header(ROW_H, |mut h| {
                    h.col(|ui| {
                        let mut all = all_picked;
                        if ui
                            .checkbox(&mut all, "")
                            .on_hover_text("Pick every shown order")
                            .changed()
                        {
                            if all {
                                for &ci in &visible {
                                    self.picked.insert(
                                        orders_slice[self.cached_orders[ci].order_idx].id.clone(),
                                    );
                                }
                            } else {
                                for &ci in &visible {
                                    self.picked
                                        .remove(&orders_slice[self.cached_orders[ci].order_idx].id);
                                }
                            }
                        }
                    });
                    h.col(|ui| {
                        widgets::sort_header(ui, "Item", SortBy::Name, sort_by, sort_desc, false);
                    });
                    h.col(|ui| widgets::eyebrow(ui, "Type"));
                    h.col(|ui| {
                        ui.with_layout(right, |ui| widgets::eyebrow(ui, "In game"));
                    })
                    .1
                    .on_hover_text(
                        "Cheapest sell order from a player in game, when Inframe has checked it",
                    );
                    h.col(|ui| {
                        ui.with_layout(right, |ui| {
                            widgets::sort_header(ui, "Price", SortBy::Plat, sort_by, sort_desc, true);
                        });
                    });
                    h.col(|ui| {
                        ui.with_layout(right, |ui| {
                            widgets::sort_header(ui, "Qty", SortBy::Qty, sort_by, sort_desc, true);
                        });
                    });
                    h.col(|ui| widgets::eyebrow(ui, "Shown"));
                    h.col(|_| {});
                })
                .body(|body| {
                    body.rows(ROW_H, visible.len(), |mut row| {
                        let r = &self.cached_orders[visible[row.index()]];
                        let o = &orders_slice[r.order_idx];
                        let detail = r.key.as_ref().and_then(|k| {
                            let m = model.as_ref()?;
                            if m.sets
                                .iter()
                                .any(|s| s.slug.as_deref() == Some(k.slug.as_str()))
                            {
                                Some(DetailTarget::Set(k.slug.clone()))
                            } else if find_item_for_key(m, k).is_some() {
                                Some(DetailTarget::Item(k.clone()))
                            } else {
                                None
                            }
                        });
                        row.set_selected(
                            detail.is_some() && self.selected_detail.as_ref() == detail.as_ref(),
                        );
                        row.col(|ui| {
                            ui.push_id(&o.id, |ui| {
                                let mut on = self.picked.contains(&o.id);
                                if ui.checkbox(&mut on, "").changed() {
                                    if on {
                                        self.picked.insert(o.id.clone());
                                    } else {
                                        self.picked.remove(&o.id);
                                    }
                                }
                            });
                        });
                        row.col(|ui| {
                            ui.label(&r.name);
                            if let Some(rank) = o.rank {
                                ui.label(
                                    RichText::new(format!("rank {rank}"))
                                        .size(12.0)
                                        .color(MUTED),
                                );
                            }
                            if let Some(sub) = &o.subtype {
                                ui.label(RichText::new(sub).size(12.0).color(MUTED));
                            }
                        });
                        row.col(|ui| {
                            let (t, c) = if o.sell {
                                ("Sell", GOOD)
                            } else {
                                ("Buy", widgets::RARE)
                            };
                            ui.label(RichText::new(t).color(c));
                        });
                        row.col(|ui| {
                            ui.with_layout(right, |ui| {
                                let q = r.key.as_ref().and_then(|k| quotes.get(k));
                                let (text, color) = quote_text(q);
                                ui.label(RichText::new(text).monospace().color(color));
                            });
                        });
                        let (mut p, mut q) = self
                            .edits
                            .get(&o.id)
                            .copied()
                            .unwrap_or((o.platinum, o.quantity));
                        let mut changed = false;
                        row.col(|ui| {
                            ui.push_id((&o.id, "p"), |ui| {
                                ui.with_layout(right, |ui| {
                                    changed |= ui
                                        .add(egui::DragValue::new(&mut p).range(1..=99_999).suffix("p"))
                                        .changed();
                                });
                            });
                        });
                        row.col(|ui| {
                            ui.push_id((&o.id, "q"), |ui| {
                                ui.with_layout(right, |ui| {
                                    changed |= ui
                                        .add(egui::DragValue::new(&mut q).range(1..=9_999))
                                        .changed();
                                });
                            });
                        });
                        if changed {
                            if (p, q) == (o.platinum, o.quantity) {
                                self.edits.remove(&o.id);
                            } else {
                                self.edits.insert(o.id.clone(), (p, q));
                            }
                        }
                        row.col(|ui| {
                            ui.push_id((&o.id, "vis"), |ui| {
                                let mut v = o.visible;
                                if ui
                                    .add_enabled(!busy, egui::Checkbox::without_text(&mut v))
                                    .changed()
                                    && let Some(t) = target(r, o)
                                {
                                    actions.push((
                                        t,
                                        Patch {
                                            visible: Some(v),
                                            ..Default::default()
                                        },
                                    ));
                                }
                            });
                        });
                        row.col(|ui| {
                            let edited = self.edits.get(&o.id).copied();
                            if let Some((p, q)) = edited {
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Save").small())
                                    .clicked()
                                    && let Some(t) = target(r, o)
                                {
                                    actions.push((
                                        t,
                                        Patch {
                                            platinum: Some(p),
                                            quantity: Some(q),
                                            ..Default::default()
                                        },
                                    ));
                                    self.edits.remove(&o.id);
                                }
                                if ui
                                    .small_button("↺")
                                    .on_hover_text("Undo the edit")
                                    .clicked()
                                {
                                    self.edits.remove(&o.id);
                                }
                            } else if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(RichText::new("✕").color(BAD)).small(),
                                )
                                .on_hover_text("Remove this order")
                                .clicked()
                                && let Some(t) = target(r, o)
                            {
                                removals.push(t);
                            }
                        });
                        if row.response().clicked()
                            && let Some(d) = detail
                        {
                            clicked_detail = Some(d);
                        }
                    });
                });
        });
        if let Some(d) = clicked_detail {
            self.selected_detail = Some(d);
        }
        if let Some(sells) = reprice_targets {
            acc.reprice(sells);
        }
        if let Some(changes) = update_changes {
            acc.update(changes);
        }
        if let Some(del) = delete_targets {
            acc.delete(del);
        }
        if !actions.is_empty() {
            acc.update(actions);
        }
        if !removals.is_empty() {
            acc.delete(removals);
        }
    }

    pub fn summary(acc: &Account) -> String {
        match (&acc.user, &acc.orders) {
            (Some(u), Some(o)) => {
                let sell = o.iter().filter(|o| o.sell).count();
                format!(
                    "Signed in as {}    /    {} sell {}",
                    u.ingame_name,
                    fmt_num(sell as u64),
                    if sell == 1 { "order" } else { "orders" }
                )
            }
            (Some(u), None) => format!("Signed in as {}", u.ingame_name),
            _ if acc.signing_in => "Signing in to warframe.market".into(),
            _ => "Post and manage your warframe.market sell orders".into(),
        }
    }
}

fn listing_table(ui: &mut egui::Ui, id: &str, contents: impl FnOnce(&mut egui::Ui)) {
    // Leave room for the editable price, quantity and order actions even at high zoom.
    if ui.available_width() < 750.0 {
        egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
            ui.set_width(750.0);
            contents(ui);
        });
    } else {
        contents(ui);
    }
}

fn price_text(p: Option<f64>) -> String {
    p.map(fmt_plat).unwrap_or_else(|| "–".into())
}

fn parts_sum(s: &PrimeSet) -> Option<f64> {
    s.parts
        .iter()
        .map(|p| p.price.and_then(|x| x.value()).map(|v| v * p.needed as f64))
        .sum()
}

fn set_details(
    ui: &mut egui::Ui,
    s: &PrimeSet,
    model: &Model,
    live: Option<&Live>,
    quote: Option<&Quote>,
    icons: &mut Icons,
    close: &mut bool,
) {
    *close = widgets::inspector_header(ui, s.kind);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{} Set", s.name)).font(widgets::display_font(23.0)));
        if s.complete > 0 {
            widgets::chip(ui, &format!("{} complete", s.complete), GOOD);
        }
        if s.vaulted {
            widgets::chip(ui, "Vaulted", BAD);
        }
        if let Some(slug) = &s.slug {
            ui.hyperlink_to("warframe.market", market::item_url(slug));
        }
    });
    if let Some(path) = &s.icon {
        ui.add_space(4.0);
        icons::card(ui, icons, path, &s.name, 300.0);
    }
    ui.add_space(4.0);
    let (live_text, live_color) = quote_text(quote);
    widgets::metrics(
        ui,
        &[
            ("In game", live_text, live_color),
            (
                "Avg sold",
                price_text(s.price.and_then(|p| p.value())),
                ACCENT,
            ),
            ("Parts sum", price_text(parts_sum(s)), widgets::TEXT),
        ],
    );
    ui.add_space(8.0);

    widgets::heading(ui, "Set components");
    let right = egui::Layout::right_to_left(egui::Align::Center);
    TableBuilder::new(ui)
        .id_salt("listings-set-parts")
        .striped(true)
        .vscroll(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::remainder().at_least(120.0).clip(true))
        .column(Column::exact(48.0))
        .column(Column::exact(54.0))
        .header(ROW_H, |mut h| {
            h.col(|ui| {
                ui.label(RichText::new("Part").color(MUTED).strong());
            });
            for label in ["Owned", "Price"] {
                h.col(|ui| {
                    ui.with_layout(right, |ui| {
                        ui.label(RichText::new(label).color(MUTED).strong());
                    });
                });
            }
        })
        .body(|mut body| {
            let prefix = format!("{} ", s.name);
            for p in &s.parts {
                let short_name = p.name.strip_prefix(&prefix).unwrap_or(&p.name);
                let relics = model
                    .drops_from
                    .get(&p.path)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                body.row(ROW_H, |mut row| {
                    row.col(|ui| {
                        let r = ui.label(short_name);
                        if !relics.is_empty() {
                            r.on_hover_ui(|ui| {
                                ui.label(RichText::new(&p.name).strong());
                                for (t, rarity) in relics {
                                    ui.label(format!("{t} ({})", rarity.label().to_lowercase()));
                                }
                            });
                        }
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let color = if p.missing() > 0 { BAD } else { widgets::TEXT };
                            let text = format!("{}/{}", p.owned, p.needed);
                            let r = ui.label(RichText::new(text).monospace().color(color));
                            if p.built > 0 {
                                r.on_hover_text(format!(
                                    "Plus {} built, which you can't trade",
                                    p.built
                                ));
                            }
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let t = price_text(p.price.and_then(|x| x.value()));
                            ui.label(RichText::new(t).monospace().color(ACCENT));
                        });
                    });
                });
            }
        });

    if s.slug.is_none() {
        return;
    }
    ui.add_space(12.0);
    widgets::heading(ui, "Live market orders");
    ui.add_space(4.0);
    match live {
        None | Some(Live::Loading) => {
            ui.spinner();
        }
        Some(Live::Failed(e)) => {
            ui.label(RichText::new(e).color(BAD));
        }
        Some(Live::Done(orders)) => {
            widgets::order_book(ui, orders);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn item_details(
    ui: &mut egui::Ui,
    item: &Item,
    total_owned: u64,
    is_arcane: bool,
    spare: Option<u64>,
    avg_plat: Option<f64>,
    key: &QuoteKey,
    live: Option<&Live>,
    quote: Option<&Quote>,
    close: &mut bool,
) {
    *close = widgets::inspector_header(ui, item.row.category);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&item.row.name).font(widgets::display_font(23.0)));
        if let Some(rank) = key.rank {
            let label = match item.row.max_rank {
                Some(max) => format!("Rank {rank}/{max}"),
                None => format!("Rank {rank}"),
            };
            widgets::chip(ui, &label, MUTED);
        }
        ui.hyperlink_to("warframe.market", market::item_url(&key.slug));
    });
    ui.add_space(4.0);
    let (live_text, live_color) = quote_text(quote);
    let qty_metric = match spare {
        Some(sp) if is_arcane => ("Spare max", fmt_num(sp), GOOD),
        Some(sp) => ("Spare", fmt_num(sp), GOOD),
        None if is_arcane => ("Copies", fmt_num(total_owned), widgets::TEXT),
        None => ("Owned", fmt_num(total_owned), widgets::TEXT),
    };
    widgets::metrics(
        ui,
        &[
            ("In game", live_text, live_color),
            ("Avg sold", price_text(avg_plat), ACCENT),
            qty_metric,
        ],
    );
    if spare.is_some() {
        let note = if is_arcane {
            let need = inventory_tab::arcane_copies(item.row.max_rank.unwrap_or(5));
            format!(
                "{} total copies across stacks ({need} per max rank)",
                fmt_num(total_owned)
            )
        } else {
            format!("{} total owned at this rank", fmt_num(total_owned))
        };
        ui.label(RichText::new(note).size(12.5).color(MUTED));
    }
    ui.add_space(12.0);
    widgets::heading(ui, "Live market orders");
    ui.add_space(4.0);
    match live {
        None | Some(Live::Loading) => {
            ui.spinner();
        }
        Some(Live::Failed(e)) => {
            ui.label(RichText::new(e).color(BAD));
        }
        Some(Live::Done(orders)) => {
            widgets::order_book(ui, orders);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wfm::{ItemIndex, User};

    fn entry(name: &str, slug: &str, owned: u64, avg_plat: Option<f64>) -> CachedEntry {
        let key = set_key(slug);
        CachedEntry {
            name: name.into(),
            sell_name: name.into(),
            badge: None,
            badge_color: MUTED,
            owned,
            avg_plat,
            detail: DetailTarget::Set(slug.into()),
            key,
        }
    }

    #[test]
    fn min_plat_and_sort_order_entries() {
        let entries = vec![
            entry("Beta", "beta", 5, Some(12.0)),
            entry("Alpha", "alpha", 1, Some(80.0)),
            entry("Gamma", "gamma", 3, Some(4.0)),
            entry("Delta", "delta", 2, None),
        ];
        let mut quotes = AHashMap::new();
        // Live quote overrides avg_plat for Beta (drops below 10p -> filtered out)
        // and supplies a live price for Delta (25p -> passes filter!).
        quotes.insert(set_key("beta"), Quote::Lowest(Some(8)));
        quotes.insert(set_key("delta"), Quote::Lowest(Some(25)));

        // Min plat 10p, sorted by plat descending: Alpha (80), Delta (25).
        let vis = filter_and_sort_entries(&entries, &quotes, "", 10, SortBy::Plat, true);
        let names: Vec<&str> = vis.iter().map(|&i| entries[i].name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "Delta"]);

        // Search filter matches case-insensitively.
        let vis = filter_and_sort_entries(&entries, &quotes, "del", 0, SortBy::Name, false);
        let names: Vec<&str> = vis.iter().map(|&i| entries[i].name.as_str()).collect();
        assert_eq!(names, vec!["Delta"]);

        // Min plat 0, sorted by qty descending: Beta (5), Gamma (3), Delta (2), Alpha (1).
        let vis = filter_and_sort_entries(&entries, &quotes, "", 0, SortBy::Qty, true);
        let names: Vec<&str> = vis.iter().map(|&i| entries[i].name.as_str()).collect();
        assert_eq!(names, vec!["Beta", "Gamma", "Delta", "Alpha"]);

        // Min plat 0, alphabetical ascending: Alpha, Beta, Delta, Gamma.
        let vis = filter_and_sort_entries(&entries, &quotes, "", 0, SortBy::Name, false);
        let names: Vec<&str> = vis.iter().map(|&i| entries[i].name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "Beta", "Delta", "Gamma"]);
    }

    #[test]
    fn min_plat_and_sort_order_account_orders() {
        let orders = vec![
            MyOrder {
                id: "1".into(),
                item_id: "a".into(),
                sell: true,
                platinum: 20,
                quantity: 4,
                rank: None,
                subtype: None,
                visible: true,
            },
            MyOrder {
                id: "2".into(),
                item_id: "b".into(),
                sell: true,
                platinum: 90,
                quantity: 1,
                rank: None,
                subtype: None,
                visible: true,
            },
            MyOrder {
                id: "3".into(),
                item_id: "c".into(),
                sell: true,
                platinum: 5,
                quantity: 10,
                rank: None,
                subtype: None,
                visible: true,
            },
        ];
        let cached = vec![
            CachedOrder {
                order_idx: 0,
                name: "Zeta".into(),
                key: None,
            },
            CachedOrder {
                order_idx: 1,
                name: "Alpha".into(),
                key: None,
            },
            CachedOrder {
                order_idx: 2,
                name: "Mid".into(),
                key: None,
            },
        ];
        let vis = filter_and_sort_orders(&cached, &orders, "", 15, SortBy::Plat, true);
        assert_eq!(vis, vec![1, 0]);
        let vis = filter_and_sort_orders(&cached, &orders, "", 0, SortBy::Qty, true);
        assert_eq!(vis, vec![2, 0, 1]);
        let vis = filter_and_sort_orders(&cached, &orders, "alp", 0, SortBy::Name, false);
        assert_eq!(vis, vec![1]);
    }

    #[test]
    fn arcanes_require_second_max_rank_and_use_max_rank_key() {
        use crate::inventory::Row;
        use crate::market::Price;
        use crate::model::ModelStats;
        use std::sync::Arc;

        let arcane = |path: &str,
                      name: &str,
                      slug: &str,
                      rank: u64,
                      max_rank: u64,
                      count: u64,
                      plat: f64| Item {
            row: Row {
                name: name.into(),
                path: path.into(),
                category: "Arcanes",
                count,
                rank: Some(rank),
                max_rank: Some(max_rank),
                tradable: true,
            },
            price: Some(Price {
                sold_median: Some(plat),
                days_ago: 0,
            }),
            market: Some(MarketKey {
                slug: slug.into(),
                rank: Some(rank),
                subtype: None,
            }),
        };

        let model = Model {
            items: vec![
                // Energize: 1x R5 (21) + 20x R0 (20) = 41 copies -> NOT enough for 2nd R5 (needs 42).
                arcane(
                    "/a/energize",
                    "Arcane Energize",
                    "arcane_energize",
                    5,
                    5,
                    1,
                    500.0,
                ),
                arcane(
                    "/a/energize",
                    "Arcane Energize",
                    "arcane_energize",
                    0,
                    5,
                    20,
                    20.0,
                ),
                // Grace: 1x R5 (21) + 1x R3 (10) + 11x R0 (11) = 42 copies -> 1 spare R5.
                arcane("/a/grace", "Arcane Grace", "arcane_grace", 5, 5, 1, 200.0),
                arcane("/a/grace", "Arcane Grace", "arcane_grace", 3, 5, 1, 80.0),
                arcane("/a/grace", "Arcane Grace", "arcane_grace", 0, 5, 11, 8.0),
                // Molt Augmented: 65x R0 = 65 copies -> floor(65/21)-1 = 2 spare R5.
                arcane("/a/molt", "Molt Augmented", "molt_augmented", 0, 5, 65, 3.0),
                // Pax Charge (max rank 3 -> 10 copies): 20x R0 -> 1 spare R3.
                arcane("/a/pax", "Pax Charge", "pax_charge", 0, 3, 20, 2.0),
            ],
            relics: Vec::new(),
            sets: Vec::new(),
            drops_from: Arc::new(AHashMap::new()),
            owned_by_path: AHashMap::new(),
            stats: ModelStats {
                tradable_entries: 0,
                tradable_total_value: 0.0,
                category_values: Vec::new(),
                prime_parts_ducats: 0,
                total_relics_owned: 0,
                relics_ev: 0.0,
                relics_by_tier: [0; 6],
                complete_sets: 0,
                incomplete_sets: 0,
                complete_set_value: 0.0,
            },
        };

        let entries = build_sell_entries(&model, None, View::Arcanes);
        let summary: Vec<(&str, u64, Option<u64>)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.owned, e.key.rank))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Arcane Grace", 1, Some(5)),
                ("Molt Augmented", 2, Some(5)),
                ("Pax Charge", 1, Some(3)),
            ]
        );
        // Grace's R5 stack price is preserved; Molt Augmented's R0 price is NOT used as R5 price.
        assert_eq!(entries[0].avg_plat, Some(200.0));
        assert_eq!(entries[1].avg_plat, None);
    }

    /// Lays out all four sub-tabs signed out and signed in, with the saved
    /// inventory and some orders, at two window widths.
    #[test]
    #[ignore = "reads the local cache"]
    fn draws_with_real_data() {
        let cat = crate::catalog::Catalog::load(false).unwrap();
        let (prices, _) = crate::market::load_bundle(false).unwrap();
        let prices = std::sync::Arc::new(prices);
        let raw = crate::api::load_saved_bytes().unwrap();
        let inv = crate::inventory::parse_bytes(&raw, &cat).unwrap();
        let model = crate::model::Model::new(&inv, &cat, Some(&prices));
        let index = std::sync::Arc::new(ItemIndex::load().unwrap());
        let ctx = egui::Context::default();
        super::super::widgets::style(&ctx);
        let mut shared = Shared {
            model: Some(model),
            model_rev: 1,
            prices: Some(prices),
            prices_loading: false,
            live: Default::default(),
            live_rev: 0,
            wanted: None,
            queue: Default::default(),
            queued: Default::default(),
            sent_at: None,
            icons: Default::default(),
            account: Account::new(&ctx),
        };
        let set = |slug: &str| index.by_slug(slug).unwrap().id.clone();
        let order = |id: &str, item: String, sell: bool, visible: bool| MyOrder {
            id: id.into(),
            item_id: item,
            sell,
            platinum: 50,
            quantity: 2,
            rank: None,
            subtype: None,
            visible,
        };
        let orders = vec![
            order("1", set("mesa_prime_set"), true, true),
            order("2", set("ash_prime_set"), true, false),
            order("3", set("arcane_energize"), false, true),
        ];
        let mut state = State::default();
        for signed_in in [false, true] {
            if signed_in {
                shared.account.user = Some(User {
                    id: "me".into(),
                    ingame_name: "Tester".into(),
                    platform: "pc".into(),
                    crossplay: true,
                });
                shared.account.items = Some(index.clone());
                shared.account.orders = Some(orders.clone());
            }
            for (view, _) in View::ALL {
                state.view = view;
                for width in [960.0, 1600.0] {
                    for frame in 0..3 {
                        if frame == 1 {
                            state.picked.insert("1".into());
                            state.edits.insert("2".into(), (40, 1));
                            state.selected_detail =
                                Some(DetailTarget::Set("mesa_prime_set".into()));
                        }
                        let mut out = ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(width, 800.0),
                                )),
                                ..Default::default()
                            },
                            |ui| state.show(ui, &mut shared),
                        );
                        out.textures_delta.clear();
                    }
                }
            }
        }
        assert!(
            !shared.account.quotes.is_empty(),
            "the sell views ask for prices"
        );
        let rows = shared.account.orders.as_ref().unwrap();
        let (name, key) = shared.account.order_item(&rows[0]);
        assert_eq!(name, "Mesa Prime Set");
        assert_eq!(key.unwrap().slug, "mesa_prime_set");
    }
}
