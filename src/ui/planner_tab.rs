//! Ranks owned relics by how much they help finish the prime sets you started.

use std::collections::HashMap;

use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};

use super::Shared;
use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, ROW_H, fmt_num, fmt_plat};
use crate::catalog::Refinement;
use crate::model::Model;

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Owned,
    Incomplete,
    Complete,
    Total,
    Chance,
}

/// Why a set wants a part.
#[derive(Clone, Copy, PartialEq)]
enum Need {
    /// Missing from a set with nothing complete.
    Incomplete,
    /// Missing for one more copy of a set already complete.
    NextCopy,
}

/// One owned relic at one refinement.
struct Row {
    /// Index into `model.relics`.
    relic: usize,
    /// Index into `Refinement::ALL`.
    refinement: usize,
    /// Expected platinum of missing parts for incomplete sets, per run.
    incomplete: f64,
    /// Expected platinum of missing parts for the next copy of complete sets, per run.
    complete: f64,
    /// Chance in percent that a run gives any wanted part.
    chance: f64,
}

pub struct State {
    pub dirty: bool,
    search: String,
    sort: Sort,
    descending: bool,
    /// Part path to the sets that want it, as (index into `model.sets`, need).
    needs: HashMap<String, Vec<(usize, Need)>>,
    rows: Vec<Row>,
    view: Vec<usize>,
    /// Index into `rows`.
    selected: Option<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            sort: Sort::Total,
            descending: true,
            needs: HashMap::new(),
            rows: Vec::new(),
            view: Vec::new(),
            selected: None,
        }
    }
}

impl State {
    fn rebuild(&mut self, model: &Model) {
        self.dirty = false;

        self.needs.clear();
        for (i, set) in model.sets.iter().enumerate() {
            let need = if set.complete == 0 {
                Need::Incomplete
            } else {
                Need::NextCopy
            };
            for p in &set.parts {
                if p.needed * (set.complete + 1) > p.owned {
                    self.needs.entry(p.path.clone()).or_default().push((i, need));
                }
            }
        }

        self.rows.clear();
        for (ri, g) in model.relics.iter().enumerate() {
            for qi in 0..4 {
                if g.owned[qi] == 0 {
                    continue;
                }
                let mut row = Row {
                    relic: ri,
                    refinement: qi,
                    incomplete: 0.0,
                    complete: 0.0,
                    chance: 0.0,
                };
                for d in &g.drops {
                    let Some(needs) = self.needs.get(&d.path) else {
                        continue;
                    };
                    let chance = d.chance[qi] / 100.0;
                    let value = d.price.and_then(|p| p.value()).unwrap_or(0.0) * d.count as f64;
                    row.chance += d.chance[qi];
                    if needs.iter().any(|(_, n)| *n == Need::Incomplete) {
                        row.incomplete += chance * value;
                    }
                    if needs.iter().any(|(_, n)| *n == Need::NextCopy) {
                        row.complete += chance * value;
                    }
                }
                if row.chance > 0.0 {
                    self.rows.push(row);
                }
            }
        }
        self.refilter(model);
    }

