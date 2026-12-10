//! An overview of the market: trades that pay, prices on the move, and the
//! history of one item.

use std::collections::HashMap;

use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};

use super::sets_tab::order_list;
use super::widgets::{self, ACCENT, BAD, GOOD, LINE, MUTED, PANEL, RAISED, TEXT, fmt_num, fmt_plat};
use super::{Live, Shared};
use crate::catalog::Catalog;
use crate::market;
use crate::model::Model;
use crate::trends::{self, Category, Change, Entry, History};

pub const TINT: Color32 = Color32::from_rgb(236, 148, 214);

/// Rows a card shows before "Show all".
const SHORT: usize = 8;
/// Rows a card shows at most.
const LONG: usize = 60;
const LINE_H: f32 = 28.0;
const COL_W: f32 = 56.0;
/// Narrowest card that still fits two side by side.
const CARD_MIN_W: f32 = 430.0;
const SPARK_W: f32 = 58.0;

#[derive(Clone, Copy, PartialEq)]
enum Card {
    Flips,
    Sets,
    Rising,
    Falling,
    Mine,
    Spikes,
}

impl Card {
    const ALL: [Self; 6] = [
        Self::Flips,
        Self::Sets,
        Self::Rising,
        Self::Falling,
        Self::Mine,
        Self::Spikes,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Flips => "Buy low, sell high",
            Self::Sets => "Sets against parts",
            Self::Rising => "Rising",
            Self::Falling => "Falling",
            Self::Mine => "Your items on the move",
            Self::Spikes => "Sales surges",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Self::Flips => "Yesterday a buyer bid more than the lowest listing. Check the live orders first.",
            Self::Sets => "Sets that sell for more or less than their parts.",
            Self::Rising => "Average sale price of the last 3 days against a week before.",
            Self::Falling => "Average sale price of the last 3 days against a week before.",
            Self::Mine => "Your tradable items by the weekly change in stack value.",
            Self::Spikes => "Items that sold at least twice their daily average yesterday.",
        }
    }

    fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Flips => &["Buy", "Sell", "Margin", "Days"],
            Self::Sets => &["Set", "Parts", "Buy", "Gain"],
            Self::Rising | Self::Falling => &["Before", "Now", "Change"],
            Self::Mine => &["Owned", "Change", "Stack"],
            Self::Spikes => &["Usual", "Sold", "Price"],
        }
    }

    fn sparkline(self) -> bool {
        !matches!(self, Self::Flips | Self::Sets)
    }

    fn empty(self) -> &'static str {
        match self {
            Self::Flips => "No bids above the lowest listing",
            Self::Sets => "No priced sets match",
            Self::Rising => "Nothing rose",
            Self::Falling => "Nothing fell",
            Self::Mine => "None of your items changed price",
            Self::Spikes => "No unusual sales yesterday",
        }
    }
}

/// One prepared row of a card.
struct Line {
    entry: usize,
    cells: Vec<(String, Color32)>,
    hint: String,
}

pub struct State {
    pub dirty: bool,
    search: String,
    category: Option<Category>,
    /// Minimum mean sales per day over the last week.
    min_sales: u32,
    lines: [Vec<Line>; 6],
    expanded: Option<Card>,
    /// Owned copies per history entry.
    owned: HashMap<usize, u64>,
    /// Set entry to its parts, as (entry, copies needed).
    set_parts: HashMap<usize, Vec<(usize, u64)>>,
    /// Index into `History::entries`.
    selected: Option<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            category: None,
            min_sales: 3,
            lines: Default::default(),
            expanded: None,
            owned: HashMap::new(),
            set_parts: HashMap::new(),
            selected: None,
        }
    }
}

fn signed_plat(v: f32) -> String {
    let sign = if v < 0.0 { "−" } else { "+" };
    format!("{sign}{}", fmt_plat(v.abs() as f64))
}

fn percent(r: f32) -> String {
    let sign = if r < 0.0 { "−" } else { "+" };
    format!("{sign}{:.0}%", (r * 100.0).abs())
}

