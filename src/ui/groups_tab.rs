//! Groups of items the player follows, with their prices.

use std::path::PathBuf;

use eframe::egui::{self, Color32, RichText, Stroke};
use egui_extras::{Column, TableBuilder};
use serde::{Deserialize, Serialize};

use super::market_tab::history_chart;
use super::traders_view::{self, Pick};
use super::widgets::{
    self, ACCENT, BAD, GOOD, LINE, MUTED, PANEL, RAISED, ROW_H, SearchQuery, TEXT, fmt_num,
    fmt_plat,
};
use super::{Live, Shared};
use crate::catalog::Catalog;
use crate::market::{self, LiveOrders};
use crate::model::MarketKey;
use crate::traders::Shop;
use crate::trends::{self, Entry, History};
use crate::world::World;

pub const TINT: Color32 = Color32::from_rgb(132, 214, 232);

/// Search results shown under the add field.
const RESULTS: usize = 10;

/// One followed item variant, as saved on disk.
#[derive(Clone, Serialize, Deserialize)]
struct Followed {
    slug: String,
    /// The title when the item was added, shown while prices load.
    name: String,
    #[serde(default)]
    rank: Option<u64>,
    #[serde(default)]
    subtype: Option<String>,
}

impl Followed {
    fn from_entry(e: &Entry) -> Self {
        Self {
            slug: e.key.slug.clone(),
            name: e.cached_title.clone(),
            rank: e.key.rank,
            subtype: e.key.subtype.map(str::to_owned),
        }
    }

