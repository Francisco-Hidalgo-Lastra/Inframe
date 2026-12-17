use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};

use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, ROW_H, SearchQuery, fmt_num, fmt_plat};
use super::account::{self, Account, QuoteKey};
use super::icons::{self, Icons};
use super::{Live, Shared};
use crate::market;
use crate::model::{MarketKey, Model, PrimeSet};

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Parts,
    Complete,
    Price,
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    All,
    Complete,
    Incomplete,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All statuses",
            Self::Complete => "Complete only",
            Self::Incomplete => "Incomplete only",
        }
    }
}

pub struct State {
    /// Set by `App` when the underlying `Model` changes (rebuilds `kinds`, clears `wts_cache`).
    pub dirty: bool,
    /// Set by local search/filter/sort changes (keeps `kinds` and `wts_cache` intact).
    view_dirty: bool,
    search: String,
    status: Status,
    kind: Option<&'static str>,
    hide_vaulted: bool,
    sort: Sort,
    descending: bool,
    /// Index into `model.sets`.
    selected: Option<usize>,
    inspecting: bool,
    view: Vec<usize>,
    /// Cached sorted list of set kinds present in `model.sets`.
    kinds: Vec<&'static str>,
    /// Multiplier on set prices in the WTS message.
    markup: f64,
    /// First word of the WTS message: "WTS" or "Vendo".
    prefix: &'static str,
    /// Cached WTS message for `(markup.to_bits(), prefix)`, cleared when model changes.
    wts_cache: Option<(u64, &'static str, Option<String>)>,
    /// The message the button copied last.
    wts_copied: Option<String>,
    /// The part of the selected set whose orders and listing form the
    /// detail panel shows, as an index into its `parts`. `None` is the set.
    part: Option<usize>,
    /// The set `part` belongs to.
    part_of: Option<usize>,
    /// The listing form posts a buy order instead of a sell order.
    buying: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            view_dirty: true,
            search: String::new(),
            status: Status::All,
            kind: None,
            hide_vaulted: false,
            sort: Sort::Parts,
            descending: true,
            selected: None,
            inspecting: false,
            view: Vec::new(),
            kinds: Vec::new(),
            markup: 1.0,
            prefix: "WTS",
            wts_cache: None,
            wts_copied: None,
            part: None,
            part_of: None,
            buying: false,
        }
    }
}

/// Search matches the set name or any of its parts.
fn set_matches(s: &PrimeSet, query: &SearchQuery) -> bool {
    query.is_empty()
        || query.matches_multi(&[&s.name, "set"])
        || s.parts.iter().any(|p| query.matches(&p.name))
}

/// Progress toward the next set, for sorting: complete sets first, then by share of parts held.
fn progress(s: &PrimeSet) -> f64 {
    s.complete as f64 + s.parts_held() as f64 / s.parts_needed().max(1) as f64
}

/// Warframe's chat cuts messages longer than this.
const CHAT_LIMIT: usize = 180;

/// "WTS [Chroma Prime] 120p [Valkyr Prime] 85p" for the complete sets that
/// fit in one chat line: warframes first, then everything else, each group
/// from the highest price down, with unpriced sets last. Each price is the set price times `markup`, rounded
/// to the nearest 5p; sets without a price get no number.
fn wts_message(sets: &[PrimeSet], markup: f64, prefix: &str) -> Option<String> {
    let mut complete: Vec<&PrimeSet> = sets.iter().filter(|s| s.complete > 0).collect();
    let price = |s: &PrimeSet| s.price.and_then(|p| p.value());
    complete.sort_by(|a, b| {
        (b.kind == "Warframes")
            .cmp(&(a.kind == "Warframes"))
            .then_with(|| match (price(a), price(b)) {
                (Some(x), Some(y)) => y.total_cmp(&x),
                (a, b) => b.is_some().cmp(&a.is_some()),
            })
            .then(a.name.cmp(&b.name))
    });
    let mut msg = String::from(prefix);
    for s in complete {
        let price = price(s);
        let link = match price {
            Some(p) => format!(" [{}] {}p", s.name, wts_price(p, markup)),
            None => format!(" [{}]", s.name),
        };
        if msg.chars().count() + link.chars().count() > CHAT_LIMIT {
            break;
        }
        msg.push_str(&link);
    }
    (msg.len() > prefix.len()).then_some(msg)
}

/// `price` times `markup`, rounded to the nearest 5 platinum, at least 5.
fn wts_price(price: f64, markup: f64) -> u64 {
    (((price * markup) / 5.0).round() as u64 * 5).max(5)
}