fn tone(v: f32) -> Color32 {
    if v < 0.0 { BAD } else { GOOD }
}

fn plat(v: f32) -> String {
    fmt_plat(v as f64)
}

/// "Nov 26" from "2026-11-26".
fn short_date(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = date
        .get(5..7)
        .and_then(|m| m.parse::<usize>().ok())
        .and_then(|m| MONTHS.get(m.wrapping_sub(1)));
    let day = date.get(8..10).and_then(|d| d.parse::<u32>().ok());
    match (month, day) {
        (Some(m), Some(d)) => format!("{m} {d}"),
        _ => date.to_owned(),
    }
}

fn change_lines(moves: &[(usize, Change)]) -> Vec<Line> {
    moves
        .iter()
        .map(|&(i, c)| Line {
            entry: i,
            cells: vec![
                (plat(c.before), MUTED),
                (plat(c.now), TEXT),
                (percent(c.ratio()), tone(c.ratio())),
            ],
            hint: format!(
                "{} a week ago, {} now, from {} sales",
                plat(c.before),
                plat(c.now),
                c.sales
            ),
        })
        .collect()
}

impl State {
    fn rebuild(&mut self, h: &History, cat: Option<&Catalog>, model: Option<&Model>) {
        self.dirty = false;
        let shown = |e: &Entry| {
            self.category.is_none_or(|c| e.category == c) && widgets::matches(&e.title(), &self.search)
        };
        let keep = |e: &Entry| shown(e) && e.daily_sales() >= self.min_sales as f32;

        let flips = trends::flips(h, keep)
            .into_iter()
            .map(|f| Line {
                entry: f.entry,
                cells: vec![
                    (plat(f.buy), TEXT),
                    (plat(f.sell), TEXT),
                    (signed_plat(f.margin()), GOOD),
                    (format!("{}/{}", f.days, trends::SPAN), MUTED),
                ],
                hint: format!(
                    "Lowest listing {}, highest bid {}. A bid topped the lowest listing on {} of the last {} days.",
                    plat(f.buy),
                    plat(f.sell),
                    f.days,
                    trends::SPAN
                ),
            })
            .collect();

        let deals = cat.map(|c| trends::set_deals(h, c, keep)).unwrap_or_default();
        self.set_parts = deals.iter().map(|d| (d.entry, d.parts.clone())).collect();
        let sets = deals
            .iter()
            .map(|d| {
                let build = d.gain() > 0.0;
                Line {
                    entry: d.entry,
                    cells: vec![
                        (plat(d.set_price), TEXT),
                        (plat(d.parts_price), TEXT),
                        (if build { "Parts" } else { "Set" }.into(), MUTED),
                        (signed_plat(d.gain().abs()), GOOD),
                    ],
                    hint: if build {
                        format!(
                            "Buy the parts for {} and sell the set for {}",
                            plat(d.parts_price),
                            plat(d.set_price)
                        )
                    } else {
                        format!(
                            "Buy the set for {} and sell the parts for {}",
                            plat(d.set_price),
                            plat(d.parts_price)
                        )
                    },
                }
            })
            .collect();

        let moves = trends::movers(h, keep);
        let rising: Vec<_> = moves.iter().copied().filter(|m| m.1.ratio() > 0.0).collect();
        let mut falling: Vec<_> = moves.iter().copied().filter(|m| m.1.ratio() < 0.0).collect();
        falling.reverse();

        self.owned.clear();
        for item in model.into_iter().flat_map(|m| &m.items) {
            if let Some(i) = item
                .market
                .as_ref()
                .filter(|_| item.row.tradable)
                .and_then(|k| h.find(k))
            {
                *self.owned.entry(i).or_default() += item.row.count;
            }
        }
        let mut mine: Vec<(usize, u64, Change)> = self
            .owned
            .iter()
            .filter(|&(&i, _)| shown(&h.entries[i]))
            .filter_map(|(&i, &n)| Some((i, n, h.entries[i].change()?)))
            .filter(|(_, _, c)| c.sales >= 3 && c.now != c.before)
            .collect();
        let stack = |&(_, n, c): &(usize, u64, Change)| (c.now - c.before) * n as f32;
        mine.sort_by(|a, b| stack(b).abs().total_cmp(&stack(a).abs()));
        let mine = mine
            .iter()
            .map(|m @ &(i, n, c)| Line {
                entry: i,
                cells: vec![
                    (fmt_num(n), MUTED),
                    (percent(c.ratio()), tone(c.ratio())),
                    (signed_plat(stack(m)), tone(stack(m))),
                ],
                hint: format!(
                    "{} copies, {} each a week ago, {} now",
                    n,
                    plat(c.before),
                    plat(c.now)
                ),
            })
            .collect();

        let spikes = trends::spikes(h, keep)
            .into_iter()
            .map(|s| {
                let e = &h.entries[s.entry];
                let new = s.usual < 0.5;
                Line {
                    entry: s.entry,
                    cells: vec![
                        (if new { "New".into() } else { format!("{:.0}", s.usual) }, MUTED),
                        (fmt_num(s.sales as u64), TEXT),
                        (e.price().map(plat).unwrap_or_else(|| "–".into()), TEXT),
                    ],
                    hint: if new {
                        format!("{} sold yesterday, almost none before", s.sales)
                    } else {
                        format!("{} sold yesterday, {:.1} a day before that", s.sales, s.usual)
                    },
                }
            })
            .collect();

        self.lines = [
            flips,
            sets,
            change_lines(&rising),
            change_lines(&falling),
            mine,
            spikes,
        ];
        if self.selected.is_none_or(|s| s >= h.entries.len()) {
            self.selected = self.lines.iter().find_map(|l| l.first()).map(|l| l.entry);
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        shared: &mut Shared,
        history: Option<&History>,
        loading: bool,
        cat: Option<&Catalog>,
    ) {
        let Some(h) = history.filter(|h| !h.dates.is_empty()) else {
            egui::CentralPanel::default()
                .frame(widgets::central_frame())
                .show(ui, |ui| {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        if loading {
                            ui.spinner();
                            ui.label(
                                RichText::new("Downloading two weeks of market statistics").color(MUTED),
                            );
                        } else {
                            ui.label(
                                RichText::new("No market history. Use ••• then Update prices.").color(MUTED),
                            );
                        }
                    });
                });
            return;
        };
        if self.dirty {
            self.rebuild(h, cat, shared.model.as_ref());
        }

