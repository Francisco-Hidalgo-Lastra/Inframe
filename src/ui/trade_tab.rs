use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};

use super::Shared;
use super::widgets::{self, ACCENT, MUTED, ROW_H, fmt_num, fmt_plat};
use crate::model::Model;

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Count,
    Price,
    Cheapest,
    Volume,
    Total,
    Ducats,
}

pub struct State {
    pub dirty: bool,
    search: String,
    category: Option<&'static str>,
    min_price: f64,
    hide_unpriced: bool,
    sort: Sort,
    descending: bool,
    selected: Option<usize>,
    view: Vec<usize>,
    total: f64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            category: None,
            min_price: 0.0,
            hide_unpriced: false,
            sort: Sort::Total,
            descending: true,
            selected: None,
            view: Vec::new(),
            total: 0.0,
        }
    }
}

impl State {
    fn rebuild(&mut self, model: &Model) {
        self.dirty = false;
        let items = &model.items;
        self.view = (0..items.len())
            .filter(|&i| {
                let it = &items[i];
                let price = it.unit_value();
                it.row.tradable
                    && self.category.is_none_or(|c| c == it.row.category)
                    && widgets::matches(&it.row.name, &self.search)
                    && (!self.hide_unpriced || price.is_some())
                    && price.unwrap_or(0.0) >= self.min_price
            })
            .collect();
        let key = |i: usize| -> f64 {
            let it = &items[i];
            match self.sort {
                Sort::Count => it.row.count as f64,
                Sort::Price => it.unit_value().unwrap_or(-1.0),
                Sort::Cheapest => it.price.and_then(|p| p.sell_min).unwrap_or(-1.0),
                Sort::Volume => it.price.map(|p| p.sold_volume as f64).unwrap_or(-1.0),
                Sort::Total => it.total_value().unwrap_or(-1.0),
                Sort::Ducats => it.ducats.map(|d| d as f64).unwrap_or(-1.0),
                Sort::Name => 0.0,
            }
        };
        self.view.sort_by(|&a, &b| {
            let ord = match self.sort {
                Sort::Name => items[a].row.name.to_lowercase().cmp(&items[b].row.name.to_lowercase()),
                _ => key(a).total_cmp(&key(b)),
            }
            .then_with(|| items[a].row.name.cmp(&items[b].row.name));
            if self.descending { ord.reverse() } else { ord }
        });
        self.total = self.view.iter().filter_map(|&i| items[i].total_value()).sum();
    }

