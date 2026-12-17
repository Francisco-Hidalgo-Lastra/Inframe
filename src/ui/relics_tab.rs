//! Owned relics with their run value, and how much each helps finish the
//! prime sets you started.

use ahash::AHashMap;
use eframe::egui::{self, Color32, Margin, RichText};
use egui_extras::{Column, TableBuilder};

use super::Shared;
use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, RAISED, ROW_H, SearchQuery, fmt_num, fmt_plat};
use crate::catalog::Refinement;
use crate::market;
use crate::model::{Model, RelicGroup};

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Owned,
    Value,
    Sets,
    Price,
}

/// Why a set wants a part.
#[derive(Clone, Copy, PartialEq)]
enum Need {
    /// Missing from a set with nothing complete.
    Incomplete,
    /// Missing for one more copy of a set already complete.
    NextCopy,
}

/// What one run of a relic at one refinement gives toward your sets.
#[derive(Clone, Copy, Default)]
struct Plan {
    /// Expected platinum of missing parts for incomplete sets.
    incomplete: f64,
    /// Expected platinum of missing parts for the next copy of complete sets.
    complete: f64,
    /// Chance in percent that a run gives any wanted part.
    chance: f64,
}

impl Plan {
    fn total(&self) -> f64 {
        self.incomplete + self.complete
    }
}

pub struct State {
    pub dirty: bool,
    search: String,
    era: Option<String>,
    hide_vaulted: bool,
    only_needed: bool,
    sort: Sort,
    descending: bool,
    /// Part path to the sets that want it, as (index into `model.sets`, need).
    needs: AHashMap<String, Vec<(usize, Need)>>,
    /// Per relic, in `model.relics` order, the plan for each refinement.
    plans: Vec<[Plan; 4]>,
    /// Cached sorted list of eras present in `model.relics`.
    eras: Vec<String>,
    /// Index into `model.relics`.
    selected: Option<usize>,
    inspecting: bool,
    /// The refinement whose chances the detail panel shows, when the
    /// player picked one. Otherwise it shows the best one they own.
    refinement: Option<usize>,
    view: Vec<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            era: None,
            hide_vaulted: false,
            only_needed: false,
            sort: Sort::Value,
            descending: true,
            needs: AHashMap::new(),
            plans: Vec::new(),
            eras: Vec::new(),
            selected: None,
            inspecting: false,
            refinement: None,
            view: Vec::new(),
        }
    }
}

/// Search matches the relic name or any item it drops.
fn relic_matches(g: &RelicGroup, query: &SearchQuery) -> bool {
    query.is_empty()
        || query.matches_multi(&[&g.title, "relic"])
        || g.drops.iter().any(|d| query.matches(&d.name))
}

fn era_order(era: &str) -> usize {
    ["Lith", "Meso", "Neo", "Axi", "Requiem", "Vanguard"]
        .iter()
        .position(|e| *e == era)
        .unwrap_or(9)
}

/// Index into `Refinement::ALL` of the best refinement the player owns.
fn best_owned(g: &RelicGroup) -> usize {
    (0..4).rev().find(|&i| g.owned[i] > 0).unwrap_or(0)
}

impl State {
    fn plan(&self, relic: usize, g: &RelicGroup) -> Plan {
        self.plans.get(relic).map(|p| p[best_owned(g)]).unwrap_or_default()
    }

    /// Works out which parts your sets miss and what each relic run is
    /// worth toward them, then rebuilds the list.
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

