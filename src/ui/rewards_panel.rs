//! Banner with the prices of the choices on the relic reward screen.

use std::collections::HashMap;

use eframe::egui::{self, RichText, Stroke};

use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, PANEL, RAISED};
use crate::catalog::Catalog;
use crate::market::PriceBook;
use crate::model::Model;
use crate::rewards::split_count;

pub enum Screen {
    /// The reward screen is open; the choices are not read yet.
    Reading,
    Choices(Vec<String>),
    NotFound,
}

struct Choice {
    name: String,
    count: u64,
    plat: Option<f64>,
    ducats: Option<u64>,
    owned: u64,
    /// Sets of yours that are missing this part.
    needed_by: Vec<String>,
}

fn choice(
    text: &str,
    paths: &HashMap<String, String>,
    cat: &Catalog,
    prices: Option<&PriceBook>,
    model: Option<&Model>,
) -> Choice {
    let (count, name) = split_count(text);
    let path = paths.get(name);
    let plat = path
        .and_then(|p| prices?.price(p, None, None))
        .and_then(|p| p.value());
    let ducats = path.and_then(|p| cat.ducats(p));
    let mut owned = 0;
    let mut needed_by = Vec::new();
    if let (Some(p), Some(m)) = (path, model) {
        owned = m
            .items
            .iter()
            .filter(|i| &i.row.path == p)
            .map(|i| i.row.count)
            .sum();
        for set in &m.sets {
            if set.parts.iter().any(|part| &part.path == p && part.missing() > 0) {
                needed_by.push(set.name.clone());
            }
        }
    }
    Choice {
        name: name.to_owned(),
        count,
        plat,
        ducats,
        owned,
        needed_by,
    }
}

/// Returns true when the person dismissed the banner.
pub fn show(
    ui: &mut egui::Ui,
    screen: &Screen,
    paths: &HashMap<String, String>,
    cat: &Catalog,
    prices: Option<&PriceBook>,
    model: Option<&Model>,
) -> bool {
    let mut dismissed = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("RELIC REWARDS").size(11.5).color(MUTED).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Dismiss").clicked() {
                dismissed = true;
            }
        });
    });

    let texts = match screen {
        Screen::Reading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Reading the choices from the game…").color(MUTED));
            });
            ui.add_space(6.0);
            return dismissed;
        }
        Screen::NotFound => {
            ui.label(RichText::new("Couldn't find the choices in game memory.").color(BAD));
            ui.add_space(6.0);
            return dismissed;
        }
        Screen::Choices(t) => t,
    };

    let choices: Vec<Choice> = texts
        .iter()
        .map(|t| choice(t, paths, cat, prices, model))
        .collect();
    let best = choices
        .iter()
        .enumerate()
        .filter_map(|(i, c)| Some((i, c.plat? * c.count as f64)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i);

    ui.horizontal_wrapped(|ui| {
        for (i, c) in choices.iter().enumerate() {
            let is_best = Some(i) == best;
            egui::Frame::new()
                .fill(if is_best { RAISED } else { PANEL })
                .stroke(Stroke::new(1.0, if is_best { ACCENT } else { RAISED }))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(230.0);
                    ui.vertical(|ui| {
                        let name = if c.count > 1 {
                            format!("{} × {}", c.count, c.name)
                        } else {
                            c.name.clone()
                        };
                        ui.label(RichText::new(name).strong());
                        ui.horizontal(|ui| {
                            let plat = match c.plat {
                                Some(p) => RichText::new(widgets::fmt_plat(p))
                                    .size(18.0)
                                    .strong()
                                    .color(ACCENT),
                                None => RichText::new("No price").color(MUTED),
                            };
                            ui.label(plat);
                            if let Some(d) = c.ducats {
                                ui.label(RichText::new(format!("{d} ducats")).color(MUTED));
                            }
                            if is_best {
                                widgets::chip(ui, "Best", ACCENT);
                            }
                        });
                        ui.label(RichText::new(format!("You own {}", c.owned)).color(MUTED));
                        for set in &c.needed_by {
                            ui.label(RichText::new(format!("Missing from your {set}")).color(GOOD));
                        }
                    });
                });
        }
    });
    ui.add_space(6.0);
    dismissed
}
