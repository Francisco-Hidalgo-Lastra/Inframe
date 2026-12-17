//! The read-only trader groups: what syndicate shops, vendors and Baro
//! Ki'Teer sell, with market prices and platinum per unit of cost.

use std::cmp::Ordering;

use ahash::AHashMap;
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};

use super::groups_tab::{TINT, live_metrics};
use super::market_tab::history_chart;
use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, ROW_H, fmt_num, fmt_plat};
use super::world_tab::fmt_left;
use super::{Live, Shared};
use crate::catalog::Catalog;
use crate::market;
use crate::traders::{Cost, PLACES, Shop, ShopKind};
use crate::trends::{Category, Entry, History};
use crate::world::{self, World};

/// A trader group in the left panel.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pick {
    /// Index into the shop list.
    Shop(usize),
    Baro,
}

/// The market entries of one game path.
#[derive(Clone, Copy, Default)]
struct Variants {
    /// The plain entry, or rank 0 for items with ranks.
    base: Option<usize>,
    /// Max rank, for items with ranks.
    max: Option<usize>,
}

struct Row {
    title: String,
    path: String,
    cost: Cost,
    cost_label: String,
    cost_hover: String,
    variants: Variants,
    value: Option<f32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Base,
    Max,
    Value,
}

pub struct State {
    dirty: bool,
    /// Market entries by game path.
    variants: AHashMap<String, Variants>,
    /// Tradable offers per shop, once prices have loaded.
    pub counts: Vec<Option<usize>>,
    /// Pre-grouped visible shop indices per star-chart place for the left panel.
    pub shops_by_place: Vec<(&'static str, Vec<usize>)>,
    rows: Vec<Row>,
    built_for: Option<Pick>,
    /// Precomputed unit label for the Value column (e.g. "1k standing").
    unit: String,
    /// Precomputed flag: whether any row has a max-rank variant.
    ranked: bool,
    sort: Sort,
    descending: bool,
    /// Index into `rows`, for the detail panel.
    item: Option<usize>,
    /// False for tag shops: tags differ, so platinum per tag means nothing.
    show_value: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            variants: AHashMap::new(),
            counts: Vec::new(),
            shops_by_place: Vec::new(),
            rows: Vec::new(),
            built_for: None,
            unit: "unit".into(),
            ranked: false,
            sort: Sort::Value,
            descending: true,
            item: None,
            show_value: true,
        }
    }
}

pub struct Input<'a> {
    pub shops: Option<&'a [Shop]>,
    pub world: Option<&'a World>,
    pub world_loading: bool,
    pub catalog: Option<&'a Catalog>,
    pub history: Option<&'a History>,
}

fn variants_by_path(h: &History) -> AHashMap<String, Variants> {
    let mut out: AHashMap<String, Variants> = AHashMap::new();
    for (i, e) in h.entries.iter().enumerate() {
        let Some(path) = &e.path else { continue };
        if e.key.subtype.is_some() {
            continue;
        }
        let v = out.entry(path.clone()).or_default();
        match e.key.rank {
            None | Some(0) => v.base = Some(i),
            Some(r) if Some(r) == e.max_rank => v.max = Some(i),
            Some(_) => {}
        }
    }
    out
}

fn price(h: &History, i: Option<usize>) -> Option<f32> {
    h.entries[i?].price()
}

/// Copies of an arcane that fuse into one at `rank`: 1 + 2 + ... + (rank + 1).
fn arcane_copies(rank: u64) -> u64 {
    (rank + 1) * (rank + 2) / 2
}

/// The price the value column uses, per copy bought: the max rank price
/// when the item has ranks. A max rank arcane takes many copies.
fn value_price(h: &History, v: Variants) -> Option<f32> {
    if let Some(e) = v.max.map(|i| &h.entries[i])
        && let Some(p) = e.price()
    {
        let copies = match (e.category, e.key.rank) {
            (Category::Arcanes, Some(r)) => arcane_copies(r),
            _ => 1,
        };
        return Some(p / copies as f32);
    }
    price(h, v.base)
}

fn value(h: &History, v: Variants, cost: &Cost) -> Option<f32> {
    let units = cost.units()? as f32;
    let p = value_price(h, v)?;
    Some(match cost {
        Cost::Standing(_) => p / units * 1000.0,
        _ => p / units,
    })
}