    fn refilter(&mut self, model: &Model) {
        let rows = &self.rows;
        self.view = (0..rows.len())
            .filter(|&i| {
                let g = &model.relics[rows[i].relic];
                widgets::matches(&format!("{} relic", g.title), &self.search)
                    || g.drops.iter().any(|d| {
                        self.needs.contains_key(&d.path) && widgets::matches(&d.name, &self.search)
                    })
            })
            .collect();
        self.view.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            let (ga, gb) = (&model.relics[a.relic], &model.relics[b.relic]);
            let by_name = ga.title.cmp(&gb.title).then(a.refinement.cmp(&b.refinement));
            let ord = match self.sort {
                Sort::Name => by_name,
                Sort::Owned => ga.owned[a.refinement].cmp(&gb.owned[b.refinement]).then(by_name),
                Sort::Incomplete => a.incomplete.total_cmp(&b.incomplete).then(by_name),
                Sort::Complete => a.complete.total_cmp(&b.complete).then(by_name),
                Sort::Total => (a.incomplete + a.complete)
                    .total_cmp(&(b.incomplete + b.complete))
                    .then(by_name),
                Sort::Chance => a.chance.total_cmp(&b.chance).then(by_name),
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

        egui::Panel::left("planner-list")
            .resizable(true)
            .default_size(560.0)
            .size_range(425.0..=(ui.available_width() - 425.0).max(425.0))
            .frame(widgets::side_frame())
            .show(ui, |ui| self.list(ui, model));

        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| match self.selected.and_then(|i| self.rows.get(i)) {
                Some(row) => {
                    egui::ScrollArea::vertical().show(ui, |ui| self.details(ui, row, model));
                }
                None => {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("None of your relics drop parts your sets need").color(MUTED),
                        );
                    });
                }
            });
    }

    fn list(&mut self, ui: &mut egui::Ui, model: &Model) {
        widgets::heading(ui, "Ranked relics");
        if widgets::search_box(
            ui,
            &mut self.search,
            "Search relics or missing parts",
            ui.available_width(),
        ) {
            self.refilter(model);
        }
        ui.add_space(4.0);

        // Let the whole row, including its text, open the detail panel.
        ui.style_mut().interaction.selectable_labels = false;
        let mut resort = false;
        let mut clicked = None;
        let right = egui::Layout::right_to_left(egui::Align::Center);
        TableBuilder::new(ui)
            .id_salt("planner")
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(103.0).clip(true))
            .column(Column::exact(46.0))
            .columns(Column::exact(66.0), 3)
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| resort |= widgets::sort_header(ui, "Relic", Sort::Name, s, d, false));
                h.col(|ui| resort |= widgets::sort_header(ui, "Owned", Sort::Owned, s, d, true));
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Incomplete", Sort::Incomplete, s, d, true);
                })
                .1
                .on_hover_text("Expected platinum per run from parts your incomplete sets are missing");
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Complete", Sort::Complete, s, d, true);
                })
                .1
                .on_hover_text(
                    "Expected platinum per run from parts for one more copy of your complete sets",
                );
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Chance", Sort::Chance, s, d, true);
                })
                .1
                .on_hover_text("Chance that a run gives a part one of your sets needs");
            })
            .body(|body| {
                body.rows(ROW_H, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let r = &self.rows[idx];
                    let g = &model.relics[r.relic];
                    row.set_selected(self.selected == Some(idx));
                    row.col(|ui| {
                        ui.label(&g.title);
                        ui.label(
                            RichText::new(Refinement::ALL[r.refinement].label())
                                .size(12.0)
                                .color(MUTED),
                        );
                        if g.vaulted {
                            ui.label(RichText::new("vaulted").size(11.5).color(BAD));
                        }
                    });
                    let num = |ui: &mut egui::Ui, text: RichText| {
                        ui.with_layout(right, |ui| {
                            ui.label(text.monospace());
                        });
                    };
                    row.col(|ui| num(ui, RichText::new(fmt_num(g.owned[r.refinement]))));
                    row.col(|ui| num(ui, RichText::new(fmt_plat(r.incomplete)).color(ACCENT)));
                    row.col(|ui| num(ui, RichText::new(fmt_plat(r.complete)).color(ACCENT)));
                    row.col(|ui| num(ui, RichText::new(format!("{:.0}%", r.chance))));
                    if row.response().clicked() {
                        clicked = Some(idx);
                    }
                });
            });
        if let Some(i) = clicked {
            self.selected = Some(i);
        }
        if resort {
            self.refilter(model);
        }
    }

    fn details(&self, ui: &mut egui::Ui, row: &Row, model: &Model) {
        let g = &model.relics[row.relic];
        let qi = row.refinement;
        let q = Refinement::ALL[qi];
        widgets::eyebrow(ui, "Run details");
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} Relic", g.title)).font(widgets::display_font(29.0)));
            widgets::chip(ui, q.label(), ACCENT);
            if g.vaulted {
                widgets::chip(ui, "Vaulted", BAD);
            }
        });
        ui.label(RichText::new(format!("{} copies owned", fmt_num(g.owned[qi]))).color(MUTED));
        widgets::metrics(
            ui,
            &[
                ("Useful drop chance", format!("{:.0}%", row.chance), GOOD),
                ("Incomplete sets", fmt_plat(row.incomplete), ACCENT),
                ("Next copies", fmt_plat(row.complete), widgets::TEXT),
            ],
        );
        ui.add_space(10.0);

        let right = egui::Layout::right_to_left(egui::Align::Center);
        widgets::heading(ui, "Drop breakdown");
        let part_width = (ui.available_width() * 0.36).clamp(102.0, 260.0);
        TableBuilder::new(ui)
            .id_salt("planner-drops")
            .striped(true)
            .vscroll(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(part_width).clip(true))
            .columns(Column::exact(54.0), 2)
            .column(Column::remainder().at_least(80.0).clip(true))
            .header(ROW_H, |mut h| {
                h.col(|ui| {
                    ui.label(RichText::new("Part").color(MUTED).strong());
                });
                for label in ["Chance", "Price"] {
                    h.col(|ui| {
                        ui.with_layout(right, |ui| {
                            ui.label(RichText::new(label).color(MUTED).strong());
                        });
                    });
                }
                h.col(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new("Set").color(MUTED).strong());
                });
            })
            .body(|mut body| {
                for d in &g.drops {
                    let needs = self.needs.get(&d.path).map(Vec::as_slice).unwrap_or(&[]);
                    let text = |s: String| {
                        let t = RichText::new(s);
                        if needs.is_empty() { t.color(MUTED) } else { t }
                    };
                    body.row(ROW_H, |mut row| {
                        row.col(|ui| {
                            let name = if d.count > 1 {
                                format!("{} ×{}", d.name, d.count)
                            } else {
                                d.name.clone()
                            };
                            ui.label(text(name));
                        });
                        row.col(|ui| {
                            ui.with_layout(right, |ui| {
                                ui.label(text(format!("{:.1}%", d.chance[qi])).monospace());
                            });
                        });
                        row.col(|ui| {
                            ui.with_layout(right, |ui| {
                                let p = d
                                    .price
                                    .and_then(|p| p.value())
                                    .map(fmt_plat)
                                    .unwrap_or_else(|| "–".into());
                                ui.label(text(p).monospace());
                            });
                        });
                        row.col(|ui| {
                            ui.add_space(12.0);
                            if needs.is_empty() {
                                ui.label(RichText::new("Not needed").color(MUTED));
                            }
                            if let Some((first, need)) = needs.first() {
                                let full = needs
                                    .iter()
                                    .map(|(i, n)| {
                                        format!(
                                            "{} · {}",
                                            model.sets[*i].name,
                                            if *n == Need::Incomplete {
                                                "Missing"
                                            } else {
                                                "Next copy"
                                            }
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                let label = if needs.len() == 1 {
                                    model.sets[*first].name.clone()
                                } else {
                                    format!("{} +{}", model.sets[*first].name, needs.len() - 1)
                                };
                                ui.add(egui::Label::new(label).truncate()).on_hover_text(full);
                                if ui.available_width() > 60.0 {
                                    match need {
                                        Need::Incomplete => widgets::chip(ui, "Missing", ACCENT),
                                        Need::NextCopy => widgets::chip(ui, "Next copy", GOOD),
                                    }
                                }
                            }
                        });
                    });
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::market::PriceBook;

    /// Prints the top of the plan for the saved inventory: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a saved inventory, item data and prices"]
    fn saved_inventory_plan() {
        let cat = Catalog::load(false).unwrap();
        let prices = PriceBook::load(false).ok();
        let raw = crate::api::load_saved().unwrap();
        let inv = crate::inventory::parse(&raw, &cat);
        let model = Model::new(&inv, &cat, prices.as_ref());
        let mut state = State::default();
        state.rebuild(&model);
        println!("rows {}", state.view.len());
        for &i in state.view.iter().take(8) {
            let r = &state.rows[i];
            let g = &model.relics[r.relic];
            println!(
                "{} {} x{}  incomplete {:.1}  complete {:.1}  chance {:.0}%",
                g.title,
                Refinement::ALL[r.refinement].label(),
                g.owned[r.refinement],
                r.incomplete,
                r.complete,
                r.chance
            );
            for d in &g.drops {
                if let Some(n) = state.needs.get(&d.path) {
                    let sets: Vec<String> = n
                        .iter()
                        .map(|(s, k)| {
                            format!(
                                "{}{}",
                                model.sets[*s].name,
                                if *k == Need::NextCopy { " (next)" } else { "" }
                            )
                        })
                        .collect();
                    println!(
                        "    {} {:.1}% {:?} -> {}",
                        d.name,
                        d.chance[r.refinement],
                        d.price.and_then(|p| p.value()),
                        sets.join(", ")
                    );
                }
            }
        }
    }
}