    fn key(&self) -> Option<MarketKey> {
        let code = trends::subtype_code(self.subtype.as_deref())?;
        Some(MarketKey {
            slug: self.slug.clone(),
            rank: self.rank,
            subtype: trends::subtype_from_code(code)?,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Group {
    name: String,
    items: Vec<Followed>,
}

#[derive(Default, Deserialize)]
struct Saved {
    groups: Vec<Group>,
}

fn path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("groups.json")
}

/// Reads the saved groups. A file that does not parse is kept aside as
/// `groups.json.broken`, so the next save does not destroy it.
fn load() -> Vec<Group> {
    let path = path();
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    match serde_json::from_slice::<Saved>(&bytes) {
        Ok(s) => s.groups,
        Err(_) => {
            let _ = std::fs::rename(&path, path.with_extension("json.broken"));
            Vec::new()
        }
    }
}

pub struct State {
    pub dirty: bool,
    pub world_dirty: bool,
    groups: Vec<Group>,
    /// Index into `groups`.
    selected: Option<usize>,
    /// Index into the selected group's items, for the detail panel.
    item: Option<usize>,
    new_group: String,
    search: String,
    /// History entries that match `search`, most traded first.
    results: Vec<usize>,
    /// The new name while the selected group is being renamed.
    rename: Option<String>,
    /// Focus the rename field on its first frame.
    focus_rename: bool,
    confirm_delete: bool,
    /// The open trader group. Own groups are closed while one is open.
    trader: Option<Pick>,
    traders: traders_view::State,
    /// Cached resolved keys, history entry indices, and sold sum for the open group.
    group_cache_dirty: bool,
    cached_keys: Vec<Option<MarketKey>>,
    cached_entries: Vec<Option<usize>>,
    cached_sold: f32,
    queued_live_rev: u64,
}

impl Default for State {
    fn default() -> Self {
        let groups = load();
        Self {
            dirty: true,
            world_dirty: false,
            selected: (!groups.is_empty()).then_some(0),
            groups,
            item: None,
            new_group: String::new(),
            search: String::new(),
            results: Vec::new(),
            rename: None,
            focus_rename: false,
            confirm_delete: false,
            trader: None,
            traders: Default::default(),
            group_cache_dirty: true,
            cached_keys: Vec::new(),
            cached_entries: Vec::new(),
            cached_sold: 0.0,
            queued_live_rev: u64::MAX,
        }
    }
}

/// What the Groups tab needs besides its own state.
pub struct Input<'a> {
    pub history: Option<&'a History>,
    pub loading: bool,
    pub shops: Option<&'a [Shop]>,
    pub world: Option<&'a World>,
    pub world_loading: bool,
    pub catalog: Option<&'a Catalog>,
}

/// What a live order lookup shows in a table cell.
enum Quote {
    Loading,
    Failed(String),
    Done(Option<u64>),
}

fn quote(live: Option<&Live>, pick: impl Fn(&LiveOrders) -> Option<u64>) -> Quote {
    match live {
        None | Some(Live::Loading) => Quote::Loading,
        Some(Live::Failed(e)) => Quote::Failed(e.clone()),
        Some(Live::Done(o)) => Quote::Done(pick(o)),
    }
}

fn lowest_seller(o: &LiveOrders) -> Option<u64> {
    o.sell.iter().map(|o| o.platinum).min()
}

fn top_buyer(o: &LiveOrders) -> Option<u64> {
    o.buy.iter().map(|o| o.platinum).max()
}

fn percent(r: f32) -> String {
    let sign = if r < 0.0 { "−" } else { "+" };
    format!("{sign}{:.0}%", (r * 100.0).abs())
}

fn tone(v: f32) -> Color32 {
    if v < 0.0 { BAD } else { GOOD }
}

impl State {
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    pub fn item_count(&self) -> usize {
        self.groups.iter().map(|g| g.items.len()).sum()
    }

    fn save(&self) {
        let saved = SavedRef {
            groups: &self.groups,
        };
        let Ok(bytes) = serde_json::to_vec_pretty(&saved) else {
            return;
        };
        // Write a sibling file and rename it over, so a crash mid-write
        // leaves the old list intact.
        let path = path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    fn find_results(&mut self, h: &History) {
        self.dirty = false;
        self.results.clear();
        let query = SearchQuery::new(&self.search);
        if query.is_empty() {
            return;
        }
        self.results = h
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| query.matches(&e.cached_title))
            .map(|(i, _)| i)
            .collect();
        self.results.sort_by(|&a, &b| {
            let (a, b) = (&h.entries[a], &h.entries[b]);
            b.daily_sales()
                .total_cmp(&a.daily_sales())
                .then_with(|| widgets::cmp_ignore_case(&a.cached_title, &b.cached_title))
        });
    }

    /// True when the open group is Baro Ki'Teer's, which needs the world
    /// state.
    pub fn wants_world(&self) -> bool {
        self.trader == Some(Pick::Baro)
    }

    fn rebuild_group_cache(&mut self, h: Option<&History>) {
        self.group_cache_dirty = false;
        self.cached_keys.clear();
        self.cached_entries.clear();
        self.cached_sold = 0.0;
        let Some(group) = self.selected.and_then(|g| self.groups.get(g)) else {
            return;
        };
        self.cached_keys.reserve(group.items.len());
        self.cached_entries.reserve(group.items.len());
        for f in &group.items {
            let key = f.key();
            let entry = key
                .as_ref()
                .and_then(|k| h?.find(k));
            if let (Some(i), Some(h)) = (entry, h)
                && let Some(p) = h.entries[i].price()
            {
                self.cached_sold += p;
            }
            self.cached_keys.push(key);
            self.cached_entries.push(entry);
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, shared: &mut Shared, input: Input) {
        let h = input.history.filter(|h| !h.dates.is_empty());
        let loading = input.loading;
        if self.dirty {
            self.traders.invalidate();
            self.group_cache_dirty = true;
            match h {
                Some(h) => self.find_results(h),
                None => self.dirty = false,
            }
        }
        if self.world_dirty {
            self.world_dirty = false;
            self.traders.invalidate_world();
        }
        let trader_input = traders_view::Input {
            shops: input.shops,
            world: input.world,
            world_loading: input.world_loading,
            catalog: input.catalog,
            history: h,
        };
        self.traders.prepare(&trader_input);

        egui::Panel::left("group-list")
            .resizable(true)
            .default_size(260.0)
            .size_range(220.0..=420.0)
            .frame(widgets::side_frame())
            .show(ui, |ui| self.group_list(ui, input.shops));

        if let Some(pick) = self.trader {
            self.traders.show(ui, pick, &trader_input, shared);
            return;
        }

        let need_queue = self.group_cache_dirty || self.queued_live_rev != shared.live_rev;
        if self.group_cache_dirty {
            self.rebuild_group_cache(h);
        }
        if need_queue {
            self.queued_live_rev = shared.live_rev;
            for k in self.cached_keys.iter().flatten() {
                shared.queue_orders(k);
            }
        }

        let detail = self.item.zip(self.selected).and_then(|(i, g)| {
            let followed = self.groups.get(g)?.items.get(i)?;
            let key = self.cached_keys.get(i).and_then(Option::as_ref);
            let entry = self.cached_entries.get(i).copied().flatten();
            Some((followed, key, entry))
        });
        if let Some((followed, key, entry_idx)) = detail {
            let mut close = false;
            let full = widgets::inspector(ui, "group-detail", 560.0, |ui| {
                close = widgets::inspector_header(ui, "Item details");
                details(ui, h, followed, key, entry_idx, shared);
            });
            if close {
                self.item = None;
            }
            if full {
                return;
            }
        }

        widgets::workspace(ui, 960.0, |ui| match self.selected.filter(|&g| g < self.groups.len()) {
            Some(g) => self.group(ui, g, h, loading, shared),
            None => {
                ui.add_space(60.0);
                ui.vertical_centered(|ui| {
                    widgets::heading(ui, "No groups yet");
                    ui.label(
                        RichText::new("Name a group on the left and add the items you want to follow, or open a trader.")
                            .color(MUTED),
                    );
                });
            }
        });
    }

    fn group_list(&mut self, ui: &mut egui::Ui, shops: Option<&[Shop]>) {
        widgets::heading(ui, "Groups");
        let mut add = false;
        // The button goes in first from the right and the field takes exactly
        // the width left, so the row never asks the panel to grow.
        let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y.max(30.0));
        ui.allocate_ui_with_layout(
            row,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                add |= ui
                    .add_enabled(!self.new_group.trim().is_empty(), egui::Button::new("Add"))
                    .clicked();
                let resp = ui.add_sized(
                    [ui.available_width(), row.y],
                    egui::TextEdit::singleline(&mut self.new_group)
                        .hint_text("New group name")
                        .background_color(RAISED),
                );
                add |= resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            },
        );
        let name = self.new_group.trim();
        if add && !name.is_empty() {
            self.groups.push(Group {
                name: name.to_owned(),
                items: Vec::new(),
            });
            self.new_group.clear();
            self.select(Some(self.groups.len() - 1));
            self.save();
        }
        ui.add_space(10.0);

        let mut clicked = None;
        let mut picked = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, g) in self.groups.iter().enumerate() {
                    let active = self.trader.is_none() && self.selected == Some(i);
                    if list_row(ui, &g.name, Some(g.items.len()), active) {
                        clicked = Some(i);
                    }
                }
                ui.add_space(16.0);
                widgets::heading(ui, "Traders");
                widgets::eyebrow(ui, "Baro Ki'Teer");
                if list_row(ui, "Baro Ki'Teer", None, self.trader == Some(Pick::Baro)) {
                    picked = Some(Pick::Baro);
                }
                let shops = shops.unwrap_or_default();
                for (place, here) in &self.traders.shops_by_place {
                    ui.add_space(10.0);
                    widgets::eyebrow(ui, place);
                    for &i in here {
                        let Some(shop) = shops.get(i) else { continue };
                        let count = self.traders.counts.get(i).copied().flatten();
                        let pick = Pick::Shop(i);
                        if list_row(ui, &shop.name, count, self.trader == Some(pick)) {
                            picked = Some(pick);
                        }
                    }
                }
                if shops.is_empty() {
                    ui.label(
                        RichText::new("Loading the shop lists")
                            .size(12.0)
                            .color(MUTED),
                    );
                }
            });
        if let Some(i) = clicked
            && (self.trader.is_some() || self.selected != Some(i))
        {
            self.select(Some(i));
        }
        if let Some(pick) = picked {
            self.select(self.selected);
            self.trader = Some(pick);
        }
    }

    fn select(&mut self, group: Option<usize>) {
        self.trader = None;
        self.selected = group;
        self.item = None;
        self.rename = None;
        self.confirm_delete = false;
        self.group_cache_dirty = true;
    }

    fn group(
        &mut self,
        ui: &mut egui::Ui,
        g: usize,
        h: Option<&History>,
        loading: bool,
        shared: &mut Shared,
    ) {
        self.header(ui, g);
        if self.selected != Some(g) {
            // The group was deleted.
            return;
        }
        let item_count = self.groups[g].items.len();
        let sold = self.cached_sold;
        let mut lowest: u64 = 0;
        let mut live_loading = 0usize;
        for k in self.cached_keys.iter().flatten() {
            match shared.live.get(k) {
                Some(Live::Done(o)) => {
                    if let Some(p) = lowest_seller(o) {
                        lowest += p;
                    }
                }
                None | Some(Live::Loading) => live_loading += 1,
                Some(Live::Failed(_)) => {}
            }
        }
        widgets::metrics(
            ui,
            &[
                ("Items", fmt_num(item_count as u64), TEXT),
                ("Sold for, all items", fmt_plat(sold as f64), ACCENT),
                ("Lowest sellers, all items", fmt_plat(lowest as f64), TINT),
            ],
        );
        ui.add_space(10.0);

        if h.is_some() {
            if widgets::search_box(ui, &mut self.search, "Add an item to this group", 420.0) {
                self.dirty = true;
            }
            if let Some(h) = h
                && self.dirty
            {
                self.find_results(h);
            }
            if let Some(h) = h
                && !self.search.trim().is_empty()
            {
                self.results_list(ui, g, h, shared);
            }
        } else {
            ui.horizontal(|ui| {
                if loading {
                    ui.spinner();
                    ui.label(
                        RichText::new("Loading market prices before items can be added")
                            .color(MUTED),
                    );
                } else {
                    ui.label(
                        RichText::new("No market prices. Use ••• then Update prices.").color(MUTED),
                    );
                }
            });
        }
        if live_loading > 0 {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(
                    RichText::new(format!("Checking live orders for {live_loading} items"))
                        .size(12.0)
                        .color(MUTED),
                );
            });
        }
        ui.add_space(10.0);
        self.items_table(ui, g, h, shared);
    }

    fn header(&mut self, ui: &mut egui::Ui, g: usize) {
        let mut delete = false;
        ui.horizontal(|ui| {
            if let Some(name) = &mut self.rename {
                let resp = ui.add(
                    egui::TextEdit::singleline(name)
                        .font(widgets::display_font(20.0))
                        .desired_width(300.0)
                        .background_color(RAISED),
                );
                if std::mem::take(&mut self.focus_rename) {
                    resp.request_focus();
                }
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
                if (enter || ui.button("Save").clicked()) && !name.trim().is_empty() {
                    self.groups[g].name = name.trim().to_owned();
                    self.rename = None;
                    self.save();
                } else if escape || ui.button("Cancel").clicked() {
                    self.rename = None;
                }
                return;
            }
            ui.label(RichText::new(&self.groups[g].name).font(widgets::display_font(26.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.confirm_delete {
                    if ui.button("Cancel").clicked() {
                        self.confirm_delete = false;
                    }
                    delete = ui
                        .add(egui::Button::new(
                            RichText::new("Delete for good").color(BAD),
                        ))
                        .clicked();
                    ui.label(RichText::new("Delete this group and its item list?").color(MUTED));
                } else {
                    if ui.button("Delete group").clicked() {
                        self.confirm_delete = true;
                    }
                    if ui.button("Rename").clicked() {
                        self.rename = Some(self.groups[g].name.clone());
                        self.focus_rename = true;
                    }
                }
            });
        });
        if delete {
            self.groups.remove(g);
            let next = if self.groups.is_empty() {
                None
            } else {
                Some(g.min(self.groups.len() - 1))
            };
            self.select(next);
            self.save();
        }
        ui.add_space(6.0);
    }

    fn results_list(&mut self, ui: &mut egui::Ui, g: usize, h: &History, shared: &mut Shared) {
        let mut added = None;
        egui::Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(6)
            .inner_margin(egui::Margin::symmetric(6, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(560.0));
                if self.results.is_empty() {
                    ui.label(RichText::new("No tradable item matches").color(MUTED));
                    return;
                }
                let items = &self.groups[g].items;
                for &i in self.results.iter().take(RESULTS) {
                    let e = &h.entries[i];
                    let have = items.iter().any(|f| {
                        f.slug == e.key.slug
                            && f.rank == e.key.rank
                            && f.subtype.as_deref() == e.key.subtype
                    });
                    let (r, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 28.0),
                        egui::Sense::click(),
                    );
                    let p = ui.painter();
                    if resp.hovered() && !have {
                        p.rect_filled(r, 4.0, RAISED);
                    }
                    p.text(
                        egui::pos2(r.left() + 8.0, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        &e.cached_title,
                        egui::FontId::proportional(14.5),
                        if have { MUTED } else { TEXT },
                    );
                    let right = if have {
                        "In group".to_owned()
                    } else {
                        e.price()
                            .map(|v| fmt_plat(v as f64))
                            .unwrap_or_else(|| "–".into())
                    };
                    p.text(
                        egui::pos2(r.right() - 8.0, r.center().y),
                        egui::Align2::RIGHT_CENTER,
                        right,
                        egui::FontId::monospace(12.5),
                        MUTED,
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            !have,
                            format!("Add {}", e.cached_title),
                        )
                    });
                    if !have
                        && resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                    {
                        added = Some(i);
                    }
                }
                if self.results.len() > RESULTS {
                    ui.label(
                        RichText::new(format!(
                            "{} more. Type more of the name.",
                            fmt_num((self.results.len() - RESULTS) as u64)
                        ))
                        .size(12.0)
                        .color(MUTED),
                    );
                }
            });
        if let Some(i) = added {
            let e = &h.entries[i];
            self.groups[g].items.push(Followed::from_entry(e));
            shared.queue_orders(&e.key);
            self.group_cache_dirty = true;
            self.search.clear();
            self.results.clear();
            self.save();
        }
    }

    fn items_table(
        &mut self,
        ui: &mut egui::Ui,
        g: usize,
        h: Option<&History>,
        shared: &Shared,
    ) {
        let items = &self.groups[g].items;
        let entries = &self.cached_entries;
        let keys = &self.cached_keys;
        if items.is_empty() {
            ui.add_space(18.0);
            ui.label(
                RichText::new("This group has no items. Search above to add some.").color(MUTED),
            );
            return;
        }
        let wide = ui.available_width() >= 720.0;
        ui.style_mut().interaction.selectable_labels = false;
        let mut clicked = None;
        let mut removed = None;
        let table = TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(140.0).clip(true))
            .column(Column::exact(80.0));
        let table = if wide {
            table.columns(Column::exact(72.0), 2)
        } else {
            table
        };
        table
            .columns(Column::exact(if wide { 100.0 } else { 80.0 }), 2)
            .column(Column::exact(30.0))
            .header(ROW_H, |mut row| {
                let head = |ui: &mut egui::Ui, text: &str| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        widgets::eyebrow(ui, text);
                    });
                };
                row.col(|ui| widgets::eyebrow(ui, "Item"));
                row.col(|ui| head(ui, "Sold for"))
                    .1
                    .on_hover_text("Median price of completed sales on the last day with sales in the past two weeks.");
                if wide {
                    row.col(|ui| head(ui, "Week"))
                        .1
                        .on_hover_text("Average sale price of the last 3 days against a week before.");
                    row.col(|ui| head(ui, "Sales/day"))
                        .1
                        .on_hover_text("Mean completed sales per day over the last week.");
                }
                row.col(|ui| head(ui, "Lowest seller"))
                    .1
                    .on_hover_text("Cheapest sell order from a player who is online now.");
                row.col(|ui| head(ui, "Top buyer"))
                    .1
                    .on_hover_text("Highest buy order from a player who is online now.");
                row.col(|_| {});
            })
            .body(|body| {
                body.rows(38.0, items.len(), |mut row| {
                    let i = row.index();
                    let f = &items[i];
                    let e = entries.get(i).copied().flatten().and_then(|ei| Some(&h?.entries[ei]));
                    let key = keys.get(i).and_then(Option::as_ref);
                    let live = key.and_then(|k| shared.live.get(k));
                    row.set_selected(self.item == Some(i));
                    let num = |ui: &mut egui::Ui, text: RichText| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(text.monospace());
                        });
                    };
                    let title = e.map_or(f.name.as_str(), |e| e.cached_title.as_str());
                    row.col(|ui| {
                        ui.add(egui::Label::new(title).truncate()).on_hover_text(title);
                    });
                    let dash = || RichText::new("–").color(MUTED);
                    row.col(|ui| {
                        num(ui, e.and_then(Entry::price).map_or_else(dash, |v| RichText::new(fmt_plat(v as f64)).color(ACCENT)))
                    });
                    if wide {
                        row.col(|ui| {
                            num(ui, e.and_then(Entry::change).map_or_else(dash, |c| {
                                RichText::new(percent(c.ratio())).color(tone(c.ratio()))
                            }))
                        });
                        row.col(|ui| {
                            num(ui, e.map_or_else(dash, |e| RichText::new(format!("{:.1}", e.daily_sales()))))
                        });
                    }
                    for pick in [lowest_seller, top_buyer] {
                        row.col(|ui| {
                            if key.is_none() {
                                num(ui, dash());
                                return;
                            }
                            match quote(live, pick) {
                                Quote::Loading => num(ui, RichText::new("…").color(MUTED)),
                                Quote::Failed(err) => {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(RichText::new("failed").color(BAD)).on_hover_text(err);
                                    });
                                }
                                Quote::Done(p) => {
                                    num(ui, p.map_or_else(dash, |p| RichText::new(fmt_plat(p as f64)).color(TINT)))
                                }
                            }
                        });
                    }
                    row.col(|ui| {
                        if ui.small_button("✕").on_hover_text("Remove from the group").clicked() {
                            removed = Some(i);
                        }
                    });
                    if row.response().clicked() {
                        clicked = Some(i);
                    }
                });
            });
        if let Some(i) = removed {
            self.groups[g].items.remove(i);
            self.group_cache_dirty = true;
            self.item = match self.item {
                Some(s) if s == i => None,
                Some(s) if s > i => Some(s - 1),
                s => s,
            };
            self.save();
        } else if let Some(i) = clicked {
            self.item = if self.item == Some(i) { None } else { Some(i) };
        }
    }
}

