use std::collections::HashMap;

use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};

use super::widgets::{self, ACCENT, MUTED, ROW_H, fmt_num, fmt_plat};
use super::{Shared, art};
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
    /// Keep one copy of each mod, and enough arcanes for one at max rank, out of the list.
    spares_only: bool,
    sort: Sort,
    descending: bool,
    /// Index into `model.items`.
    selected: Option<usize>,
    view: Vec<usize>,
    /// Quantity shown for each entry of `model.items`, after `spares_only`.
    qty: Vec<u64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            category: None,
            tradable_only: false,
            spares_only: false,
            sort: Sort::Name,
            descending: false,
            selected: None,
            view: Vec::new(),
            qty: Vec::new(),
        }
    }
}

/// Prices only mean something for items you can sell.
fn price(it: &Item) -> Option<f64> {
    it.unit_value().filter(|_| it.row.tradable)
}

fn total(it: &Item, qty: u64) -> Option<f64> {
    price(it).map(|p| p * qty as f64)
}

/// Copies of an arcane that make one at `rank`: 1, 3, 6, 10, 15, 21.
fn arcane_copies(rank: u64) -> u64 {
    (rank + 1) * (rank + 2) / 2
}

/// Each item's quantity after `spares_only`, which holds back one copy of every mod,
/// from the highest ranked stack, and enough copies of every arcane for one at max rank.
fn quantities(items: &[Item], spares_only: bool) -> Vec<u64> {
    let mut qty: Vec<u64> = items.iter().map(|it| it.row.count).collect();
    if !spares_only {
        return qty;
    }
    // Rivens share a path, so the name (which names the weapon) is part of the key.
    let mut groups: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        if matches!(it.row.category, "Mods" | "Arcanes") {
            groups.entry((&it.row.path, &it.row.name)).or_default().push(i);
        }
    }
    for mut stacks in groups.into_values() {
        stacks.sort_by_key(|&i| std::cmp::Reverse(items[i].row.rank));
        let first = &items[stacks[0]].row;
        if first.category == "Mods" {
            qty[stacks[0]] -= 1;
            continue;
        }
        // Hold back whole copies from the highest ranks down while they still fit.
        let mut need = arcane_copies(first.max_rank.unwrap_or(5));
        for &i in &stacks {
            let c = arcane_copies(items[i].row.rank.unwrap_or(0));
            let k = qty[i].min(need / c);
            qty[i] -= k;
            need -= k * c;
        }
        // Whatever is still missing comes from the smallest copy that covers it.
        if need > 0
            && let Some(&i) = stacks
                .iter()
                .filter(|&&i| qty[i] > 0)
                .min_by_key(|&&i| items[i].row.rank)
        {
            qty[i] -= 1;
        }
    }
    qty
}