/// Animal tags from a conservation shop.
fn is_tag_cost(cost: &Cost) -> bool {
    matches!(cost, Cost::Items(items) if items.iter().all(|(p, _)| p.contains("AnimalTag")))
}

fn cost_text(cost: &Cost, cat: Option<&Catalog>) -> String {
    match cost {
        Cost::Standing(n) => format!("{} standing", fmt_num(*n)),
        Cost::Ducats { ducats, .. } => format!("{} ducats", fmt_num(*ducats)),
        Cost::Items(items) => items
            .iter()
            .map(|(path, n)| {
                let name = cat.map_or_else(
                    || crate::catalog::pretty_path(path),
                    |c| c.name(path).into_owned(),
                );
                format!("{} {name}", fmt_num(*n))
            })
            .collect::<Vec<_>>()
            .join(" + "),
        Cost::Varies => "Varies".into(),
    }
}

/// The value column's unit, such as "1k standing" or "tag".
fn value_unit(rows: &[Row], cat: Option<&Catalog>) -> String {
    let Some(first) = rows
        .iter()
        .map(|r| &r.cost)
        .find(|c| !matches!(c, Cost::Varies))
    else {
        return "unit".into();
    };
    match first {
        Cost::Standing(_) => "1k standing".into(),
        Cost::Ducats { .. } => "ducat".into(),
        _ => {
            let kinds: Vec<&str> = rows
                .iter()
                .filter_map(|r| match &r.cost {
                    Cost::Items(items) => Some(items.iter().map(|(p, _)| p.as_str())),
                    _ => None,
                })
                .flatten()
                .collect();
            if kinds.iter().all(|k| k.contains("AnimalTag")) {
                "tag".into()
            } else if kinds.windows(2).all(|w| w[0] == w[1])
                && let (Some(k), Some(c)) = (kinds.first(), cat)
            {
                c.name(k).into_owned()
            } else {
                "item".into()
            }
        }
    }
}