fn price_text(p: Option<f64>) -> String {
    p.map(fmt_plat).unwrap_or_else(|| "–".into())
}

impl State {
    fn rebuild(&mut self, model: &Model) {
        let sets = &model.sets;
        if self.dirty {
            self.dirty = false;
            self.view_dirty = true;
            self.wts_cache = None;
            self.kinds.clear();
            for s in sets {
                if !self.kinds.contains(&s.kind) {
                    self.kinds.push(s.kind);
                }
            }
            self.kinds.sort_unstable();
        }
        if !self.view_dirty {
            return;
        }
        self.view_dirty = false;

        let query = SearchQuery::new(&self.search);
        self.view.clear();
        self.view.extend((0..sets.len()).filter(|&i| {
            let s = &sets[i];
            let status = match self.status {
                Status::All => true,
                Status::Complete => s.complete > 0,
                Status::Incomplete => s.complete == 0,
            };
            status
                && self.kind.is_none_or(|k| k == s.kind)
                && (!self.hide_vaulted || !s.vaulted)
                && set_matches(s, &query)
        }));
        self.view.sort_unstable_by(|&a, &b| {
            let (a, b) = (&sets[a], &sets[b]);
            let by_name = a.name.cmp(&b.name);
            let ord = match self.sort {
                Sort::Name => by_name,
                Sort::Parts => progress(a).total_cmp(&progress(b)).then(by_name),
                Sort::Complete => a.complete.cmp(&b.complete).then(by_name),
                Sort::Price => {
                    let p = |s: &PrimeSet| s.price.and_then(|p| p.value()).unwrap_or(-1.0);
                    p(a).total_cmp(&p(b)).then(by_name)
                }
            };
            if self.descending { ord.reverse() } else { ord }
        });
        if self.selected.is_none_or(|s| !self.view.contains(&s)) {
            self.selected = self.view.first().copied();
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let Some(model) = shared.model.as_ref() else {
            return;
        };
        if self.dirty || self.view_dirty {
            self.rebuild(model);
        }
        let set = self.selected.and_then(|i| model.sets.get(i));
        let part_gone = self.part.is_some_and(|p| set.is_none_or(|s| p >= s.parts.len()));
        if self.part_of != self.selected || part_gone {
            self.part = None;
            self.part_of = self.selected;
        }
        let key = set
            .and_then(|s| match self.part {
                Some(p) => s.parts[p].slug.clone(),
                None => s.slug.clone(),
            })
            .map(|slug| MarketKey {
                slug,
                rank: None,
                subtype: None,
            });
        if let Some(k) = &key {
            shared.request_orders(k);
        }
        let Shared { model, live, icons, account, .. } = shared;
        let Some(model) = model.as_ref() else {
            return;
        };
        let live = key.as_ref().and_then(|k| live.get(k));

        let compact = ui.available_width() < 880.0;
        if compact && (!self.inspecting || self.selected.is_none()) {
            widgets::workspace(ui, 680.0, |ui| self.list(ui, model));
            return;
        }
        if !compact {
            egui::Panel::left("set-list")
                .resizable(true)
                .default_size(460.0)
                .size_range(375.0..=(ui.available_width() - 490.0).clamp(375.0, 570.0))
                .frame(widgets::side_frame())
                .show(ui, |ui| self.list(ui, model));
        }

        widgets::workspace(ui, 860.0, |ui| match self.selected.and_then(|i| model.sets.get(i)) {
            Some(s) => {
                if compact && ui.button("‹  Set collection").clicked() {
                    self.inspecting = false;
                }
                let mut target = Target {
                    part: &mut self.part,
                    buying: &mut self.buying,
                };
                egui::ScrollArea::vertical().show(ui, |ui| {
                    details(ui, s, model, live, icons, account, &mut target)
                });
            }
            None => {
                ui.add_space(60.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No prime sets match").color(MUTED));
                });
            }
        });
    }