impl State {
    fn rebuild(&mut self, model: &Model) {
        self.dirty = false;
        let items = &model.items;
        self.qty = quantities(items, self.spares_only);
        self.view = (0..items.len())
            .filter(|&i| {
                let r = &items[i].row;
                self.qty[i] > 0
                    && (!self.tradable_only || r.tradable)
                    && self.category.is_none_or(|c| c == r.category)
                    && widgets::matches(&r.name, &self.search)
            })
            .collect();
        let qty = &self.qty;
        self.view.sort_by(|&ai, &bi| {
            let (a, b) = (&items[ai], &items[bi]);
            let ord = match self.sort {
                Sort::Name => a.row.name.to_lowercase().cmp(&b.row.name.to_lowercase()),
                Sort::Count => qty[ai].cmp(&qty[bi]),
                Sort::Price => price(a).unwrap_or(-1.0).total_cmp(&price(b).unwrap_or(-1.0)),
                Sort::Total => total(a, qty[ai])
                    .unwrap_or(-1.0)
                    .total_cmp(&total(b, qty[bi]).unwrap_or(-1.0)),
            }
            .then_with(|| a.row.name.cmp(&b.row.name));
            if self.descending { ord.reverse() } else { ord }
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let Some(model) = shared.model.as_ref() else {
            return;
        };
        if self.dirty {
            self.rebuild(model);
        }

        let compact = self.selected.is_some() && ui.available_width() < 1160.0;
        if !compact {
            egui::Panel::left("inv-cats")
                .resizable(false)
                .exact_size(218.0)
                .frame(widgets::side_frame())
                .show(ui, |ui| {
                    widgets::heading(ui, "Categories");
                    self.categories(ui, model);
                });
        }
        let selected = self.selected.and_then(|i| model.items.get(i)).cloned();
        if let Some(item) = selected {
            egui::Panel::right("inv-detail")
                .resizable(true)
                .default_size(285.0)
                .size_range(225.0..=375.0)
                .frame(widgets::side_frame())
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        widgets::eyebrow(ui, "Item details");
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

        let Some(model) = shared.model.as_ref() else {
            return;
        };
        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.category.unwrap_or("All items"))
                            .font(widgets::display_font(23.0)),
                    );
                    widgets::chip(ui, &fmt_num(self.view.len() as u64), MUTED);
                    if compact {
                        ui.menu_button("Filters", |ui| {
                            ui.set_min_width(175.0);
                            self.categories(ui, model);
                        });
                    }
                });
                self.dirty |= widgets::search_box(
                    ui,
                    &mut self.search,
                    "Search inventory",
                    ui.available_width().min(480.0),
                );
                ui.add_space(4.0);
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
        if ui
            .checkbox(&mut self.spares_only, "Only spare mods")
            .on_hover_text(
                "Leaves out one copy of each mod, the highest ranked one, \
                 and enough copies of each arcane to make one at max rank.",
            )
            .changed()
        {
            self.dirty = true;
        }
        ui.add_space(6.0);
        ui.separator();
        let mut counts: Vec<(&'static str, usize)> = Vec::new();
        let qty = quantities(&model.items, self.spares_only);
        for (it, &q) in model.items.iter().zip(&qty) {
            if q == 0 || self.tradable_only && !it.row.tradable {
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
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        true,
                        active,
                        format!("{label}, {n} entries"),
                    )
                });
                let rect = resp.rect.shrink2(egui::vec2(8.0, 0.0));
                let (glyph, tint) = category_icon(cat.unwrap_or("All items"));
                art::icon(
                    ui.painter(),
                    rect.left_center() + egui::vec2(8.0, 0.0),
                    13.0,
                    glyph,
                    if active { ACCENT } else { tint },
                );
                let color = if active { ACCENT } else { widgets::TEXT };
                ui.painter().text(
                    rect.left_center() + egui::vec2(23.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    label,
                    egui::FontId::proportional(14.5),
                    color,
                );
                ui.painter().text(
                    rect.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    fmt_num(n as u64),
                    egui::FontId::monospace(11.5),
                    MUTED,
                );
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
        if self.view.is_empty() {
            ui.add_space(18.0);
            ui.label(RichText::new("No items match your filters.").color(MUTED));
            return;
        }
        let wide = ui.available_width() >= 680.0;
        // Let the whole row, including its text, open the detail panel.
        ui.style_mut().interaction.selectable_labels = false;
        let mut resort = false;
        let mut clicked = None;
        let table = TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(115.0).clip(true));
        let table = if wide {
            table.column(Column::exact(145.0))
        } else {
            table
        };
        table.columns(Column::exact(if wide { 85.0 } else { 54.0 }), 3)
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| resort |= widgets::sort_header(ui, "Name", Sort::Name, s, d, false));
                if wide { h.col(|ui| widgets::eyebrow(ui, "Category")); }
                h.col(|ui| resort |= widgets::sort_header(ui, "Qty", Sort::Count, s, d, true));
                h.col(|ui| {
                    resort |= widgets::sort_header(ui, "Price", Sort::Price, s, d, true);
                })
                .1
                .on_hover_text("Median sale price on warframe.market, per item, from the last day with sales in the past two weeks.");
                h.col(|ui| resort |= widgets::sort_header(ui, "Total", Sort::Total, s, d, true));
            })
            .body(|body| {
                body.rows(38.0, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let it = &model.items[idx];
                    row.set_selected(self.selected == Some(idx));
                    row.col(|ui| {
                        let (glyph, color) = category_icon(it.row.category);
                        let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 5.0, color.linear_multiply(0.11));
                        art::icon(ui.painter(), r.center(), 16.0, glyph, color);
                        ui.add(egui::Label::new(&it.row.name).truncate()).on_hover_text(&it.row.name);
                        if let Some(r) = it.row.rank.filter(|&r| r > 0) {
                            ui.label(RichText::new(format!("rank {r}")).size(12.0).color(MUTED));
                        }
                    });
                    if wide { row.col(|ui| { ui.label(RichText::new(it.row.category).size(13.0).color(MUTED)); }); }
                    let num = |ui: &mut egui::Ui, text: RichText| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(text.monospace());
                        });
                    };
                    let qty = self.qty[idx];
                    row.col(|ui| num(ui, RichText::new(fmt_num(qty))));
                    row.col(|ui| num(ui, RichText::new(price(it).map(fmt_plat).unwrap_or_else(|| "–".into()))));
                    row.col(|ui| num(ui, RichText::new(total(it, qty).map(fmt_plat).unwrap_or_else(|| "–".into())).color(ACCENT)));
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

fn category_icon(category: &str) -> (art::Icon, egui::Color32) {
    use art::Icon;
    match category {
        "All items" => (Icon::Grid, ACCENT),
        "Relics" | "Ayatan" | "Arcanes" => (Icon::Relic, widgets::GOOD),
        "Mods" | "Blueprints" | "Cosmetics" => (Icon::Layers, ACCENT),
        "Melee" | "Primary" | "Secondary" | "Arch-guns" | "Companion weapons" => {
            (Icon::Bolt, widgets::COMMON)
        }
        "Warframes" | "Companions" | "Necramechs" => (Icon::Brand, widgets::RARE),
        "Prime parts" => (Icon::Layers, widgets::RARE),
        _ => (Icon::Box, widgets::UNCOMMON),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Row;

    fn item(category: &'static str, rank: u64, count: u64) -> Item {
        Item {
            row: Row {
                name: "X".into(),
                category,
                count,
                rank: Some(rank),
                max_rank: Some(5),
                tradable: true,
                path: "/X".into(),
            },
            price: None,
            ducats: None,
            market: None,
        }
    }

    #[test]
    fn spares_hold_back_one_mod_and_a_max_rank_arcane() {
        let mods = [item("Mods", 0, 2), item("Mods", 10, 1)];
        assert_eq!(quantities(&mods, true), [2, 0]);

        // 30 rank 0 copies: 21 make one rank 5.
        assert_eq!(quantities(&[item("Arcanes", 0, 30)], true), [9]);
        // Rank 3 (10) + rank 3 (10) + 1 copy = 21.
        let a = [item("Arcanes", 3, 2), item("Arcanes", 0, 4)];
        assert_eq!(quantities(&a, true), [0, 3]);
        // Rank 4 (15) + rank 2 (6) = 21.
        let a = [item("Arcanes", 4, 1), item("Arcanes", 2, 2)];
        assert_eq!(quantities(&a, true), [0, 1]);
        // Not enough for a full one: everything is held back.
        assert_eq!(quantities(&[item("Arcanes", 0, 7)], true), [0]);
    }
}