/// One clickable entry of the left panel, with an optional count on the
/// right. True when clicked.
fn list_row(ui: &mut egui::Ui, name: &str, count: Option<usize>, active: bool) -> bool {
    let (r, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    if !ui.is_rect_visible(r) {
        return false;
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, active, name));
    let p = ui.painter();
    if active {
        p.rect_filled(r, 5.0, TINT.linear_multiply(0.16));
    } else if resp.hovered() {
        p.rect_filled(r, 5.0, RAISED);
    }
    let count =
        count.map(|n| p.layout_no_wrap(fmt_num(n as u64), egui::FontId::monospace(12.0), MUTED));
    let count_w = count.as_ref().map_or(0.0, |c| c.size().x);
    let mut job = egui::text::LayoutJob::single_section(
        name.to_owned(),
        egui::TextFormat::simple(
            egui::FontId::proportional(15.0),
            if active { TEXT } else { MUTED },
        ),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((r.width() - count_w - 30.0).max(20.0));
    let galley = p.layout_job(job);
    p.galley(
        egui::pos2(r.left() + 10.0, r.center().y - galley.size().y / 2.0),
        galley,
        TEXT,
    );
    if let Some(c) = count {
        p.galley(
            egui::pos2(
                r.right() - 10.0 - c.size().x,
                r.center().y - c.size().y / 2.0,
            ),
            c,
            MUTED,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Sale price and live order prices of one item variant, as metric cards.
pub(super) fn live_metrics(ui: &mut egui::Ui, e: &Entry, live: Option<&Live>) {
    let quote_text = |pick: fn(&LiveOrders) -> Option<u64>| match quote(live, pick) {
        Quote::Loading => "…".to_owned(),
        Quote::Failed(_) => "failed".to_owned(),
        Quote::Done(p) => p.map_or_else(|| "–".into(), |p| fmt_plat(p as f64)),
    };
    widgets::metrics(
        ui,
        &[
            (
                "Sold for",
                e.price().map_or_else(|| "–".into(), |v| fmt_plat(v as f64)),
                ACCENT,
            ),
            ("Lowest seller", quote_text(lowest_seller), TINT),
            ("Top buyer", quote_text(top_buyer), TEXT),
        ],
    );
}

/// `Saved` borrowing the groups, so saving needs no copy.
#[derive(Serialize)]
struct SavedRef<'a> {
    groups: &'a [Group],
}

fn details(
    ui: &mut egui::Ui,
    h: Option<&History>,
    f: &Followed,
    key: Option<&MarketKey>,
    entry_idx: Option<usize>,
    shared: &Shared,
) {
    let entry = entry_idx.and_then(|i| Some(&h?.entries[i]));
    if let Some(e) = entry {
        widgets::eyebrow(ui, e.category.label());
    }
    widgets::heading(ui, entry.map_or(&f.name, |e| &e.cached_title));
    let live = key.and_then(|k| shared.live.get(k));
    let quote_text = |pick: fn(&LiveOrders) -> Option<u64>| {
        if key.is_none() {
            return "–".to_owned();
        }
        match quote(live, pick) {
            Quote::Loading => "…".to_owned(),
            Quote::Failed(_) => "failed".to_owned(),
            Quote::Done(p) => p.map_or_else(|| "–".into(), |p| fmt_plat(p as f64)),
        }
    };
    widgets::metrics(
        ui,
        &[
            (
                "Sold for",
                entry
                    .and_then(Entry::price)
                    .map_or_else(|| "–".into(), |v| fmt_plat(v as f64)),
                ACCENT,
            ),
            ("Lowest seller", quote_text(lowest_seller), TINT),
            ("Top buyer", quote_text(top_buyer), TEXT),
        ],
    );
    if let Some(e) = entry {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(c) = e.change() {
                widgets::chip(
                    ui,
                    &format!("{} this week", percent(c.ratio())),
                    tone(c.ratio()),
                );
            }
            widgets::chip(
                ui,
                &format!("{} sold yesterday", fmt_num(e.last_volume() as u64)),
                MUTED,
            );
        });
        if let Some(h) = h {
            ui.add_space(12.0);
            widgets::eyebrow(ui, &format!("Last {} days", h.dates.len()));
            ui.add_space(2.0);
            history_chart(ui, h, e);
        }
    }

    ui.add_space(14.0);
    widgets::heading(ui, "Live market orders");
    if key.is_none() {
        ui.label(RichText::new("Unknown market variant.").color(MUTED));
    } else {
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
    ui.add_space(8.0);
    ui.hyperlink_to("warframe.market", market::item_url(&f.slug));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_items_find_their_market_variant() {
        let json = r#"{"groups":[{"name":"Relics","items":[
            {"slug":"axi_a1_relic","name":"Axi A1 Relic (radiant)","subtype":"radiant"},
            {"slug":"primed_flow","name":"Primed Flow (max rank)","rank":10},
            {"slug":"odd","name":"Odd","subtype":"nonsense"}
        ]}]}"#;
        let saved: Saved = serde_json::from_str(json).unwrap();
        let keys: Vec<_> = saved.groups[0].items.iter().map(Followed::key).collect();
        assert_eq!(keys[0].as_ref().unwrap().subtype, Some("radiant"));
        assert_eq!(keys[1].as_ref().unwrap().rank, Some(10));
        assert!(keys[2].is_none());

        let back = serde_json::to_string(&SavedRef {
            groups: &saved.groups,
        })
        .unwrap();
        let again: Saved = serde_json::from_str(&back).unwrap();
        assert_eq!(again.groups[0].items[1].name, "Primed Flow (max rank)");
    }

    #[test]
    fn group_list_keeps_its_width() {
        let mut state = State {
            dirty: false,
            world_dirty: false,
            groups: vec![Group {
                name: "A group with a rather long name that should be cut short".into(),
                items: Vec::new(),
            }],
            selected: Some(0),
            item: None,
            new_group: String::new(),
            search: String::new(),
            results: Vec::new(),
            rename: None,
            focus_rename: false,
            confirm_delete: false,
            trader: None,
            traders: Default::default(),
            group_cache_dirty: true,
            cached_keys: Vec::new(),
            cached_entries: Vec::new(),
            cached_sold: 0.0,
            queued_live_rev: u64::MAX,
        };
        let ctx = egui::Context::default();
        widgets::style(&ctx);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut widths = Vec::new();
        for _ in 0..200 {
            let mut out = ctx.run_ui(input(), |ui| {
                let r = egui::Panel::left("group-list")
                    .resizable(true)
                    .default_size(260.0)
                    .size_range(220.0..=420.0)
                    .frame(widgets::side_frame())
                    .show(ui, |ui| state.group_list(ui, None));
                widths.push(r.response.rect.width());
            });
            out.textures_delta.clear();
        }
        let (first, last) = (widths[0], widths[widths.len() - 1]);
        assert!((last - first).abs() < 0.5, "grew from {first} to {last}");
    }
}