fn order(a: Option<f32>, b: Option<f32>) -> Ordering {
    // Rows without a value go last whichever way the column sorts.
    match (a, b) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

impl State {
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// Invalidates only Baro's rows when the live world state refreshes every
    /// two minutes, avoiding rebuilding `variants` over thousands of history entries.
    pub fn invalidate_world(&mut self) {
        if self.built_for == Some(Pick::Baro) {
            self.built_for = None;
        }
    }

    /// Rebuilds the path lookup and the shop counts after prices or shops
    /// change.
    fn refresh(&mut self, input: &Input) {
        self.dirty = false;
        self.built_for = None;
        self.variants = input.history.map(variants_by_path).unwrap_or_default();
        let shops = input.shops.unwrap_or_default();
        self.counts = shops
            .iter()
            .map(|s| {
                input.history.map(|_| {
                    s.offers
                        .iter()
                        .filter(|o| self.variants.contains_key(&o.path))
                        .count()
                })
            })
            .collect();
        self.shops_by_place.clear();
        for &place in PLACES {
            let here: Vec<usize> = (0..shops.len())
                .filter(|&i| shops[i].place == place)
                .filter(|&i| self.counts.get(i).copied().flatten() != Some(0))
                .collect();
            if !here.is_empty() {
                self.shops_by_place.push((place, here));
            }
        }
    }

    fn rebuild(&mut self, pick: Pick, input: &Input) {
        self.built_for = Some(pick);
        self.item = None;
        self.rows.clear();
        let Some(h) = input.history else { return };
        let offers: Vec<(String, Cost)> = match pick {
            Pick::Shop(i) => input
                .shops
                .and_then(|s| s.get(i))
                .map(|s| {
                    s.offers
                        .iter()
                        .map(|o| (o.path.clone(), o.cost.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            Pick::Baro => input
                .world
                .and_then(|w| w.trader.as_ref())
                .map(|t| {
                    t.items
                        .iter()
                        .map(|i| {
                            (
                                i.path.clone(),
                                Cost::Ducats {
                                    ducats: i.ducats,
                                    credits: i.credits,
                                },
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
        };
        for (path, cost) in offers {
            let Some(&variants) = self.variants.get(&path) else {
                continue;
            };
            let Some(e) = variants.base.or(variants.max).map(|i| &h.entries[i]) else {
                continue;
            };
            let cost_label = cost_text(&cost, input.catalog);
            let cost_hover = match cost {
                Cost::Ducats { credits, .. } => {
                    format!("{cost_label} and {} credits", fmt_num(credits))
                }
                _ => cost_label.clone(),
            };
            self.rows.push(Row {
                title: e.name.clone(),
                value: if is_tag_cost(&cost) {
                    None
                } else {
                    value(h, variants, &cost)
                },
                path,
                cost,
                cost_label,
                cost_hover,
                variants,
            });
        }
        self.ranked = self.rows.iter().any(|r| r.variants.max.is_some());
        self.unit = value_unit(&self.rows, input.catalog);
        // Each group opens sorted by its best buy: value, or the max rank
        // price where value means nothing.
        self.show_value = self.rows.iter().any(|r| !is_tag_cost(&r.cost));
        self.sort = if self.show_value {
            Sort::Value
        } else {
            Sort::Max
        };
        self.descending = true;
        self.sort_rows(h);
    }

    fn sort_rows(&mut self, h: &History) {
        let selected = self.item.map(|i| self.rows[i].path.clone());
        self.rows.sort_by(|a, b| {
            let ord = match self.sort {
                Sort::Name => widgets::cmp_ignore_case(&a.title, &b.title),
                Sort::Base => order(price(h, a.variants.base), price(h, b.variants.base)),
                Sort::Max => order(price(h, a.variants.max), price(h, b.variants.max)),
                Sort::Value => order(a.value, b.value),
            };
            let ord = if self.descending { ord.reverse() } else { ord };
            ord.then_with(|| widgets::cmp_ignore_case(&a.title, &b.title))
        });
        // Keep rows without a value at the bottom in both directions.
        if self.sort != Sort::Name {
            let key = |r: &Row| match self.sort {
                Sort::Base => price(h, r.variants.base).is_none(),
                Sort::Max => price(h, r.variants.max).is_none(),
                _ => r.value.is_none(),
            };
            self.rows.sort_by_key(key);
        }
        self.item = selected.and_then(|p| self.rows.iter().position(|r| r.path == p));
    }

    /// Prepares the lookup tables. Call before drawing the left panel.
    pub fn prepare(&mut self, input: &Input) {
        if self.dirty {
            self.refresh(input);
        }
    }

    /// Draws the detail panel and the table of one trader group.
    pub fn show(&mut self, ui: &mut egui::Ui, pick: Pick, input: &Input, shared: &mut Shared) {
        if self.built_for != Some(pick) {
            self.rebuild(pick, input);
        }
        let h = input.history;

        // Live orders only for the item open in the detail panel.
        let open = self.item.and_then(|i| self.rows.get(i));
        if let (Some(row), Some(h)) = (open, h) {
            for i in [row.variants.base, row.variants.max].into_iter().flatten() {
                shared.queue_orders(&h.entries[i].key);
            }
        }
        if let (Some(row), Some(h)) = (open, h) {
            let unit = self.unit.as_str();
            let mut close = false;
            let full = widgets::inspector(ui, "trader-detail", 570.0, |ui| {
                close = widgets::inspector_header(ui, "Offer details");
                details(ui, h, row, unit, input.catalog, shared);
            });
            if close {
                self.item = None;
            }
            if full {
                return;
            }
        }

        widgets::workspace(ui, 1180.0, |ui| {
            self.header(ui, pick, input);
            if h.is_none() {
                ui.add_space(20.0);
                ui.label(RichText::new("Market prices are still loading.").color(MUTED));
                return;
            }
            if pick == Pick::Baro && self.baro_away(ui, input) {
                return;
            }
            if let Some(h) = h {
                self.table(ui, h);
            }
        });
    }

    fn header(&self, ui: &mut egui::Ui, pick: Pick, input: &Input) {
        let (name, note) = match pick {
            Pick::Shop(i) => {
                let shop = input.shops.and_then(|s| s.get(i));
                let kind = match shop.map(|s| s.kind) {
                    Some(ShopKind::Syndicate) => "Syndicate shop. Prices in standing.",
                    _ => "Vendor.",
                };
                let rotates = if shop.is_some_and(|s| s.rotates) {
                    " The stock rotates, so this lists everything the shop can offer."
                } else {
                    ""
                };
                (
                    shop.map_or("Shop", |s| s.name.as_str()).to_owned(),
                    format!("{kind}{rotates}"),
                )
            }
            Pick::Baro => (
                "Baro Ki'Teer".to_owned(),
                "His current stock from the world state. Prices in ducats.".to_owned(),
            ),
        };
        ui.label(RichText::new(name).font(widgets::display_font(26.0)));
        ui.label(
            RichText::new(format!(
                "{note} Only items that trade on warframe.market are listed."
            ))
            .size(13.0)
            .color(MUTED),
        );
        ui.add_space(8.0);
    }

    /// Shows when Baro arrives while he is away. True when he is away.
    fn baro_away(&self, ui: &mut egui::Ui, input: &Input) -> bool {
        let now = world::now_ms();
        let schedule_tick = |target_ms: i64| {
            let secs_left = ((target_ms - now) / 1000).max(0);
            // `fmt_left` displays seconds only under 1 hour; above that, minute precision suffices.
            let wait = if secs_left < 3600 { 1 } else { 30 };
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(wait));
        };
        let text = match input.world.and_then(|w| w.trader.as_ref()) {
            None if input.world_loading || input.world.is_none() => {
                ui.spinner();
                "Downloading the world state".to_owned()
            }
            None => "The world state does not mention Baro Ki'Teer.".to_owned(),
            Some(t) if t.activation > now => {
                schedule_tick(t.activation);
                format!(
                    "Baro Ki'Teer arrives at {} ({}) in {}.",
                    t.place.node,
                    t.place.planet,
                    fmt_left(t.activation, now)
                )
            }
            Some(t) if t.expiry <= now => "Baro Ki'Teer has left.".to_owned(),
            Some(t) => {
                schedule_tick(t.expiry);
                ui.label(
                    RichText::new(format!(
                        "At {} ({}), leaves in {}.",
                        t.place.node,
                        t.place.planet,
                        fmt_left(t.expiry, now)
                    ))
                    .color(TINT),
                );
                ui.add_space(6.0);
                return false;
            }
        };
        ui.add_space(20.0);
        ui.label(RichText::new(text).color(MUTED));
        true
    }

    fn table(&mut self, ui: &mut egui::Ui, h: &History) {
        if self.rows.is_empty() {
            ui.add_space(18.0);
            ui.label(RichText::new("Nothing here trades on warframe.market.").color(MUTED));
            return;
        }
        let ranked = self.ranked;
        let unit = self.unit.as_str();
        let wide = ui.available_width() >= 760.0;
        ui.style_mut().interaction.selectable_labels = false;
        let mut clicked = None;
        let mut resort = false;
        let table = TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(140.0).clip(true));
        let table = if wide {
            table.column(Column::exact(190.0).clip(true))
        } else {
            table
        };
        let table = table.column(Column::exact(86.0));
        let table = if ranked {
            table.column(Column::exact(86.0))
        } else {
            table
        };
        let show_value = self.show_value;
        let table = if show_value {
            table.column(Column::exact(120.0))
        } else {
            table
        };
        table
            .header(ROW_H, |mut row| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                row.col(|ui| resort |= widgets::sort_header(ui, "Item", Sort::Name, s, d, false));
                if wide {
                    row.col(|ui| widgets::eyebrow(ui, "Cost"));
                }
                let base = if ranked { "Unranked" } else { "Sold for" };
                row.col(|ui| resort |= widgets::sort_header(ui, base, Sort::Base, s, d, true))
                    .1
                    .on_hover_text("Median price of completed sales on the last day with sales in the past two weeks.");
                if ranked {
                    row.col(|ui| resort |= widgets::sort_header(ui, "Max rank", Sort::Max, s, d, true))
                        .1
                        .on_hover_text("Median price of completed sales at max rank.");
                }
                if !show_value {
                    return;
                }
                let label = format!("p / {unit}");
                row.col(|ui| resort |= widgets::sort_header(ui, &label, Sort::Value, s, d, true))
                    .1
                    .on_hover_text(format!(
                        "Platinum per {unit} spent, from the max rank price when the item has ranks. A max rank arcane counts as the copies it takes, such as 21 for rank 5."
                    ));
            })
            .body(|body| {
                body.rows(36.0, self.rows.len(), |mut row| {
                    let i = row.index();
                    let r = &self.rows[i];
                    row.set_selected(self.item == Some(i));
                    let num = |ui: &mut egui::Ui, text: RichText| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(text.monospace());
                        });
                    };
                    let plat = |p: Option<f32>, color| {
                        p.map_or_else(|| RichText::new("–").color(MUTED), |p| RichText::new(fmt_plat(p as f64)).color(color))
                    };
                    row.col(|ui| {
                        ui.add(egui::Label::new(&r.title).truncate()).on_hover_text(&r.title);
                    });
                    if wide {
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&r.cost_label).size(13.0).color(MUTED),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&r.cost_hover);
                        });
                    }
                    row.col(|ui| num(ui, plat(price(h, r.variants.base), ACCENT)));
                    if ranked {
                        row.col(|ui| num(ui, plat(price(h, r.variants.max), ACCENT)));
                    }
                    if show_value {
                        row.col(|ui| {
                            let text = r.value.map_or_else(
                                || RichText::new("–").color(MUTED),
                                |v| RichText::new(fmt_value(v)).color(TINT),
                            );
                            num(ui, text)
                        });
                    }
                    if row.response().clicked() {
                        clicked = Some(i);
                    }
                });
            });
        if resort {
            self.sort_rows(h);
        }
        if let Some(i) = clicked {
            self.item = if self.item == Some(i) { None } else { Some(i) };
        }
    }
}