        egui::Panel::right("market-detail")
            .resizable(true)
            .default_size(400.0)
            .size_range(360.0..=(ui.available_width() - 480.0).max(360.0))
            .frame(widgets::side_frame())
            .show(ui, |ui| match self.selected {
                Some(i) => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.details(ui, h, i, shared));
                }
                None => {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Pick an item to see its history").color(MUTED));
                    });
                }
            });

        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| {
                self.filters(ui, h, cat, shared.model.as_ref());
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let per_row = if ui.available_width() >= 2.0 * CARD_MIN_W + 12.0 { 2 } else { 1 };
                        for row in Card::ALL.chunks(per_row) {
                            ui.columns(per_row, |cols| {
                                for (col, &card) in cols.iter_mut().zip(row) {
                                    self.card(col, h, card);
                                }
                            });
                            ui.add_space(12.0);
                        }
                    });
            });
    }

    fn filters(&mut self, ui: &mut egui::Ui, h: &History, cat: Option<&Catalog>, model: Option<&Model>) {
        let before = (self.category, self.min_sales);
        ui.horizontal(|ui| {
            if widgets::search_box(ui, &mut self.search, "Search items", 300.0) {
                self.dirty = true;
            }
            egui::ComboBox::from_id_salt("market-category")
                .selected_text(self.category.map_or("All items", Category::label))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.category, None, "All items");
                    for c in Category::ALL {
                        ui.selectable_value(&mut self.category, Some(c), c.label());
                    }
                });
            egui::ComboBox::from_id_salt("market-sales")
                .selected_text(format!("{}+ sales a day", self.min_sales))
                .show_ui(ui, |ui| {
                    for n in [1, 3, 10, 30] {
                        ui.selectable_value(&mut self.min_sales, n, format!("{n}+ sales a day"));
                    }
                })
                .response
                .on_hover_text("Leave out items that sold less than this per day over the last week");
        });
        if before != (self.category, self.min_sales) {
            self.dirty = true;
        }
        if self.dirty {
            self.rebuild(h, cat, model);
        }
        let (first, last) = (&h.dates[0], &h.dates[h.dates.len() - 1]);
        ui.label(
            RichText::new(format!(
                "warframe.market statistics from {} to {}. Prices are the median of completed sales.",
                short_date(first),
                short_date(last)
            ))
            .size(13.0)
            .color(MUTED),
        );
    }

    fn card(&mut self, ui: &mut egui::Ui, h: &History, card: Card) {
        let idx = Card::ALL.iter().position(|&c| c == card).unwrap_or(0);
        let expanded = self.expanded == Some(card);
        let mut clicked = None;
        let mut toggle = false;
        egui::Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(7)
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(card.title()).font(widgets::display_font(20.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(fmt_num(self.lines[idx].len() as u64))
                                .monospace()
                                .size(12.0)
                                .color(MUTED),
                        );
                    });
                });
                ui.label(RichText::new(card.blurb()).size(13.0).color(MUTED));
                ui.add_space(6.0);
                column_header(ui, card);

                let lines = &self.lines[idx];
                let limit = if expanded { LONG } else { SHORT };
                let top = ui.cursor().top();
                if lines.is_empty() {
                    ui.add_space(10.0);
                    ui.label(RichText::new(card.empty()).color(MUTED));
                }
                for line in lines.iter().take(limit) {
                    let selected = self.selected == Some(line.entry);
                    if line_row(ui, h, card, line, selected).clicked() {
                        clicked = Some(line.entry);
                    }
                }
                // Keep side-by-side cards the same height.
                let used = ui.cursor().top() - top;
                ui.add_space((SHORT as f32 * LINE_H - used).max(0.0));
                if lines.len() > SHORT {
                    ui.add_space(4.0);
                    let label = if expanded {
                        "Show fewer".to_owned()
                    } else {
                        format!("Show top {}", fmt_num(lines.len().min(LONG) as u64))
                    };
                    toggle = ui.small_button(label).clicked();
                } else {
                    ui.add_space(4.0 + ui.spacing().interact_size.y);
                }
            });
        if clicked.is_some() {
            self.selected = clicked;
        }
        if toggle {
            self.expanded = if expanded { None } else { Some(card) };
        }
    }

    fn details(&self, ui: &mut egui::Ui, h: &History, i: usize, shared: &mut Shared) {
        let e = &h.entries[i];
        widgets::eyebrow(ui, e.category.label());
        widgets::heading(ui, &e.title());
        let price = |p: Option<f32>| p.map(plat).unwrap_or_else(|| "–".into());
        widgets::metrics(
            ui,
            &[
                ("Sold for", price(e.price()), ACCENT),
                ("Highest bid", price(e.last_bid()), TEXT),
                ("Lowest listing", price(e.last_ask()), TEXT),
            ],
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(c) = e.change() {
                widgets::chip(ui, &format!("{} this week", percent(c.ratio())), tone(c.ratio()));
            }
            widgets::chip(
                ui,
                &format!("{} sold yesterday", fmt_num(e.last_volume() as u64)),
                MUTED,
            );
            if let Some(&n) = self.owned.get(&i) {
                widgets::chip(ui, &format!("You own {}", fmt_num(n)), ACCENT);
            }
        });

        ui.add_space(12.0);
        widgets::eyebrow(ui, &format!("Last {} days", h.dates.len()));
        ui.add_space(2.0);
        history_chart(ui, h, e);

        if let Some(parts) = self.set_parts.get(&i) {
            set_breakdown(ui, h, e, parts);
        }

        ui.add_space(14.0);
        widgets::heading(ui, "Live market orders");
        match shared.want_orders(&e.key) {
            None | Some(Live::Loading) => {
                ui.spinner();
            }
            Some(Live::Failed(err)) => {
                ui.label(RichText::new(err).color(BAD));
            }
            Some(Live::Done(orders)) => {
                let ask = orders.sell.iter().map(|o| o.platinum).min();
                let bid = orders.buy.iter().map(|o| o.platinum).max();
                let (text, color) = match (ask, bid) {
                    (Some(a), Some(b)) if b > a => (
                        format!(
                            "Buy at {} and sell at {} right now, {} per copy.",
                            fmt_plat(a as f64),
                            fmt_plat(b as f64),
                            signed_plat((b - a) as f32)
                        ),
                        GOOD,
                    ),
                    (Some(a), Some(b)) => (
                        format!(
                            "No margin right now: the highest bid is {}, the lowest listing {}.",
                            fmt_plat(b as f64),
                            fmt_plat(a as f64)
                        ),
                        MUTED,
                    ),
                    _ => ("Not enough players online to compare.".into(), MUTED),
                };
                ui.label(RichText::new(text).color(color));
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    order_list(
                        &mut cols[0],
                        "market-sell",
                        "Sell orders",
                        &orders.sell,
                        "Nobody online is selling this.",
                    );
                    order_list(
                        &mut cols[1],
                        "market-buy",
                        "Buy orders",
                        &orders.buy,
                        "Nobody online is buying this.",
                    );
                });
            }
        }
        ui.add_space(8.0);
        ui.hyperlink_to("warframe.market", market::item_url(&e.key.slug));
    }
}