        self.plans = model
            .relics
            .iter()
            .map(|g| {
                let mut plans = [Plan::default(); 4];
                for (qi, plan) in plans.iter_mut().enumerate() {
                    for d in &g.drops {
                        let Some(needs) = self.needs.get(&d.path) else {
                            continue;
                        };
                        let chance = d.chance[qi] / 100.0;
                        let value = d.price.and_then(|p| p.value()).unwrap_or(0.0) * d.count as f64;
                        plan.chance += d.chance[qi];
                        if needs.iter().any(|(_, n)| *n == Need::Incomplete) {
                            plan.incomplete += chance * value;
                        }
                        if needs.iter().any(|(_, n)| *n == Need::NextCopy) {
                            plan.complete += chance * value;
                        }
                    }
                }
                plans
            })
            .collect();
        self.eras.clear();
        for g in &model.relics {
            if !self.eras.iter().any(|e| e == &g.era) {
                self.eras.push(g.era.clone());
            }
        }
        self.eras.sort_unstable_by_key(|e| era_order(e));
        self.refilter(model);
    }

    fn refilter(&mut self, model: &Model) {
        let relics = &model.relics;
        let query = SearchQuery::new(&self.search);
        let mut view: Vec<usize> = (0..relics.len())
            .filter(|&i| {
                let g = &relics[i];
                self.era.as_ref().is_none_or(|e| *e == g.era)
                    && (!self.hide_vaulted || !g.vaulted)
                    && (!self.only_needed || self.plan(i, g).chance > 0.0)
                    && relic_matches(g, &query)
            })
            .collect();
        view.sort_unstable_by(|&ia, &ib| {
            let (a, b) = (&relics[ia], &relics[ib]);
            let by_name = era_order(&a.era)
                .cmp(&era_order(&b.era))
                .then_with(|| a.title.cmp(&b.title));
            let ord = match self.sort {
                Sort::Name => by_name,
                Sort::Owned => a.total_owned().cmp(&b.total_owned()).then(by_name),
                Sort::Value => a.best_owned_ev().total_cmp(&b.best_owned_ev()).then(by_name),
                Sort::Sets => self
                    .plan(ia, a)
                    .total()
                    .total_cmp(&self.plan(ib, b).total())
                    .then(by_name),
                Sort::Price => {
                    let p = |g: &RelicGroup| g.intact_price().unwrap_or(-1.0);
                    p(a).total_cmp(&p(b)).then(by_name)
                }
            };
            if self.descending { ord.reverse() } else { ord }
        });
        self.view = view;
        if self.selected.is_none_or(|s| !self.view.contains(&s)) {
            self.selected = self.view.first().copied();
            self.refinement = None;
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let Some(model) = shared.model.as_ref() else {
            return;
        };
        if self.dirty {
            self.rebuild(model);
        }

        let compact = ui.available_width() < 880.0;
        if compact && (!self.inspecting || self.selected.is_none()) {
            widgets::workspace(ui, 680.0, |ui| self.list(ui, model));
            return;
        }
        if !compact {
            egui::Panel::left("relic-list")
                .resizable(true)
                .default_size(450.0)
                .size_range(365.0..=(ui.available_width() - 490.0).clamp(365.0, 550.0))
                .frame(widgets::side_frame())
                .show(ui, |ui| self.list(ui, model));
        }

        widgets::workspace(ui, 860.0, |ui| match self.selected {
            Some(i) if i < model.relics.len() => {
                if compact && ui.button("‹  Owned relics").clicked() {
                    self.inspecting = false;
                }
                egui::ScrollArea::vertical().show(ui, |ui| self.details(ui, i, model));
            }
            _ => {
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
            self.refilter(model);
        }
        let mut refilter = false;
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("relic-era")
                .selected_text(self.era.as_deref().unwrap_or("All eras"))
                .show_ui(ui, |ui| {
                    refilter |= ui.selectable_value(&mut self.era, None, "All eras").changed();
                    for e in &self.eras {
                        refilter |= ui
                            .selectable_value(&mut self.era, Some(e.clone()), e.as_str())
                            .changed();
                    }
                });
            refilter |= ui.checkbox(&mut self.hide_vaulted, "Hide vaulted").changed();
            refilter |= ui
                .checkbox(&mut self.only_needed, "Drops parts my sets need")
                .on_hover_text("Only relics that can drop a part one of your prime sets is missing")
                .changed();
        });
        ui.add_space(4.0);

        // Let the whole row, including its text, open the detail panel.
        ui.style_mut().interaction.selectable_labels = false;
        let mut clicked = None;
        let right = egui::Layout::right_to_left(egui::Align::Center);
        TableBuilder::new(ui)
            .id_salt("relics")
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(80.0).clip(true))
            .column(Column::exact(53.0))
            .columns(Column::exact(48.0), 3)
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| refilter |= widgets::sort_header(ui, "Relic", Sort::Name, s, d, false));
                h.col(|ui| refilter |= widgets::sort_header(ui, "Owned", Sort::Owned, s, d, true));
                h.col(|ui| {
                    refilter |= widgets::sort_header(ui, "Value", Sort::Value, s, d, true);
                })
                .1
                .on_hover_text("Average platinum value of one run, for the best refinement you own");
                h.col(|ui| {
                    refilter |= widgets::sort_header(ui, "Sets", Sort::Sets, s, d, true);
                })
                .1
                .on_hover_text(
                    "Expected platinum per run from parts your prime sets are missing, \
                     for the best refinement you own",
                );
                h.col(|ui| {
                    refilter |= widgets::sort_header(ui, "Price", Sort::Price, s, d, true);
                })
                .1
                .on_hover_text("What one intact relic sells for on warframe.market");
            })
            .body(|body| {
                body.rows(ROW_H, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let g = &model.relics[idx];
                    let plan = self.plan(idx, g);
                    row.set_selected(self.selected == Some(idx));
                    row.col(|ui| {
                        ui.label(&g.title);
                        if g.vaulted {
                            ui.label(RichText::new("vaulted").size(11.5).color(BAD));
                        }
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            ui.label(RichText::new(fmt_num(g.total_owned())).monospace())
                                .on_hover_ui(|ui| {
                                    for (q, n) in Refinement::ALL.iter().zip(g.owned) {
                                        if n > 0 {
                                            ui.label(format!("{n} {}", q.label()));
                                        }
                                    }
                                });
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            ui.label(
                                RichText::new(fmt_plat(g.best_owned_ev()))
                                    .monospace()
                                    .color(ACCENT),
                            );
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
                            if plan.chance > 0.0 {
                                ui.label(RichText::new(fmt_plat(plan.total())).monospace().color(GOOD))
                                    .on_hover_ui(|ui| {
                                        ui.label(format!(
                                            "Incomplete sets {}\nNext copies {}\n{:.0}% chance of a part your sets need",
                                            fmt_plat(plan.incomplete),
                                            fmt_plat(plan.complete),
                                            plan.chance
                                        ));
                                    });
                            } else {
                                ui.label(RichText::new("–").monospace().color(MUTED));
                            }
                        });
                    });
                    row.col(|ui| {
                        ui.with_layout(right, |ui| {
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
            self.inspecting = true;
            if self.selected != Some(i) {
                self.selected = Some(i);
                self.refinement = None;
            }
        }
        if refilter {
            self.refilter(model);
        }
    }

    fn details(&mut self, ui: &mut egui::Ui, relic: usize, model: &Model) {
        let g = &model.relics[relic];
        let plans = self.plans.get(relic).copied().unwrap_or_default();
        let qi = self.refinement.unwrap_or_else(|| best_owned(g));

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
        // Clicking a card shows its chances below.
        widgets::eyebrow(ui, "Value per run, by refinement");
        let mut picked = None;
        // Two cards a row when the panel is narrow.
        let per_row = if ui.available_width() < 500.0 { 2 } else { 4 };
        for (r, chunk) in [0usize, 1, 2, 3].chunks(per_row).enumerate() {
            if r > 0 {
                ui.add_space(ui.spacing().item_spacing.x);
            }
            ui.columns(per_row, |cols| {
                for (ui, &i) in cols.iter_mut().zip(chunk) {
                    if refinement_card(ui, g, i, i == qi, &plans[i]) {
                        picked = Some(i);
                    }
                }
            });
        }
        if let Some(i) = picked {
            self.refinement = Some(i);
        }

        let plan = plans[qi];
        if plan.chance > 0.0 {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let part = |ui: &mut egui::Ui, text: String, color: Color32| {
                    ui.label(RichText::new(text).color(color));
                };
                part(ui, format!("{:.0}%", plan.chance), GOOD);
                part(ui, " chance per run of a part your sets need. ".into(), MUTED);
                part(ui, fmt_plat(plan.incomplete), ACCENT);
                part(ui, " for incomplete sets, ".into(), MUTED);
                part(ui, fmt_plat(plan.complete), widgets::TEXT);
                part(ui, " for next copies.".into(), MUTED);
            });
        }

        ui.add_space(14.0);
        widgets::heading(ui, "Reward pool");
        let right = egui::Layout::right_to_left(egui::Align::Center);
        // A narrow panel drops the rarity column and colors item names instead.
        let wide = ui.available_width() >= 610.0;
        let item_width = (ui.available_width() * 0.32).clamp(100.0, 240.0);
        let mut table = TableBuilder::new(ui)
            .id_salt("drops")
            .striped(true)
            .vscroll(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(item_width).clip(true));
        if wide {
            table = table.column(Column::exact(75.0));
        }
        table
            .columns(Column::exact(52.0), 3)
            .column(Column::remainder().at_least(70.0).clip(true))
            .header(ROW_H, |mut h| {
                h.col(|ui| {
                    ui.label(RichText::new("Item").color(MUTED).strong());
                });
                if wide {
                    h.col(|ui| {
                        ui.label(RichText::new("Rarity").color(MUTED).strong());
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
                    Refinement::ALL[qi].label().to_lowercase()
                ));
                for label in ["Price", "Owned"] {
                    h.col(|ui| {
                        ui.with_layout(right, |ui| {
                            ui.label(RichText::new(label).color(MUTED).strong());
                        });
                    });
                }
                h.col(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new("Needed by").color(MUTED).strong());
                })
                .1
                .on_hover_text("The prime sets of yours that miss this part");
            })
            .body(|mut body| {
                for d in &g.drops {
                    let needs = self.needs.get(&d.path).map(Vec::as_slice).unwrap_or(&[]);
                    body.row(ROW_H, |mut row| {
                        row.col(|ui| {
                            let name = if d.count > 1 {
                                format!("{} ×{}", d.name, d.count)
                            } else {
                                d.name.clone()
                            };
                            if wide {
                                ui.add(egui::Label::new(name).truncate());
                            } else {
                                ui.add(egui::Label::new(RichText::new(&name).color(widgets::rarity_color(d.rarity))).truncate())
                                    .on_hover_text(format!("{name} · {}", d.rarity.label()));
                            }
                        });
                        if wide {
                            row.col(|ui| {
                                widgets::chip(ui, d.rarity.label(), widgets::rarity_color(d.rarity));
                            });
                        }
                        row.col(|ui| {
                            ui.with_layout(right, |ui| {
                                ui.label(RichText::new(format!("{:.1}%", d.chance[qi])).monospace());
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
                        row.col(|ui| {
                            ui.add_space(12.0);
                            needed_by(ui, needs, model);
                        });
                    });
                }
            });
    }
}

/// One refinement's card: what you own and what a run is worth. Returns
/// whether it was clicked.
fn refinement_card(ui: &mut egui::Ui, g: &RelicGroup, i: usize, shown: bool, plan: &Plan) -> bool {
    let q = Refinement::ALL[i];
    let owned = g.owned[i] > 0;
    let stroke = if shown {
        egui::Stroke::new(1.5, ACCENT)
    } else {
        egui::Stroke::new(1.0, widgets::LINE)
    };
    let card = egui::Frame::new()
        .fill(if shown { ACCENT.linear_multiply(0.08) } else { RAISED })
        .stroke(stroke)
        .corner_radius(8.0)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(q.label()).size(13.5).color(if owned { ACCENT } else { MUTED }));
            ui.label(
                RichText::new(format!("{} owned", g.owned[i]))
                    .size(12.0)
                    .color(MUTED),
            );
            ui.label(RichText::new(fmt_plat(g.ev[i])).font(widgets::display_font(23.0)))
                .on_hover_text("Average platinum value of one run");
            ui.label(
                RichText::new(format!("{} for sets", fmt_plat(plan.total())))
                    .size(12.0)
                    .color(if plan.chance > 0.0 { GOOD } else { MUTED }),
            )
            .on_hover_text("Expected platinum per run from parts your prime sets are missing");
        });
    let response = card
        .response
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Show the drop chances of this refinement");
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, shown, q.label()));
    response.clicked()
}

