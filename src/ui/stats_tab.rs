use eframe::egui::{self, Margin, RichText};

use super::widgets::{self, MUTED, RAISED, fmt_num, fmt_plat};
use crate::inventory::Summary;
use crate::model::Model;

fn card(ui: &mut egui::Ui, label: &str, value: &str) {
    egui::Frame::new()
        .fill(RAISED)
        .corner_radius(8.0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(label).size(12.0).color(MUTED));
            ui.label(RichText::new(value).size(22.0).strong().monospace());
        });
}

fn section(ui: &mut egui::Ui, title: &str, cards: &[(&str, String)]) {
    ui.label(RichText::new(title).size(11.5).color(MUTED).strong());
    ui.add_space(4.0);
    ui.columns(cards.len(), |cols| {
        for (col, (label, value)) in cols.iter_mut().zip(cards) {
            card(col, label, value);
        }
    });
    ui.add_space(16.0);
}

pub fn show(ui: &mut egui::Ui, summary: &Summary, model: &Model) {
    egui::CentralPanel::default()
        .frame(widgets::central_frame())
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(6.0);
                section(
                    ui,
                    "ACCOUNT",
                    &[
                        ("Mastery rank", fmt_num(summary.mastery_rank)),
                        ("Trades left today", fmt_num(summary.trades_left)),
                    ],
                );
                section(
                    ui,
                    "CURRENCIES",
                    &[
                        ("Platinum", fmt_num(summary.platinum)),
                        ("Credits", fmt_num(summary.credits)),
                        ("Endo", fmt_num(summary.endo)),
                        ("Aya", fmt_num(summary.aya)),
                    ],
                );

                let tradable_value: f64 = model
                    .items
                    .iter()
                    .filter(|i| i.row.tradable)
                    .filter_map(|i| i.total_value())
                    .sum();
                let ducats: u64 = model
                    .items
                    .iter()
                    .filter(|i| i.row.category == "Prime parts")
                    .filter_map(|i| i.ducats.map(|d| d * i.row.count))
                    .sum();
                section(
                    ui,
                    "INVENTORY",
                    &[
                        ("Tradable items are worth", fmt_plat(tradable_value)),
                        ("Prime parts in ducats", fmt_num(ducats)),
                    ],
                );

                let relics: u64 = model.relics.iter().map(|g| g.total_owned()).sum();
                let relic_value: f64 = model
                    .relics
                    .iter()
                    .map(|g| (0..4).map(|i| g.owned[i] as f64 * g.ev[i]).sum::<f64>())
                    .sum();
                section(
                    ui,
                    "RELICS",
                    &[
                        ("Relics owned", fmt_num(relics)),
                        ("Value if you open them all", fmt_plat(relic_value)),
                    ],
                );

                let complete: u64 = model.sets.iter().map(|s| s.complete).sum();
                let incomplete = model.sets.iter().filter(|s| s.complete == 0).count() as u64;
                let set_value: f64 = model
                    .sets
                    .iter()
                    .filter_map(|s| s.price.and_then(|p| p.value()).map(|v| v * s.complete as f64))
                    .sum();
                section(
                    ui,
                    "PRIME SETS",
                    &[
                        ("Complete sets", fmt_num(complete)),
                        ("Incomplete sets", fmt_num(incomplete)),
                        ("Complete sets are worth", fmt_plat(set_value)),
                    ],
                );
            });
        });
}