fn column_header(ui: &mut egui::Ui, card: Card) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let p = ui.painter();
    if rect.width() > 120.0 + card.columns().len() as f32 * COL_W {
        p.text(
            pos2(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            "ITEM",
            FontId::monospace(10.5),
            MUTED,
        );
    }
    for (k, name) in card.columns().iter().rev().enumerate() {
        p.text(
            pos2(rect.right() - 8.0 - k as f32 * COL_W, rect.center().y),
            Align2::RIGHT_CENTER,
            name.to_uppercase(),
            FontId::monospace(10.5),
            MUTED,
        );
    }
}

fn line_row(ui: &mut egui::Ui, h: &History, card: Card, line: &Line, selected: bool) -> egui::Response {
    let e = &h.entries[line.entry];
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LINE_H), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, selected, e.title()));
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 4, ui.visuals().selection.bg_fill);
    } else if resp.hovered() {
        p.rect_filled(rect, 4, RAISED);
    }
    let cols_left = rect.right() - 8.0 - line.cells.len() as f32 * COL_W;
    for (k, (text, color)) in line.cells.iter().rev().enumerate() {
        p.text(
            pos2(rect.right() - 8.0 - k as f32 * COL_W, rect.center().y),
            Align2::RIGHT_CENTER,
            text,
            FontId::monospace(12.5),
            *color,
        );
    }
    let mut name_right = cols_left - 10.0;
    if card.sparkline() && rect.width() > 360.0 {
        let spark = Rect::from_min_size(
            pos2(cols_left - 8.0 - SPARK_W, rect.top() + 6.0),
            vec2(SPARK_W, LINE_H - 12.0),
        );
        let color = e.change().map_or(MUTED, |c| tone(c.ratio()));
        sparkline(p, spark, &e.median, color);
        name_right = spark.left() - 8.0;
    }
    let mut job = egui::text::LayoutJob::single_section(
        e.title(),
        egui::TextFormat::simple(FontId::proportional(14.5), TEXT),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((name_right - rect.left() - 8.0).max(20.0));
    let galley = p.layout_job(job);
    p.galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        TEXT,
    );
    resp.on_hover_ui(|ui| {
        ui.label(RichText::new(e.title()).strong());
        ui.label(RichText::new(&line.hint).color(MUTED));
    })
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The daily medians as a thin line.
fn sparkline(p: &egui::Painter, rect: Rect, values: &[Option<f32>], color: Color32) {
    let known: Vec<(usize, f32)> = values
        .iter()
        .enumerate()
        .filter_map(|(d, v)| v.map(|v| (d, v)))
        .collect();
    if known.is_empty() {
        return;
    }
    let lo = known.iter().map(|k| k.1).fold(f32::INFINITY, f32::min);
    let hi = known.iter().map(|k| k.1).fold(f32::NEG_INFINITY, f32::max);
    let span = (hi - lo).max(1e-3);
    let step = rect.width() / (values.len().max(2) - 1) as f32;
    let points: Vec<egui::Pos2> = known
        .iter()
        .map(|&(d, v)| {
            let y = if hi > lo {
                rect.bottom() - (v - lo) / span * rect.height()
            } else {
                rect.center().y
            };
            pos2(rect.left() + d as f32 * step, y)
        })
        .collect();
    p.add(egui::Shape::line(points, Stroke::new(1.5, color)));
}