    pub fn show(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let Some(model) = shared.model.as_ref() else { return };
        if self.dirty {
            self.rebuild(model);
        }

        let selected = self.selected.and_then(|i| model.items.get(i)).cloned();
        if let Some(item) = selected {
            egui::Panel::right("trade-detail")
                .resizable(true)
                .default_size(320.0)
                .frame(widgets::side_frame())
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if ui.small_button("✕").on_hover_text("Close").clicked() {
                            self.selected = None;
                        }
                    });
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        widgets::item_details(ui, &item, shared);
                    });
                });
        }

        let Some(model) = shared.model.as_ref() else { return };
        let prices_loading = shared.prices_loading;
        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| {
                self.toolbar(ui, model);
                if model.items.iter().all(|i| i.price.is_none()) {
                    ui.add_space(4.0);
                    let msg = if prices_loading {
                        "Downloading prices from warframe.market…"
                    } else {
                        "No prices loaded. Use ⋯ → Update prices."
                    };
                    ui.label(RichText::new(msg).color(MUTED));
                }
                ui.add_space(6.0);
                self.table(ui, model);
            });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, model: &Model) {
        ui.horizontal(|ui| {
            if widgets::search_box(ui, &mut self.search, "Search tradable items  (Ctrl+F)", 300.0) {
                self.dirty = true;
            }

            let mut cats: Vec<&'static str> = model
                .items
                .iter()
                .filter(|i| i.row.tradable)
                .map(|i| i.row.category)
                .collect();
            cats.sort();
            cats.dedup();
            egui::ComboBox::from_id_salt("trade-cat")
                .selected_text(self.category.unwrap_or("All categories"))
                .width(170.0)
                .show_ui(ui, |ui| {
                    self.dirty |= ui.selectable_value(&mut self.category, None, "All categories").changed();
                    for c in cats {
                        self.dirty |= ui.selectable_value(&mut self.category, Some(c), c).changed();
                    }
                });

            ui.label(RichText::new("Worth at least").color(MUTED));
            self.dirty |= ui
                .add(egui::DragValue::new(&mut self.min_price).range(0.0..=10_000.0).speed(1.0).suffix("p"))
                .changed();
            self.dirty |= ui.checkbox(&mut self.hide_unpriced, "Hide unpriced").changed();
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            widgets::stat(ui, "Items shown", &fmt_num(self.view.len() as u64));
            widgets::stat(ui, "Estimated value", &fmt_plat(self.total));
            ui.label(
                RichText::new("Price is the median sale price from yesterday's trades. When nothing sold, it is the cheapest listing.")
                    .size(12.0)
                    .color(MUTED),
            );
        });
    }

    fn table(&mut self, ui: &mut egui::Ui, model: &Model) {
        let mut resort = false;
        let mut clicked = None;
        let right = egui::Layout::right_to_left(egui::Align::Center);
        TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(Column::exact(50.0))
            .column(Column::exact(70.0))
            .column(Column::exact(80.0))
            .column(Column::exact(80.0))
            .column(Column::exact(80.0))
            .column(Column::exact(70.0))
            .column(Column::exact(96.0))
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| resort |= widgets::sort_header(ui, "Item", Sort::Name, s, d, false));
                h.col(|ui| {
                    ui.label(RichText::new("Rank").color(MUTED).strong());
                });
                h.col(|ui| resort |= widgets::sort_header(ui, "Qty", Sort::Count, s, d, true));
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Price", Sort::Price, s, d, true);
                })
                .1
                .on_hover_text("Median sale price yesterday, per item");
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Cheapest", Sort::Cheapest, s, d, false);
                })
                .1
                .on_hover_text("Lowest listing seen yesterday");
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Sold/day", Sort::Volume, s, d, true);
                })
                .1
                .on_hover_text("How many sold yesterday. Low numbers mean slow sales.");
                h.col(|ui| resort |= widgets::sort_header(ui, "Ducats", Sort::Ducats, s, d, true));
                h.col(|ui| resort |= widgets::sort_header(ui, "Total", Sort::Total, s, d, true));
            })
            .body(|body| {
                body.rows(ROW_H, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let it = &model.items[idx];
                    row.set_selected(self.selected == Some(idx));
                    row.col(|ui| {
                        ui.label(&it.row.name);
                        ui.label(RichText::new(it.row.category).size(12.0).color(MUTED));
                    });
                    row.col(|ui| {
                        if let Some(r) = it.row.rank {
                            ui.label(RichText::new(r.to_string()).monospace());
                        }
                    });
                    let num = |ui: &mut egui::Ui, text: String, strong: bool| {
                        ui.with_layout(right, |ui| {
                            let t = RichText::new(text).monospace();
                            ui.label(if strong { t.color(ACCENT) } else { t });
                        });
                    };
                    row.col(|ui| num(ui, fmt_num(it.row.count), false));
                    row.col(|ui| num(ui, it.unit_value().map(fmt_plat).unwrap_or_default(), false));
                    row.col(|ui| num(ui, it.price.and_then(|p| p.sell_min).map(fmt_plat).unwrap_or_default(), false));
                    row.col(|ui| num(ui, it.price.filter(|p| p.sold_median.is_some()).map(|p| fmt_num(p.sold_volume)).unwrap_or_default(), false));
                    row.col(|ui| num(ui, it.ducats.map(fmt_num).unwrap_or_default(), false));
                    row.col(|ui| num(ui, it.total_value().map(fmt_plat).unwrap_or_else(|| "–".into()), true));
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
