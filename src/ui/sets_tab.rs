use eframe::egui::{self, Margin, RichText};
use egui_extras::{Column, TableBuilder};

use super::Shared;
use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, RAISED, ROW_H, fmt_num, fmt_plat};
use crate::market;
use crate::model::{Model, PrimeSet};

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
            Self::All => "Complete and incomplete",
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
        let Some(model) = shared.model.as_ref() else { return };
        if self.dirty {
            self.rebuild(model);
        }

        egui::Panel::left("set-list")
            .resizable(true)
            .default_size(460.0)
            .size_range(380.0..=760.0)
            .frame(widgets::side_frame())
            .show(ui, |ui| self.list(ui, model));

        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| match self.selected.and_then(|i| model.sets.get(i)) {
                Some(s) => {
                    egui::ScrollArea::vertical()
                        .show(ui, |ui| details(ui, s, model, shared.prices_date.is_some()));
                }
                None => {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No prime sets match").color(MUTED));
                    });
                }
            });
    }

    fn list(&mut self, ui: &mut egui::Ui, model: &Model) {
        let complete: u64 = model.sets.iter().map(|s| s.complete).sum();
        let incomplete = model.sets.iter().filter(|s| s.complete == 0).count() as u64;
        let value: f64 = model
            .sets
            .iter()
            .filter_map(|s| s.price.and_then(|p| p.value()).map(|v| v * s.complete as f64))
            .sum();
        ui.horizontal(|ui| {
            widgets::stat(ui, "Complete sets", &fmt_num(complete));
            widgets::stat(ui, "Incomplete sets", &fmt_num(incomplete));
            widgets::stat(ui, "Complete sets are worth", &fmt_plat(value));
        });
        ui.add_space(8.0);
        if widgets::search_box(ui, &mut self.search, "Set or part name  (Ctrl+F)", ui.available_width() - 40.0) {
            self.dirty = true;
        }
        ui.horizontal(|ui| {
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
        ui.add_space(4.0);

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
                            ui.label(if s.complete > 0 { t.color(GOOD) } else { t.color(MUTED) });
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

fn card(ui: &mut egui::Ui, label: &str, value: &str, note: &str) {
    egui::Frame::new()
        .fill(RAISED)
        .corner_radius(8.0)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(label).size(11.5).color(MUTED));
            ui.label(RichText::new(value).size(17.0).strong());
            ui.label(RichText::new(note).size(11.5).color(MUTED));
        });
}

fn details(ui: &mut egui::Ui, s: &PrimeSet, model: &Model, have_prices: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} Set", s.name)).size(22.0).strong());
        if s.complete > 0 {
            widgets::chip(ui, &format!("{} complete", s.complete), GOOD);
        } else {
            widgets::chip(ui, "Incomplete", MUTED);
        }
        if s.vaulted {
            widgets::chip(ui, "Vaulted", BAD);
        }
        if let Some(slug) = &s.slug {
            ui.hyperlink_to("warframe.market", market::item_url(slug));
        }
    });
    ui.add_space(8.0);

    let set_price = s.price.and_then(|p| p.value());
    let missing = s.missing_cost();
    ui.columns(4, |cols| {
        card(&mut cols[0], "Set sells for", &price_text(set_price), "Full set, median sale");
        card(&mut cols[1], "Parts sell for", &price_text(s.parts_value()), "Each part sold on its own");
        let note = if s.complete > 0 { "To finish one more set" } else { "To finish the set" };
        card(&mut cols[2], "Missing parts cost", &price_text(missing), note);
        card(
            &mut cols[3],
            "Built and owned",
            &fmt_num(s.finished),
            if s.finished == 1 { "Finished item" } else { "Finished items" },
        );
    });

    ui.add_space(14.0);
    ui.label(RichText::new("PARTS").size(11.5).color(MUTED).strong());
    if !have_prices {
        ui.label(RichText::new("Prices are still loading.").color(MUTED));
    }
    ui.add_space(4.0);

    let right = egui::Layout::right_to_left(egui::Align::Center);
    TableBuilder::new(ui)
        .id_salt("set-parts")
        .striped(true)
        .vscroll(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(260.0).clip(true))
        .column(Column::exact(64.0))
        .column(Column::exact(64.0))
        .column(Column::exact(70.0))
        .column(Column::exact(56.0))
        .column(Column::remainder().at_least(160.0).clip(true))
        .header(ROW_H, |mut h| {
            h.col(|ui| {
                ui.label(RichText::new("Part").color(MUTED).strong());
            });
            for label in ["Needed", "You own", "Price", "Ducats"] {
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
                        ui.label(&p.name).on_hover_text(&p.path);
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            ui.label(RichText::new(fmt_num(p.needed)).monospace().color(MUTED));
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let color = if p.missing() > 0 { BAD } else { widgets::TEXT };
                            let r = ui.label(RichText::new(fmt_num(p.owned)).monospace().color(color));
                            if p.built > 0 {
                                r.on_hover_text(format!("{} of them already built", p.built));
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
                        ui.with_layout(right, |ui| {
                            ui.label(RichText::new(p.ducats.map(fmt_num).unwrap_or_default()).monospace());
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
                        ui.label(RichText::new(text).color(MUTED)).on_hover_text(all.join("\n"));
                    });
                });
            }
        });
    ui.add_space(8.0);
    ui.label(
        RichText::new("Warframe parts count whether you hold the blueprint or the built component. A set is complete when you hold every part it takes, the main blueprint included.")
            .size(12.0)
            .color(MUTED),
    );
}
