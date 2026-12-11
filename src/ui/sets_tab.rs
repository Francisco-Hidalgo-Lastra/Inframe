use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};

use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, ROW_H, fmt_num, fmt_plat};
use super::icons::{self, Icons};
use super::{Live, Shared};
use crate::market;
use crate::market::Order;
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
    pub dirty: bool,
    search: String,
    status: Status,
    kind: Option<&'static str>,
    hide_vaulted: bool,
    sort: Sort,
    descending: bool,
    /// Index into `model.sets`.
    selected: Option<usize>,
    view: Vec<usize>,
    /// Multiplier on set prices in the WTS message.
    markup: f64,
    /// First word of the WTS message: "WTS" or "Vendo".
    prefix: &'static str,
    /// The message the button copied last.
    wts_copied: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            status: Status::All,
            kind: None,
            hide_vaulted: false,
            sort: Sort::Parts,
            descending: true,
            selected: None,
            view: Vec::new(),
            markup: 1.0,
            prefix: "WTS",
            wts_copied: None,
        }
    }
}

/// Search matches the set name or any of its parts.
fn set_matches(s: &PrimeSet, search: &str) -> bool {
    widgets::matches(&format!("{} set", s.name), search)
        || s.parts.iter().any(|p| widgets::matches(&p.name, search))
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
        self.dirty = false;
        let sets = &model.sets;
        self.view = (0..sets.len())
            .filter(|&i| {
                let s = &sets[i];
                let status = match self.status {
                    Status::All => true,
                    Status::Complete => s.complete > 0,
                    Status::Incomplete => s.complete == 0,
                };
                status
                    && self.kind.is_none_or(|k| k == s.kind)
                    && (!self.hide_vaulted || !s.vaulted)
                    && set_matches(s, &self.search)
            })
            .collect();
        self.view.sort_by(|&a, &b| {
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
        if self.dirty {
            self.rebuild(model);
        }
        let key = self
            .selected
            .and_then(|i| model.sets.get(i))
            .and_then(|s| s.slug.clone())
            .map(|slug| MarketKey {
                slug,
                rank: None,
                subtype: None,
            });
        if let Some(k) = &key {
            shared.request_orders(k);
        }
        let Shared { model, live, icons, .. } = shared;
        let Some(model) = model.as_ref() else {
            return;
        };
        let live = key.as_ref().and_then(|k| live.get(k));

        egui::Panel::left("set-list")
            .resizable(true)
            .default_size(460.0)
            .size_range(370.0..=(ui.available_width() - 430.0).max(370.0))
            .frame(widgets::side_frame())
            .show(ui, |ui| self.list(ui, model));

        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| match self.selected.and_then(|i| model.sets.get(i)) {
                Some(s) => {
                    egui::ScrollArea::vertical().show(ui, |ui| details(ui, s, model, live, icons));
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
        let message = wts_message(&model.sets, self.markup, self.prefix);
        ui.horizontal(|ui| {
            let Some(message) = message else {
                ui.add_enabled(false, egui::Button::new("Copy WTS message"))
                    .on_disabled_hover_text("You have no complete prime sets");
                return;
            };
            let hover = "Copies your complete prime sets with prices as a trade chat message, \
                warframes first, then the rest, highest price first, as many as fit in 180 characters.";
            if ui.button("Copy WTS message").on_hover_text(hover).clicked() {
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
            self.dirty = true;
        }
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("set-status")
                .selected_text(self.status.label())
                .show_ui(ui, |ui| {
                    for st in [Status::All, Status::Complete, Status::Incomplete] {
                        self.dirty |= ui.selectable_value(&mut self.status, st, st.label()).changed();
                    }
                });
            let mut kinds: Vec<&'static str> = model.sets.iter().map(|s| s.kind).collect();
            kinds.sort();
            kinds.dedup();
            egui::ComboBox::from_id_salt("set-kind")
                .selected_text(self.kind.unwrap_or("All types"))
                .show_ui(ui, |ui| {
                    self.dirty |= ui.selectable_value(&mut self.kind, None, "All types").changed();
                    for k in kinds {
                        self.dirty |= ui.selectable_value(&mut self.kind, Some(k), k).changed();
                    }
                });
            self.dirty |= ui.checkbox(&mut self.hide_vaulted, "Hide vaulted").changed();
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
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(140.0).clip(true))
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
                        ui.label(&s.name);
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
            self.selected = Some(i);
        }
        if resort {
            self.dirty = true;
        }
    }
}

fn details(ui: &mut egui::Ui, s: &PrimeSet, model: &Model, live: Option<&Live>, icons: &mut Icons) {
    widgets::eyebrow(ui, s.kind);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{} Set", s.name)).font(widgets::display_font(29.0)));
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
        icons::card(ui, icons, path, &s.name, 340.0);
    }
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
    TableBuilder::new(ui)
        .id_salt("set-parts")
        .striped(true)
        .vscroll(false)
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
            for p in &s.parts {
                body.row(ROW_H, |mut row| {
                    row.col(|ui| {
                        ui.label(&p.name);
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
                        let all: Vec<String> = relics
                            .iter()
                            .map(|(t, r)| format!("{t} ({})", r.label().to_lowercase()))
                            .collect();
                        let shown: Vec<&str> = relics.iter().take(3).map(|(t, _)| t.as_str()).collect();
                        let mut text = shown.join(", ");
                        if relics.len() > 3 {
                            text.push_str(&format!(" +{}", relics.len() - 3));
                        }
                        ui.label(RichText::new(text).color(MUTED))
                            .on_hover_text(all.join("\n"));
                    });
                });
            }
        });

    if s.slug.is_none() {
        return;
    }
    ui.add_space(16.0);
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
            ui.columns(2, |cols| {
                order_list(
                    &mut cols[0],
                    "set-sell",
                    "Sell orders",
                    &orders.sell,
                    "Nobody online is selling this set.",
                );
                order_list(
                    &mut cols[1],
                    "set-buy",
                    "Buy orders",
                    &orders.buy,
                    "Nobody online is buying this set.",
                );
            });
        }
    }
}

/// Up to five orders as price, quantity and player name.
pub(super) fn order_list(ui: &mut egui::Ui, id: &str, title: &str, orders: &[Order], empty: &str) {
    ui.vertical(|ui| {
        widgets::eyebrow(ui, title);
        if orders.is_empty() {
            ui.label(RichText::new(empty).color(MUTED));
            return;
        }
        egui::Grid::new(id)
            .num_columns(3)
            .spacing([12.0, 4.0])
            .striped(true)
            .show(ui, |ui| {
                for o in orders.iter().take(5) {
                    ui.label(
                        RichText::new(fmt_plat(o.platinum as f64))
                            .monospace()
                            .strong()
                            .color(ACCENT),
                    );
                    ui.label(RichText::new(format!("×{}", o.quantity)).monospace().color(MUTED))
                        .on_hover_text("Quantity");
                    let who = RichText::new(&o.user);
                    let who = if o.status == "ingame" {
                        who
                    } else {
                        who.color(MUTED)
                    };
                    ui.label(who).on_hover_text(&o.status);
                    ui.end_row();
                }
            });
    });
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
