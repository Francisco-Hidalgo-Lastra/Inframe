use eframe::egui::{self, Color32, RichText, Stroke};

use super::art::{self, Icon};
use super::widgets::{self, ACCENT, GOOD, LINE, MUTED, PANEL, RARE, TEXT, fmt_num, fmt_plat};
use crate::inventory::Summary;
use crate::model::Model;

fn balance(ui: &mut egui::Ui, name: &str, value: u64, glyph: Icon, color: Color32) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 88.0), egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{name}: {}", fmt_num(value)))
    });
    let p = ui.painter();
    p.rect_filled(rect, 7, PANEL);
    p.rect_stroke(rect, 7, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
    let x = rect.left() + 15.0;
    p.text(
        egui::pos2(x, rect.top() + 15.0),
        egui::Align2::LEFT_TOP,
        name.to_uppercase(),
        egui::FontId::monospace(11.5),
        MUTED,
    );
    p.text(
        egui::pos2(x, rect.bottom() - 12.0),
        egui::Align2::LEFT_BOTTOM,
        fmt_num(value),
        widgets::display_font(30.0),
        TEXT,
    );
    let center = rect.right_top() + egui::vec2(-24.0, 23.0);
    p.circle_filled(center, 13.0, color.linear_multiply(0.10));
    art::icon(p, center, 15.0, glyph, color);
}

fn metric(ui: &mut egui::Ui, name: &str, value: String) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).color(MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).monospace().color(TEXT));
        });
    });
    ui.separator();
}

pub fn show(ui: &mut egui::Ui, summary: &Summary, model: &Model) {
    egui::CentralPanel::default()
        .frame(widgets::central_frame())
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    widgets::heading(ui, "Wallet");
                    ui.columns(4, |cols| {
                        for (col, (name, value, glyph, tint)) in cols.iter_mut().zip([
                            ("Platinum", summary.platinum, Icon::Layers, ACCENT),
                            ("Credits", summary.credits, Icon::Bars, GOOD),
                            ("Endo", summary.endo, Icon::Relic, RARE),
                            ("Aya", summary.aya, Icon::Bolt, widgets::UNCOMMON),
                        ]) {
                            balance(col, name, value, glyph, tint);
                        }
                    });
                    ui.add_space(16.0);
                    let mut values = std::collections::BTreeMap::new();
                    for item in &model.items {
                        if item.row.tradable
                            && let Some(v) = item.total_value()
                        {
                            *values.entry(item.row.category).or_insert(0.0) += v;
                        }
                    }
                    let total: f64 = values.values().sum();
                    let mut categories: Vec<_> = values.into_iter().collect();
                    categories.sort_by(|a, b| b.1.total_cmp(&a.1));

                    ui.columns(2, |cols| {
                        for (i, col) in cols.iter_mut().enumerate() {
                            egui::Frame::new()
                                .fill(PANEL)
                                .stroke(Stroke::new(1.0, LINE))
                                .corner_radius(7)
                                .inner_margin(16)
                                .show(col, |ui| {
                                    ui.set_width(ui.available_width());
                                    if i == 0 {
                                        widgets::heading(ui, "Tradable value");
                                        ui.label(
                                            RichText::new(fmt_plat(total))
                                                .font(widgets::display_font(30.0))
                                                .color(ACCENT),
                                        );
                                        widgets::eyebrow(ui, "Highest-value categories");
                                        ui.add_space(5.0);
                                        let peak = categories.first().map_or(0.0, |c| c.1);
                                        if peak == 0.0 {
                                            ui.label(RichText::new("No priced items").color(MUTED));
                                        }
                                        for &(name, value) in
                                            categories.iter().take(5).filter(|c| c.1 > 0.0)
                                        {
                                            ui.horizontal(|ui| {
                                                ui.label(name);
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new(fmt_plat(value))
                                                                .monospace()
                                                                .size(13.0)
                                                                .color(MUTED),
                                                        );
                                                    },
                                                );
                                            });
                                            let (r, _) = ui.allocate_exact_size(
                                                egui::vec2(ui.available_width(), 4.0),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().rect_filled(r, 2, widgets::RAISED);
                                            let mut fill = r;
                                            fill.set_width(r.width() * (value / peak) as f32);
                                            ui.painter().rect_filled(fill, 2, ACCENT);
                                            ui.add_space(4.0);
                                        }
                                    } else {
                                        widgets::heading(ui, "Collection totals");
                                        let ducats = model
                                            .items
                                            .iter()
                                            .filter(|i| i.row.category == "Prime parts")
                                            .filter_map(|i| i.ducats.map(|d| d * i.row.count))
                                            .sum();
                                        let ev = model
                                            .relics
                                            .iter()
                                            .map(|g| {
                                                g.ev.iter()
                                                    .zip(g.owned)
                                                    .map(|(v, n)| v * n as f64)
                                                    .sum::<f64>()
                                            })
                                            .sum();
                                        let set_value = model
                                            .sets
                                            .iter()
                                            .filter_map(|s| {
                                                s.price?.value().map(|v| v * s.complete as f64)
                                            })
                                            .sum();
                                        widgets::eyebrow(ui, "Prime sets");
                                        metric(
                                            ui,
                                            "Complete copies",
                                            fmt_num(model.sets.iter().map(|s| s.complete).sum()),
                                        );
                                        metric(
                                            ui,
                                            "Incomplete sets",
                                            fmt_num(
                                                model.sets.iter().filter(|s| s.complete == 0).count()
                                                    as u64,
                                            ),
                                        );
                                        metric(ui, "Complete set value", fmt_plat(set_value));
                                        metric(ui, "Prime parts in ducats", fmt_num(ducats));
                                        ui.add_space(6.0);
                                        widgets::eyebrow(ui, "Relics");
                                        metric(
                                            ui,
                                            "Relics owned",
                                            fmt_num(model.relics.iter().map(|g| g.total_owned()).sum()),
                                        );
                                        metric(ui, "Expected value if opened", fmt_plat(ev));
                                    }
                                });
                        }
                    });
                });
        });
}