/// Daily median price as a line over daily sales as bars, with a hover readout.
fn history_chart(ui: &mut egui::Ui, h: &History, e: &Entry) {
    let n = h.dates.len();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 230.0), Sense::hover());
    let p = ui.painter_at(rect);
    let gutter = 46.0;
    let price_area = Rect::from_min_max(
        pos2(rect.left() + gutter, rect.top() + 8.0),
        pos2(rect.right() - 6.0, rect.top() + 150.0),
    );
    let sales_area = Rect::from_min_max(
        pos2(price_area.left(), price_area.bottom() + 16.0),
        pos2(price_area.right(), rect.bottom() - 20.0),
    );
    let band = price_area.width() / n as f32;
    let x = |d: usize| price_area.left() + (d as f32 + 0.5) * band;
    let label_font = FontId::monospace(10.5);

    let known: Vec<f32> = e.median.iter().flatten().copied().collect();
    if known.is_empty() {
        p.text(
            price_area.center(),
            Align2::CENTER_CENTER,
            "No completed sales in these days",
            FontId::proportional(13.0),
            MUTED,
        );
    } else {
        let lo = known.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = known.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let pad = ((hi - lo) * 0.12).max(1.0);
        let (lo, hi) = ((lo - pad).max(0.0), hi + pad);
        let y = |v: f32| price_area.bottom() - (v - lo) / (hi - lo) * price_area.height();
        for k in 0..3 {
            let v = lo + (hi - lo) * k as f32 / 2.0;
            p.line_segment(
                [pos2(price_area.left(), y(v)), pos2(price_area.right(), y(v))],
                Stroke::new(1.0, LINE),
            );
            p.text(
                pos2(price_area.left() - 6.0, y(v)),
                Align2::RIGHT_CENTER,
                plat(v.round()),
                label_font.clone(),
                MUTED,
            );
        }
        let mut mesh = egui::Mesh::default();
        let fill = TINT.gamma_multiply(0.14);
        for d in 1..n {
            let (Some(a), Some(b)) = (e.median[d - 1], e.median[d]) else {
                continue;
            };
            let (pa, pb) = (pos2(x(d - 1), y(a)), pos2(x(d), y(b)));
            let base = mesh.vertices.len() as u32;
            for q in [pa, pb, pos2(pb.x, price_area.bottom()), pos2(pa.x, price_area.bottom())] {
                mesh.colored_vertex(q, fill);
            }
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
            p.line_segment([pa, pb], Stroke::new(2.0, TINT));
        }
        p.add(mesh);
        for d in 0..n {
            let alone = |k: Option<usize>| k.and_then(|k| e.median.get(k).copied().flatten()).is_none();
            if let Some(v) = e.median[d]
                && alone(d.checked_sub(1))
                && alone(Some(d + 1))
            {
                p.circle_filled(pos2(x(d), y(v)), 2.5, TINT);
            }
        }
        if let Some(d) = hovered_day(&resp, price_area, n)
            && let Some(v) = e.median[d]
        {
            p.circle_filled(pos2(x(d), y(v)), 5.0, widgets::BG);
            p.circle_filled(pos2(x(d), y(v)), 3.5, TINT);
        }
    }

    let peak = e.volume.iter().copied().max().unwrap_or(0).max(1);
    let hovered = hovered_day(&resp, price_area, n);
    p.text(
        pos2(sales_area.left() - 6.0, sales_area.top()),
        Align2::RIGHT_TOP,
        fmt_num(peak as u64),
        label_font.clone(),
        MUTED,
    );
    p.text(
        pos2(sales_area.left() - 6.0, sales_area.bottom()),
        Align2::RIGHT_BOTTOM,
        "sold",
        label_font.clone(),
        MUTED,
    );
    let bar_w = (band * 0.6).clamp(2.0, 14.0);
    for (d, &v) in e.volume.iter().enumerate() {
        if v == 0 {
            continue;
        }
        let height = (v as f32 / peak as f32 * sales_area.height()).max(2.0);
        let bar = Rect::from_min_max(
            pos2(x(d) - bar_w / 2.0, sales_area.bottom() - height),
            pos2(x(d) + bar_w / 2.0, sales_area.bottom()),
        );
        let color = if hovered == Some(d) {
            TINT
        } else {
            MUTED.gamma_multiply(0.45)
        };
        p.rect_filled(bar, egui::CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, color);
    }
    p.line_segment(
        [sales_area.left_bottom(), sales_area.right_bottom()],
        Stroke::new(1.0, LINE),
    );
    for (d, align) in [(0, Align2::LEFT_TOP), (n - 1, Align2::RIGHT_TOP)] {
        let at = if d == 0 { x(d) - band / 2.0 } else { x(d) + band / 2.0 };
        p.text(
            pos2(at, sales_area.bottom() + 5.0),
            align,
            short_date(&h.dates[d]),
            label_font.clone(),
            MUTED,
        );
    }

    if let Some(d) = hovered {
        p.line_segment(
            [pos2(x(d), price_area.top()), pos2(x(d), sales_area.bottom())],
            Stroke::new(1.0, MUTED.gamma_multiply(0.5)),
        );
        resp.on_hover_ui_at_pointer(|ui| {
            ui.label(RichText::new(short_date(&h.dates[d])).strong());
            let row = |ui: &mut egui::Ui, name: &str, value: String| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).color(MUTED));
                    ui.label(RichText::new(value).monospace());
                });
            };
            let price = |v: Option<f32>| v.map(plat).unwrap_or_else(|| "–".into());
            row(ui, "Sold for", price(e.median[d]));
            row(ui, "Sales", fmt_num(e.volume[d] as u64));
            row(ui, "Highest bid", price(e.bid[d]));
            row(ui, "Lowest listing", price(e.ask[d]));
        });
    } else {
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Image,
                true,
                format!("Price and sales of {} over {n} days", e.title()),
            )
        });
    }
}

