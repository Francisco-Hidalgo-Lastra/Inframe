//! Banner with the prices of the choices on the relic reward screen.

use ahash::AHashMap;
use eframe::egui::{self, RichText, Stroke};

use super::widgets::{self, ACCENT, BAD, GOOD, MUTED, PANEL, RAISED};
use crate::catalog::Catalog;
use crate::market::PriceBook;
use crate::model::Model;
use crate::rewards::split_count;

pub enum Screen {
    /// The reward screen is open; the choices are not read yet.
    Reading,
    Choices {
        raw: Vec<String>,
        resolved: Vec<Choice>,
        best: Option<usize>,
    },
    NotFound,
}

pub struct Choice {
    name: String,
    count: u64,
    plat: Option<f64>,
    ducats: Option<u64>,
    owned: u64,
    /// Sets of yours that are missing this part.
    needed_by: Vec<String>,
}

impl Screen {
    /// Pre-resolves the choices once so `show()` performs zero inventory or set
    /// scans per frame.
    pub fn from_choices(
        raw: Vec<String>,
        paths: &AHashMap<String, String>,
        cat: &Catalog,
        prices: Option<&PriceBook>,
        model: Option<&Model>,
    ) -> Self {
        let resolved: Vec<Choice> = raw
            .iter()
            .map(|t| choice(t, paths, cat, prices, model))
            .collect();
        let best = resolved
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((i, c.plat? * c.count as f64)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        Self::Choices {
            raw,
            resolved,
            best,
        }
    }

    /// Re-resolves cached choices when model or prices update while the banner is open.
    pub fn refresh(
        &mut self,
        paths: &AHashMap<String, String>,
        cat: &Catalog,
        prices: Option<&PriceBook>,
        model: Option<&Model>,
    ) {
        if let Self::Choices { raw, .. } = self {
            let texts = std::mem::take(raw);
            *self = Self::from_choices(texts, paths, cat, prices, model);
        }
    }
}

fn choice(
    text: &str,
    paths: &AHashMap<String, String>,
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
        owned = m.owned_by_path.get(p).copied().unwrap_or(0);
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
pub fn show(ui: &mut egui::Ui, screen: &Screen) -> bool {
    let mut dismissed = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        widgets::heading(ui, "Relic rewards");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Dismiss").clicked() {
                dismissed = true;
            }
        });
    });

    let (choices, best) = match screen {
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
        Screen::Choices { resolved, best, .. } => (resolved.as_slice(), *best),
    };

    let columns = choices.len().clamp(1, 4);
    let card_width = ((ui.available_width() + ui.spacing().item_spacing.x) / columns as f32
        - ui.spacing().item_spacing.x
        - 27.0)
        .min(365.0);
    ui.horizontal_wrapped(|ui| {
        for (i, c) in choices.iter().enumerate() {
            let is_best = Some(i) == best;
            egui::Frame::new()
                .fill(if is_best { RAISED } else { PANEL })
                .stroke(Stroke::new(1.0, if is_best { ACCENT } else { RAISED }))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(card_width);
                    ui.vertical(|ui| {
                        let name = if c.count > 1 {
                            format!("{} × {}", c.count, c.name)
                        } else {
                            c.name.clone()
                        };
                        ui.label(RichText::new(name).font(widgets::display_font(19.0)));
                        ui.horizontal(|ui| {
                            let plat = match c.plat {
                                Some(p) => RichText::new(widgets::fmt_plat(p))
                                    .font(widgets::display_font(23.0))
                                    .color(ACCENT),
                                None => RichText::new("No price").color(MUTED),
                            };
                            ui.label(plat);
                            if let Some(d) = c.ducats {
                                ui.label(RichText::new(format!("{d} ducats")).color(MUTED));
                            }
                            if is_best {
                                widgets::chip(ui, "Best value", ACCENT);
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