/// What an offer asks for, against what the inventory holds (O(1) lookup).
fn cost_table(ui: &mut egui::Ui, items: &[(String, u64)], cat: Option<&Catalog>, shared: &Shared) {
    let owned = |path: &str| -> Option<u64> {
        let model = shared.model.as_ref()?;
        Some(model.owned_by_path.get(path).copied().unwrap_or(0))
    };
    ui.add_space(6.0);
    widgets::eyebrow(ui, "Costs");
    TableBuilder::new(ui)
        .id_salt("trader-cost")
        .vscroll(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::remainder().clip(true))
        .columns(Column::exact(70.0), 2)
        .header(26.0, |mut header| {
            header.col(|ui| widgets::eyebrow(ui, "Item"));
            for title in ["Needed", "You have"] {
                header.col(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| widgets::eyebrow(ui, title));
                });
            }
        })
        .body(|mut body| {
            for (path, needed) in items {
                body.row(28.0, |mut row| {
                    row.col(|ui| {
                        let name = cat.map_or_else(|| crate::catalog::pretty_path(path), |c| c.name(path).into_owned());
                        ui.add(egui::Label::new(name).truncate());
                    });
                    row.col(|ui| widgets::table_number(ui, fmt_num(*needed), widgets::TEXT));
                    row.col(|ui| match owned(path) {
                        Some(n) => widgets::table_number(ui, fmt_num(n), if n >= *needed { GOOD } else { BAD }),
                        None => widgets::table_number(ui, "–".into(), MUTED),
                    });
                });
            }
        });
    if shared.model.is_none() {
        ui.label(
            RichText::new("Refresh from game to see how many you have.")
                .size(12.0)
                .color(MUTED),
        );
    }
}