/// The sets that want a part: the first by name, a count of the rest, and
/// a chip saying whether it finishes a set or makes another copy.
fn needed_by(ui: &mut egui::Ui, needs: &[(usize, Need)], model: &Model) {
    let Some((first, need)) = needs.first() else {
        ui.label(RichText::new("–").color(MUTED));
        return;
    };
    let label = if needs.len() == 1 {
        model.sets[*first].name.clone()
    } else {
        format!("{} +{}", model.sets[*first].name, needs.len() - 1)
    };
    ui.add(egui::Label::new(label).truncate()).on_hover_ui(|ui| {
        for &(i, n) in needs {
            ui.label(format!(
                "{} · {}",
                model.sets[i].name,
                if n == Need::Incomplete {
                    "Missing"
                } else {
                    "Next copy"
                }
            ));
        }
    });
    if ui.available_width() > 60.0 {
        match need {
            Need::Incomplete => widgets::chip(ui, "Missing", ACCENT),
            Need::NextCopy => widgets::chip(ui, "Next copy", GOOD),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::market::PriceBook;

    /// Prints the relics that help your sets most, for the saved inventory:
    /// `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a saved inventory, item data and prices"]
    fn saved_inventory_plan() {
        let cat = Catalog::load(false).unwrap();
        let prices = PriceBook::load(false).ok();
        let raw = crate::api::load_saved_bytes().unwrap();
        let inv = crate::inventory::parse_bytes(&raw, &cat).unwrap();
        let model = Model::new(&inv, &cat, prices.as_ref());
        let mut state = State {
            only_needed: true,
            sort: Sort::Sets,
            ..Default::default()
        };
        state.rebuild(&model);
        println!("relics {}", state.view.len());
        for &i in state.view.iter().take(8) {
            let g = &model.relics[i];
            let q = best_owned(g);
            let plan = state.plans[i][q];
            println!(
                "{} {} x{}  incomplete {:.1}  complete {:.1}  chance {:.0}%",
                g.title,
                Refinement::ALL[q].label(),
                g.owned[q],
                plan.incomplete,
                plan.complete,
                plan.chance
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
                        d.chance[q],
                        d.price.and_then(|p| p.value()),
                        sets.join(", ")
                    );
                }
            }
        }
    }
}