fn hovered_day(resp: &egui::Response, area: Rect, n: usize) -> Option<usize> {
    let pos = resp.hover_pos()?;
    let d = ((pos.x - area.left()) / area.width() * n as f32).floor();
    (d >= 0.0 && (d as usize) < n).then_some(d as usize)
}

fn set_breakdown(ui: &mut egui::Ui, h: &History, set: &Entry, parts: &[(usize, u64)]) {
    ui.add_space(14.0);
    widgets::heading(ui, "Parts");
    let mut total = 0.0;
    egui::Grid::new("market-parts")
        .num_columns(3)
        .spacing([12.0, 4.0])
        .striped(true)
        .show(ui, |ui| {
            for &(i, needed) in parts {
                let part = &h.entries[i];
                let price = part.price().unwrap_or(0.0) * needed as f32;
                total += price;
                let name = part.title().replace(&format!("{} ", set.name.trim_end_matches(" Set")), "");
                ui.label(name);
                ui.label(RichText::new(format!("×{needed}")).monospace().color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(plat(price)).monospace().color(ACCENT));
                });
                ui.end_row();
            }
        });
    if let Some(set_price) = set.price() {
        ui.add_space(4.0);
        let gain = set_price - total;
        let text = if gain > 0.0 {
            format!("The set sells for {} more than its parts.", plat(gain))
        } else {
            format!("The parts sell for {} more than the set.", plat(-gain))
        };
        ui.label(RichText::new(text).color(MUTED));
    }
}