    /// Copies the complete sets that fit in one chat line, with prices.
    fn wts_button(&mut self, ui: &mut egui::Ui, model: &Model) {
        let key = (self.markup.to_bits(), self.prefix);
        if self.wts_cache.as_ref().is_none_or(|(m, p, _)| (*m, *p) != key) {
            let msg = wts_message(&model.sets, self.markup, self.prefix);
            self.wts_cache = Some((key.0, key.1, msg));
        }
        let has_message = self.wts_cache.as_ref().is_some_and(|(_, _, m)| m.is_some());
        ui.horizontal(|ui| {
            if !has_message {
                ui.add_enabled(false, egui::Button::new("Copy WTS message"))
                    .on_disabled_hover_text("You have no complete prime sets");
                return;
            }
            let hover = "Copies your complete prime sets with prices as a trade chat message, \
                warframes first, then the rest, highest price first, as many as fit in 180 characters.";
            if ui.button("Copy WTS message").on_hover_text(hover).clicked()
                && let Some(message) = self.wts_cache.as_ref().and_then(|(_, _, m)| m.clone())
            {
                ui.ctx().copy_text(message.clone());
                self.wts_copied = Some(message);
            }
            ui.add(
                egui::DragValue::new(&mut self.markup)
                    .range(0.1..=10.0)
                    .speed(0.01)
                    .prefix("×")
                    .max_decimals(2),
            )
            .on_hover_text("Markup on set prices in the WTS message. Prices round to the nearest 5p.");
            egui::ComboBox::from_id_salt("wts-prefix")
                .selected_text(self.prefix)
                .width(60.0)
                .show_ui(ui, |ui| {
                    for p in ["WTS", "Vendo"] {
                        ui.selectable_value(&mut self.prefix, p, p);
                    }
                })
                .response
                .on_hover_text("First word of the message");
        });
        if let Some(m) = &self.wts_copied {
            ui.add(
                egui::Label::new(RichText::new(format!("Copied: {m}")).size(12.0).color(MUTED)).wrap(),
            );
        }
        ui.add_space(4.0);
    }

    fn list(&mut self, ui: &mut egui::Ui, model: &Model) {
        widgets::heading(ui, "Set collection");
        if widgets::search_box(ui, &mut self.search, "Search sets or parts", ui.available_width()) {
            self.view_dirty = true;
        }
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("set-status")
                .selected_text(self.status.label())
                .show_ui(ui, |ui| {
                    for st in [Status::All, Status::Complete, Status::Incomplete] {
                        self.view_dirty |= ui.selectable_value(&mut self.status, st, st.label()).changed();
                    }
                });
            egui::ComboBox::from_id_salt("set-kind")
                .selected_text(self.kind.unwrap_or("All types"))
                .show_ui(ui, |ui| {
                    self.view_dirty |= ui.selectable_value(&mut self.kind, None, "All types").changed();
                    for &k in &self.kinds {
                        self.view_dirty |= ui.selectable_value(&mut self.kind, Some(k), k).changed();
                    }
                });
            self.view_dirty |= ui.checkbox(&mut self.hide_vaulted, "Hide vaulted").changed();
        });
        self.wts_button(ui, model);
        ui.add_space(4.0);

        // Let the whole row, including its text, open the detail panel.
        ui.style_mut().interaction.selectable_labels = false;
        let mut resort = false;
        let mut clicked = None;
        let right = egui::Layout::right_to_left(egui::Align::Center);
        TableBuilder::new(ui)
            .id_salt("sets")
            .striped(true)
            .edge_margin(egui::Vec2b::new(true, false))
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(88.0).clip(true))
            .column(Column::exact(56.0))
            .column(Column::exact(76.0))
            .column(Column::exact(64.0))
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| resort |= widgets::sort_header(ui, "Set", Sort::Name, s, d, false));
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Parts", Sort::Parts, s, d, true);
                })
                .1
                .on_hover_text("Parts you hold toward the next set, out of the parts one set takes");
                h.col(|ui| resort |= widgets::sort_header(ui, "Complete", Sort::Complete, s, d, true));
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Price", Sort::Price, s, d, true);
                })
                .1
                .on_hover_text("Price of the full set on warframe.market");
            })
            .body(|body| {
                body.rows(ROW_H, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let s = &model.sets[idx];
                    row.set_selected(self.selected == Some(idx));
                    row.col(|ui| {
                        ui.add(egui::Label::new(&s.name).truncate());
                        if s.vaulted {
                            ui.label(RichText::new("vaulted").size(11.5).color(BAD));
                        }
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let text = format!("{}/{}", s.parts_held(), s.parts_needed());
                            ui.label(RichText::new(text).monospace().color(MUTED));
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let t = RichText::new(fmt_num(s.complete)).monospace();
                            ui.label(if s.complete > 0 {
                                t.color(GOOD)
                            } else {
                                t.color(MUTED)
                            });
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let p = price_text(s.price.and_then(|p| p.value()));
                            ui.label(RichText::new(p).monospace().color(ACCENT));
                        });
                    });
                    if row.response().clicked() {
                        clicked = Some(idx);
                    }
                });
            });
        if let Some(i) = clicked {
            self.inspecting = true;
            self.selected = Some(i);
        }
        if resort {
            self.view_dirty = true;
        }
    }
}