/// Platinum per unit, with more decimals for small values.
fn fmt_value(v: f32) -> String {
    if v >= 10.0 {
        format!("{v:.0}p")
    } else if v >= 0.1 {
        format!("{v:.2}p")
    } else {
        format!("{v:.3}p")
    }
}

fn details(
    ui: &mut egui::Ui,
    h: &History,
    row: &Row,
    unit: &str,
    cat: Option<&Catalog>,
    shared: &Shared,
) {
    widgets::heading(ui, &row.title);
    match &row.cost {
        Cost::Items(items) => cost_table(ui, items, cat, shared),
        _ => {
            ui.label(RichText::new(format!("Costs {}.", row.cost_hover)).color(MUTED));
        }
    }
    if let Some(v) = row.value {
        ui.label(RichText::new(format!("Worth {} per {unit}.", fmt_value(v))).color(TINT));
    }
    let variants: Vec<(&str, &Entry)> = [
        (
            if row.variants.max.is_some() {
                "Unranked"
            } else {
                "Sold on the market"
            },
            row.variants.base,
        ),
        ("Max rank", row.variants.max),
    ]
    .into_iter()
    .filter_map(|(label, i)| Some((label, &h.entries[i?])))
    .collect();
    for (label, e) in &variants {
        ui.add_space(14.0);
        widgets::eyebrow(ui, label);
        let live = shared.live.get(&e.key);
        live_metrics(ui, e, live);
        ui.add_space(8.0);
        history_chart(ui, h, e);
        ui.add_space(6.0);
        match live {
            None | Some(Live::Loading) => {
                ui.spinner();
            }
            Some(Live::Failed(err)) => {
                ui.label(RichText::new(err).color(BAD));
            }
            Some(Live::Done(orders)) => {
                widgets::order_book(ui, orders);
            }
        }
    }
    ui.add_space(10.0);
    if let Some((_, e)) = variants.first() {
        ui.hyperlink_to("warframe.market", market::item_url(&e.key.slug));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcanes_need_triangle_copies() {
        assert_eq!(arcane_copies(0), 1);
        assert_eq!(arcane_copies(3), 10);
        assert_eq!(arcane_copies(5), 21);
    }

    /// Prints a few trader groups from the cached export and prices.
    #[test]
    #[ignore = "reads the local cache"]
    fn print_real_groups() {
        let shops = crate::traders::load(false).unwrap();
        let (_, h) = market::load_bundle(false).unwrap();
        let input = Input {
            shops: Some(&shops),
            world: None,
            world_loading: false,
            catalog: None,
            history: Some(&h),
        };
        let mut state = State::default();
        state.prepare(&input);
        for (i, s) in shops.iter().enumerate() {
            println!(
                "{}: {:?} tradable of {}",
                s.name,
                state.counts[i],
                s.offers.len()
            );
        }
        for name in [
            "The Business",
            "Ostron",
            "Teshin, Steel Path",
            "Solaris United",
            "Otak",
        ] {
            let i = shops.iter().position(|s| s.name == name).unwrap();
            state.rebuild(Pick::Shop(i), &input);
            println!("\n== {name}, p / {}", value_unit(&state.rows, None));
            for r in state.rows.iter().take(6) {
                println!(
                    "  {:32} {:28} base {:>6} max {:>6} value {}",
                    r.title,
                    cost_text(&r.cost, None),
                    price(&h, r.variants.base).map_or("-".into(), |p| p.to_string()),
                    price(&h, r.variants.max).map_or("-".into(), |p| p.to_string()),
                    r.value.map_or("-".into(), fmt_value)
                );
            }
        }
    }

    /// Draws Ostron, Solaris United and Otak with an item open,
    /// from the cached export and prices, at two window widths.
    #[test]
    #[ignore = "reads the local cache"]
    fn draws_real_groups() {
        let shops = crate::traders::load(false).unwrap();
        let (_, h) = market::load_bundle(false).unwrap();
        let input = Input {
            shops: Some(&shops),
            world: None,
            world_loading: false,
            catalog: None,
            history: Some(&h),
        };
        let mut shared = Shared {
            model: None,
            model_rev: 0,
            prices: None,
            prices_loading: false,
            live: Default::default(),
            live_rev: 0,
            wanted: None,
            queue: Default::default(),
            queued: Default::default(),
            sent_at: None,
            icons: Default::default(),
            account: crate::ui::account::Account::new(&egui::Context::default()),
        };
        let ctx = egui::Context::default();
        super::super::widgets::style(&ctx);
        for width in [960.0, 1600.0] {
            for name in ["Ostron", "Solaris United", "Otak", "The Business", "Son"] {
                let pick = Pick::Shop(shops.iter().position(|s| s.name == name).unwrap());
                let mut state = State::default();
                state.prepare(&input);
                for frame in 0..3 {
                    if frame == 1 {
                        state.item = Some(0);
                    }
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 800.0),
                            )),
                            ..Default::default()
                        },
                        |ui| state.show(ui, pick, &input, &mut shared),
                    );
                    out.textures_delta.clear();
                }
                assert!(!state.rows.is_empty(), "{name}");
                let tags = name == "The Business" || name == "Son";
                assert_eq!(state.show_value, !tags, "{name}");
            }
            let mut state = State::default();
            state.prepare(&input);
            let mut out = ctx.run_ui(Default::default(), |ui| {
                state.show(ui, Pick::Baro, &input, &mut shared)
            });
            out.textures_delta.clear();
        }
        assert!(!shared.queue.is_empty());
    }
}
