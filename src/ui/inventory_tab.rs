use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};

use super::Shared;
use super::widgets::{self, ACCENT, MUTED, ROW_H, fmt_num, fmt_plat};
use crate::model::{Item, Model};

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Count,
    Price,
    Total,
}

pub struct State {
    pub dirty: bool,
    search: String,
    category: Option<&'static str>,
    tradable_only: bool,
    sort: Sort,
    descending: bool,
    /// Index into `model.items`.
    selected: Option<usize>,
    view: Vec<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            category: None,
            tradable_only: false,
            sort: Sort::Name,
            descending: false,
            selected: None,
            view: Vec::new(),
        }
    }
}

/// Prices only mean something for items you can sell.
fn price(it: &Item) -> Option<f64> {
    it.unit_value().filter(|_| it.row.tradable)
}

fn total(it: &Item) -> Option<f64> {
    it.total_value().filter(|_| it.row.tradable)
}

impl State {
    fn rebuild(&mut self, model: &Model) {
        self.dirty = false;
        let items = &model.items;
        self.view = (0..items.len())
            .filter(|&i| {
                let r = &items[i].row;
                (!self.tradable_only || r.tradable)
                    && self.category.is_none_or(|c| c == r.category)
                    && widgets::matches(&r.name, &self.search)
            })
            .collect();
        self.view.sort_by(|&a, &b| {
            let (a, b) = (&items[a], &items[b]);
            let ord = match self.sort {
                Sort::Name => a.row.name.to_lowercase().cmp(&b.row.name.to_lowercase()),
                Sort::Count => a.row.count.cmp(&b.row.count),
                Sort::Price => price(a).unwrap_or(-1.0).total_cmp(&price(b).unwrap_or(-1.0)),
                Sort::Total => total(a).unwrap_or(-1.0).total_cmp(&total(b).unwrap_or(-1.0)),
            }
            .then_with(|| a.row.name.cmp(&b.row.name));
            if self.descending { ord.reverse() } else { ord }
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let Some(model) = shared.model.as_ref() else { return };
        if self.dirty {
            self.rebuild(model);
        }

        egui::Panel::left("inv-cats")
            .resizable(false)
            .exact_size(210.0)
            .frame(widgets::side_frame())
            .show(ui, |ui| self.categories(ui, model));

        let selected = self.selected.and_then(|i| model.items.get(i)).cloned();
        if let Some(item) = selected {
            egui::Panel::right("inv-detail")
                .resizable(true)
                .default_size(320.0)
                .frame(widgets::side_frame())
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("✕").on_hover_text("Close").clicked() {
                                self.selected = None;
                            }
                        });
                    });
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        widgets::item_details(ui, &item, shared);
                    });
                });
        }

        let Some(model) = shared.model.as_ref() else { return };
        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if widgets::search_box(ui, &mut self.search, "Search your inventory  (Ctrl+F)", 360.0) {
                        self.dirty = true;
                    }
                    ui.label(RichText::new(format!("{} items", fmt_num(self.view.len() as u64))).color(MUTED));
                });
                ui.add_space(6.0);
                self.table(ui, model);
            });
    }

    fn categories(&mut self, ui: &mut egui::Ui, model: &Model) {
        if ui
            .checkbox(&mut self.tradable_only, "Only tradable items")
            .changed()
        {
            self.dirty = true;
        }
        ui.add_space(6.0);
        ui.separator();
        let mut counts: Vec<(&'static str, usize)> = Vec::new();
        for it in &model.items {
            if self.tradable_only && !it.row.tradable {
                continue;
            }
            match counts.iter_mut().find(|(c, _)| *c == it.row.category) {
                Some((_, n)) => *n += 1,
                None => counts.push((it.row.category, 1)),
            }
        }
        counts.sort();
        let total = counts.iter().map(|(_, n)| n).sum();
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut entry = |ui: &mut egui::Ui, cat: Option<&'static str>, label: &str, n: usize| {
                let active = self.category == cat;
                let resp = ui.add_sized(
                    [ui.available_width(), 26.0],
                    egui::Button::selectable(active, "").frame_when_inactive(false),
                );
                let rect = resp.rect.shrink2(egui::vec2(8.0, 0.0));
                let color = if active { ACCENT } else { widgets::TEXT };
                ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.5), color);
                ui.painter().text(rect.right_center(), egui::Align2::RIGHT_CENTER, n.to_string(), egui::FontId::monospace(13.0), MUTED);
                if resp.clicked() {
                    self.category = cat;
                    self.dirty = true;
                }
            };
            entry(ui, None, "All items", total);
            for (c, n) in counts {
                entry(ui, Some(c), c, n);
            }
        });
    }

    fn table(&mut self, ui: &mut egui::Ui, model: &Model) {
        let mut resort = false;
        let mut clicked = None;
        TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(220.0).clip(true))
            .columns(Column::exact(80.0), 3)
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| resort |= widgets::sort_header(ui, "Name", Sort::Name, s, d, false));
                h.col(|ui| resort |= widgets::sort_header(ui, "Qty", Sort::Count, s, d, true));
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Price", Sort::Price, s, d, true);
                })
                .1
                .on_hover_text("Median sale price yesterday on warframe.market, per item. When nothing sold, the cheapest listing.");
                h.col(|ui| resort |= widgets::sort_header(ui, "Total", Sort::Total, s, d, true));
            })
            .body(|body| {
                body.rows(ROW_H, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let it = &model.items[idx];
                    row.set_selected(self.selected == Some(idx));
                    row.col(|ui| {
                        ui.label(&it.row.name);
                        if let Some(r) = it.row.rank.filter(|&r| r > 0) {
                            ui.label(RichText::new(format!("rank {r}")).size(12.0).color(MUTED));
                        }
                    });
                    let num = |ui: &mut egui::Ui, text: RichText| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(text.monospace());
                        });
                    };
                    row.col(|ui| num(ui, RichText::new(fmt_num(it.row.count))));
                    row.col(|ui| num(ui, RichText::new(price(it).map(fmt_plat).unwrap_or_default())));
                    row.col(|ui| num(ui, RichText::new(total(it).map(fmt_plat).unwrap_or_default()).color(ACCENT)));
                    if row.response().clicked() {
                        clicked = Some(idx);
                    }
                });
            });
        if let Some(i) = clicked {
            self.selected = if self.selected == Some(i) { None } else { Some(i) };
        }
        if resort {
            self.dirty = true;
        }
    }
}