/// What the live orders and the listing form of the detail panel are for.
struct Target<'a> {
    /// A part of the set, as an index into its `parts`, or the set itself.
    part: &'a mut Option<usize>,
    buying: &'a mut bool,
}

/// A part's name without the set's name in front: "Neuroptics Blueprint"
/// for "Ash Prime Neuroptics Blueprint".
fn short_part_name<'a>(set: &str, part: &'a str) -> &'a str {
    part.strip_prefix(set)
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(part)
}

fn details(
    ui: &mut egui::Ui,
    s: &PrimeSet,
    model: &Model,
    live: Option<&Live>,
    icons: &mut Icons,
    acc: &mut Account,
    target: &mut Target,
) {
    ui.horizontal(|ui| {
        if let Some(path) = &s.icon {
            icons::card(ui, icons, path, &s.name, 100.0);
        }
        ui.vertical(|ui| {
            widgets::eyebrow(ui, s.kind);
            ui.label(RichText::new(format!("{} Set", s.name)).font(widgets::display_font(28.0)));
            ui.horizontal_wrapped(|ui| {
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
        });
    });
    ui.add_space(6.0);
    widgets::metrics(
        ui,
        &[
            ("Set price", price_text(s.price.and_then(|p| p.value())), ACCENT),
            (
                if s.complete > 0 {
                    "Next copy cost"
                } else {
                    "Missing part cost"
                },
                price_text(s.missing_cost()),
                widgets::TEXT,
            ),
            (
                "Next set progress",
                format!("{} / {}", s.parts_held(), s.parts_needed()),
                GOOD,
            ),
        ],
    );
    ui.add_space(10.0);

    widgets::heading(ui, "Set components");
    let part_width = (ui.available_width() * 0.37).clamp(107.0, 275.0);
    let right = egui::Layout::right_to_left(egui::Align::Center);
    let mut clicked = None;
    ui.style_mut().interaction.selectable_labels = false;
    TableBuilder::new(ui)
        .id_salt("set-parts")
        .striped(true)
        .vscroll(false)
        .sense(egui::Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(part_width).clip(true))
        .columns(Column::exact(55.0), 2)
        .column(Column::remainder().at_least(80.0).clip(true))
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
            h.col(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new("Drops from").color(MUTED).strong());
            });
        })
        .body(|mut body| {
            for (i, p) in s.parts.iter().enumerate() {
                body.row(ROW_H, |mut row| {
                    row.set_selected(*target.part == Some(i));
                    row.col(|ui| {
                        ui.add(egui::Label::new(short_part_name(&s.name, &p.name)).truncate()).on_hover_text(&p.name);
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
                    row.col(|ui| {
                        ui.add_space(12.0);
                        let relics = model.drops_from.get(&p.path).map(Vec::as_slice).unwrap_or(&[]);
                        if relics.is_empty() {
                            ui.label(RichText::new("–").color(MUTED));
                            return;
                        }
                        let mut text = String::new();
                        for (idx, (t, _)) in relics.iter().take(3).enumerate() {
                            if idx > 0 {
                                text.push_str(", ");
                            }
                            text.push_str(t);
                        }
                        if relics.len() > 3 {
                            use std::fmt::Write;
                            let _ = write!(text, " +{}", relics.len() - 3);
                        }
                        ui.add(egui::Label::new(RichText::new(text).color(MUTED)).truncate()).on_hover_ui(|ui| {
                            for (t, r) in relics {
                                ui.label(format!("{t} ({})", r.label().to_lowercase()));
                            }
                        });
                    });
                    if row.response().clicked() {
                        clicked = Some(i);
                    }
                });
            }
        });
    if let Some(i) = clicked {
        // A second click on the chosen part goes back to the set.
        *target.part = (*target.part != Some(i)).then_some(i);
    }

    ui.add_space(16.0);
    widgets::heading(ui, "Live market orders");
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let set_label = egui::Button::selectable(target.part.is_none(), "Set");
        if ui
            .add_enabled(s.slug.is_some(), set_label)
            .on_hover_text(format!("{} Set", s.name))
            .on_disabled_hover_text("warframe.market doesn't list this set")
            .clicked()
        {
            *target.part = None;
        }
        for (i, p) in s.parts.iter().enumerate() {
            let label = egui::Button::selectable(*target.part == Some(i), short_part_name(&s.name, &p.name));
            if ui
                .add_enabled(p.slug.is_some(), label)
                .on_hover_text(&p.name)
                .on_disabled_hover_text("warframe.market doesn't list this part")
                .clicked()
            {
                *target.part = Some(i);
            }
        }
    });
    ui.add_space(4.0);
    let (name, slug, owned) = match *target.part {
        Some(i) => {
            let p = &s.parts[i];
            (p.name.clone(), p.slug.as_ref(), p.owned)
        }
        None => (format!("{} Set", s.name), s.slug.as_ref(), s.complete),
    };
    let Some(slug) = slug else {
        ui.label(RichText::new(format!("warframe.market doesn't list {name}.")).color(MUTED));
        return;
    };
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

    ui.add_space(12.0);
    widgets::eyebrow(ui, &format!("List {name} on warframe.market"));
    ui.add_space(2.0);
    if !account::signed_in(ui, acc) {
        return;
    }
    ui.horizontal(|ui| {
        ui.selectable_value(target.buying, false, "Sell");
        ui.selectable_value(target.buying, true, "Buy");
    });
    let key = QuoteKey {
        slug: slug.clone(),
        rank: None,
        subtype: None,
    };
    account::order_form(ui, acc, &key, &name, owned, !*target.buying, live);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, kind: &'static str, complete: u64) -> PrimeSet {
        PrimeSet {
            name: name.into(),
            kind,
            parts: Vec::new(),
            complete,
            price: None,
            slug: None,
            vaulted: false,
            icon: None,
        }
    }

    fn mesa_only() -> PrimeSet {
        let mut mesa = set("Mesa Prime", "Warframes", 1);
        mesa.price = Some(market::Price {
            sold_median: Some(120.0),
            ..Default::default()
        });
        mesa
    }

    #[test]
    fn part_names_lose_the_set_name() {
        assert_eq!(short_part_name("Ash Prime", "Ash Prime Neuroptics Blueprint"), "Neuroptics Blueprint");
        assert_eq!(short_part_name("Ash Prime", "Ash Prime Blueprint"), "Blueprint");
        assert_eq!(short_part_name("Ash Prime", "Ash Prime"), "Ash Prime");
        assert_eq!(short_part_name("Ash Prime", "Forma Blueprint"), "Forma Blueprint");
    }

    #[test]
    fn wts_order_prices_and_limit() {
        let mut braton = set("Braton Prime", "Primary", 1);
        braton.price = Some(market::Price {
            sold_median: Some(23.0),
            ..Default::default()
        });
        let mut valkyr = set("Valkyr Prime", "Warframes", 2);
        valkyr.price = Some(market::Price {
            sold_median: Some(81.0),
            ..Default::default()
        });
        let mut mesa = set("Mesa Prime", "Warframes", 1);
        mesa.price = Some(market::Price {
            sold_median: Some(120.0),
            ..Default::default()
        });
        let mut rubico = set("Rubico Prime", "Primary", 1);
        rubico.price = Some(market::Price {
            sold_median: Some(60.0),
            ..Default::default()
        });
        let sets = vec![
            braton,
            valkyr,
            rubico,
            set("Ash Prime", "Warframes", 0),
            set("Chroma Prime", "Warframes", 1),
            mesa,
        ];
        assert_eq!(
            wts_message(&sets, 1.0, "WTS").as_deref(),
            Some(
                "WTS [Mesa Prime] 120p [Valkyr Prime] 80p [Chroma Prime] [Rubico Prime] 60p [Braton Prime] 25p"
            )
        );
        assert_eq!(
            wts_message(&sets, 1.5, "WTS").as_deref(),
            Some(
                "WTS [Mesa Prime] 180p [Valkyr Prime] 120p [Chroma Prime] [Rubico Prime] 90p [Braton Prime] 35p"
            )
        );
        assert_eq!(wts_message(&[set("Ash Prime", "Warframes", 0)], 1.0, "WTS"), None);

        let many: Vec<PrimeSet> = (0..40)
            .map(|i| set(&format!("Frame{i:02} Prime"), "Warframes", 1))
            .collect();
        let msg = wts_message(&many, 1.0, "WTS").unwrap();
        assert_eq!(
            wts_message(&[mesa_only()], 1.0, "Vendo").as_deref(),
            Some("Vendo [Mesa Prime] 120p")
        );
        assert_eq!(
            wts_message(&[set("Ash Prime", "Warframes", 0)], 1.0, "Vendo"),
            None
        );
        assert!(msg.starts_with("WTS [Frame00 Prime]") && msg.chars().count() <= CHAT_LIMIT);
    }
}
