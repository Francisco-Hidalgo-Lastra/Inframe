use eframe::egui::{self, Color32, Margin, RichText};
use egui_extras::{Column, TableBuilder};

use super::Shared;
use super::widgets::{self, ACCENT, BAD, MUTED, RAISED, ROW_H, fmt_num, fmt_plat};
use crate::catalog::Refinement;
use crate::market;
use crate::model::{Model, RelicGroup};

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Owned,
    Value,
    Price,
}

pub struct State {
    pub dirty: bool,
    search: String,
    era: Option<String>,
    hide_vaulted: bool,
    sort: Sort,
    descending: bool,
    /// Index into `model.relics`.
    selected: Option<usize>,
    view: Vec<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            era: None,
            hide_vaulted: false,
            sort: Sort::Value,
            descending: true,
            selected: None,
            view: Vec::new(),
        }
    }
}

/// Search matches the relic name or any item it drops.
fn relic_matches(g: &RelicGroup, search: &str) -> bool {
    widgets::matches(&format!("{} relic", g.title), search)
        || g.drops.iter().any(|d| widgets::matches(&d.name, search))
}

fn era_order(era: &str) -> usize {
    ["Lith", "Meso", "Neo", "Axi", "Requiem", "Vanguard"]
        .iter()
        .position(|e| *e == era)
        .unwrap_or(9)
}

impl State {
    fn rebuild(&mut self, model: &Model) {
        self.dirty = false;
        let relics = &model.relics;
        self.view = (0..relics.len())
            .filter(|&i| {
                let g = &relics[i];
                self.era.as_ref().is_none_or(|e| *e == g.era)
                    && (!self.hide_vaulted || !g.vaulted)
                    && relic_matches(g, &self.search)
            })
            .collect();
        self.view.sort_by(|&a, &b| {
            let (a, b) = (&relics[a], &relics[b]);
            let by_name = era_order(&a.era)
                .cmp(&era_order(&b.era))
                .then_with(|| a.title.cmp(&b.title));
            let ord = match self.sort {
                Sort::Name => by_name,
                Sort::Owned => a.total_owned().cmp(&b.total_owned()).then(by_name),
                Sort::Value => a.best_owned_ev().total_cmp(&b.best_owned_ev()).then(by_name),
                Sort::Price => {
                    let p = |g: &RelicGroup| g.intact_price().unwrap_or(-1.0);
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

        egui::Panel::left("relic-list")
            .resizable(true)
            .default_size(430.0)
            .size_range(355.0..=(ui.available_width() - 430.0).max(355.0))
            .frame(widgets::side_frame())
            .show(ui, |ui| self.list(ui, model));

        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| match self.selected.and_then(|i| model.relics.get(i)) {
                Some(g) => {
                    egui::ScrollArea::vertical().show(ui, |ui| details(ui, g));
                }
                None => {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No relics match").color(MUTED));
                    });
                }
            });
    }

    fn list(&mut self, ui: &mut egui::Ui, model: &Model) {
        widgets::heading(ui, "Owned relics");
        if widgets::search_box(
            ui,
            &mut self.search,
            "Search relics or drops",
            ui.available_width(),
        ) {
            self.dirty = true;
        }
        ui.horizontal(|ui| {
            let mut eras: Vec<&str> = model.relics.iter().map(|g| g.era.as_str()).collect();
            eras.sort_by_key(|e| era_order(e));
            eras.dedup();
            egui::ComboBox::from_id_salt("relic-era")
                .selected_text(self.era.as_deref().unwrap_or("All eras"))
                .show_ui(ui, |ui| {
                    self.dirty |= ui.selectable_value(&mut self.era, None, "All eras").changed();
                    for e in eras {
                        self.dirty |= ui
                            .selectable_value(&mut self.era, Some(e.to_owned()), e)
                            .changed();
                    }
                });
            self.dirty |= ui.checkbox(&mut self.hide_vaulted, "Hide vaulted").changed();
        });
        ui.add_space(4.0);

        // Let the whole row, including its text, open the detail panel.
        ui.style_mut().interaction.selectable_labels = false;
        let mut resort = false;
        let mut clicked = None;
        TableBuilder::new(ui)
            .id_salt("relics")
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(80.0).clip(true))
            .column(Column::exact(53.0))
            .columns(Column::exact(48.0), 2)
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| resort |= widgets::sort_header(ui, "Relic", Sort::Name, s, d, false));
                h.col(|ui| resort |= widgets::sort_header(ui, "Owned", Sort::Owned, s, d, true));
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Value", Sort::Value, s, d, true);
                })
                .1
                .on_hover_text("Average platinum value of one run, for the best refinement you own");
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Price", Sort::Price, s, d, true);
                })
                .1
                .on_hover_text("What one intact relic sells for on warframe.market");
            })
            .body(|body| {
                body.rows(ROW_H, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let g = &model.relics[idx];
                    row.set_selected(self.selected == Some(idx));
                    row.col(|ui| {
                        ui.label(&g.title);
                        if g.vaulted {
                            ui.label(RichText::new("vaulted").size(11.5).color(BAD));
                        }
                    });
                    row.col(|ui| {
                        let refinements = Refinement::ALL
                            .iter()
                            .zip(g.owned)
                            .filter(|(_, n)| *n > 0)
                            .map(|(q, n)| format!("{n} {}", q.label()))
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(fmt_num(g.total_owned())).monospace())
                                .on_hover_text(refinements);
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(fmt_plat(g.best_owned_ev()))
                                    .monospace()
                                    .color(ACCENT),
                            );
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let p = g.intact_price().map(fmt_plat).unwrap_or_else(|| "–".into());
                            ui.label(RichText::new(p).monospace());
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

fn details(ui: &mut egui::Ui, g: &RelicGroup) {
    widgets::eyebrow(ui, "Relic details");
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{} Relic", g.title)).font(widgets::display_font(29.0)));
        if g.vaulted {
            widgets::chip(ui, "Vaulted", BAD);
        }
        if let Some(p) = g.intact_price() {
            ui.label(RichText::new(format!("Intact sells for {}", fmt_plat(p))).color(ACCENT));
        }
        if let Some(slug) = &g.slug {
            ui.hyperlink_to("warframe.market", market::item_url(slug));
        }
    });
    ui.add_space(8.0);

    // One card per refinement: what you own and what a run is worth.
    widgets::eyebrow(ui, "Expected value per refinement");
    ui.columns(4, |cols| {
        for (i, q) in Refinement::ALL.iter().enumerate() {
            let ui = &mut cols[i];
            let owned = g.owned[i] > 0;
            let stroke = if owned {
                egui::Stroke::new(1.5, ACCENT)
            } else {
                egui::Stroke::new(1.0, widgets::LINE)
            };
            egui::Frame::new()
                .fill(RAISED)
                .stroke(stroke)
                .corner_radius(8.0)
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(q.label()).size(13.5).color(if owned {
                        ACCENT
                    } else {
                        MUTED
                    }));
                    ui.label(
                        RichText::new(format!("{} owned", g.owned[i]))
                            .size(12.0)
                            .color(MUTED),
                    );
                    ui.label(RichText::new(fmt_plat(g.ev[i])).font(widgets::display_font(23.0)))
                        .on_hover_text("Average platinum value of one run");
                });
        }
    });

    // Chances for the best refinement you own.
    let best = (0..4).rev().find(|&i| g.owned[i] > 0).unwrap_or(0);
    ui.add_space(14.0);
    widgets::heading(ui, "Reward pool");
    let right = egui::Layout::right_to_left(egui::Align::Center);
    TableBuilder::new(ui)
        .id_salt("drops")
        .striped(true)
        .vscroll(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::remainder().at_least(80.0).clip(true))
        .column(Column::exact(75.0))
        .columns(Column::exact(52.0), 3)
        .header(ROW_H, |mut h| {
            for label in ["Item", "Rarity"] {
                h.col(|ui| {
                    ui.label(RichText::new(label).color(MUTED).strong());
                });
            }
            h.col(|ui| {
                ui.with_layout(right, |ui| {
                    ui.label(RichText::new("Chance").color(MUTED).strong());
                });
            })
            .1
            .on_hover_text(format!(
                "Drop chance from a {} relic",
                Refinement::ALL[best].label().to_lowercase()
            ));
            for label in ["Price", "Owned"] {
                h.col(|ui| {
                    ui.with_layout(right, |ui| {
                        ui.label(RichText::new(label).color(MUTED).strong());
                    });
                });
            }
        })
        .body(|mut body| {
            for d in &g.drops {
                body.row(ROW_H, |mut row| {
                    row.col(|ui| {
                        let name = if d.count > 1 {
                            format!("{} ×{}", d.name, d.count)
                        } else {
                            d.name.clone()
                        };
                        ui.label(name);
                    });
                    row.col(|ui| widgets::chip(ui, d.rarity.label(), widgets::rarity_color(d.rarity)));
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            ui.label(RichText::new(format!("{:.1}%", d.chance[best])).monospace());
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let p = d
                                .price
                                .and_then(|p| p.value())
                                .map(fmt_plat)
                                .unwrap_or_else(|| "–".into());
                            ui.label(RichText::new(p).monospace().color(ACCENT));
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            let c = if d.owned > 0 {
                                widgets::TEXT
                            } else {
                                Color32::from_gray(90)
                            };
                            ui.label(RichText::new(fmt_num(d.owned)).monospace().color(c));
                        });
                    });
                });
            }
        });
}
