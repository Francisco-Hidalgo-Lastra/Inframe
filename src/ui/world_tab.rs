use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use super::widgets::{self, MUTED, ROW_H, TEXT, fmt_num};
use crate::catalog::{self, Catalog};
use crate::model::Model;
use crate::world::{Fissure, FissureKind, Invasion, Place, Sortie, Tier, Trader, World, now_ms};

pub const TINT: Color32 = Color32::from_rgb(151, 198, 250);

pub struct State {
    kind: FissureKind,
    tier: Option<Tier>,
    search: String,
    /// Hide tiers the player has no relics for.
    owned_only: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            kind: FissureKind::Normal,
            tier: None,
            search: String::new(),
            owned_only: false,
        }
    }
}

/// What the tab gets from the app.
pub struct Input<'a> {
    pub world: Option<&'a World>,
    pub loading: bool,
    pub error: Option<&'a str>,
    pub catalog: Option<&'a Catalog>,
    pub model: Option<&'a Model>,
}

pub fn tier_color(t: Tier) -> Color32 {
    match t {
        Tier::Lith => widgets::COMMON,
        Tier::Meso => widgets::UNCOMMON,
        Tier::Neo => widgets::RARE,
        Tier::Axi => widgets::ACCENT,
        Tier::Requiem => widgets::BAD,
        Tier::Omnia => widgets::GOOD,
    }
}

fn faction_color(name: &str) -> Color32 {
    match name {
        "Grineer" => Color32::from_rgb(232, 132, 96),
        "Corpus" => Color32::from_rgb(108, 172, 242),
        "Infestation" | "Infested" => Color32::from_rgb(146, 210, 104),
        _ => MUTED,
    }
}

fn kind_label(k: FissureKind) -> &'static str {
    match k {
        FissureKind::Normal => "Normal",
        FissureKind::SteelPath => "Steel Path",
        FissureKind::Storm => "Void storms",
    }
}

/// Time left until `end`, such as "1h 04m" or "3m 20s".
pub fn fmt_left(end: i64, now: i64) -> String {
    let s = ((end - now) / 1000).max(0);
    let (d, h, m) = (s / 86_400, s / 3600 % 24, s / 60 % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m {:02}s", s % 60)
    }
}

fn place_text(p: &Place) -> String {
    if p.planet.is_empty() {
        p.node.clone()
    } else {
        format!("{}, {}", p.node, p.planet)
    }
}

fn item_name(catalog: Option<&Catalog>, path: &str) -> String {
    catalog.map_or_else(|| catalog::pretty_path(path), |c| c.get(path).name)
}

/// Relics owned per era, by tier, for the tier buttons.
fn relics_by_tier(model: Option<&Model>) -> Option<[u64; 6]> {
    let model = model?;
    let mut out = [0; 6];
    for r in &model.relics {
        for (i, t) in Tier::ALL.iter().enumerate() {
            if t.takes(&r.era) {
                out[i] += r.total_owned();
            }
        }
    }
    Some(out)
}

impl State {
    pub fn show(&mut self, ui: &mut egui::Ui, input: Input) {
        let Some(world) = input.world else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space((ui.available_height() * 0.24).max(12.0));
                ui.vertical_centered(|ui| {
                    if input.loading {
                        ui.spinner();
                    } else {
                        widgets::heading(ui, "No world state");
                        if let Some(e) = input.error {
                            ui.label(RichText::new(e).color(widgets::BAD));
                        }
                        ui.label(RichText::new("Inframe tries again every two minutes.").color(MUTED));
                    }
                });
            });
            return;
        };
        let now = now_ms();
        // Countdowns tick every second.
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));

        egui::Panel::right("world-side")
            .resizable(true)
            .default_size(340.0)
            .size_range(280.0..=440.0)
            .frame(widgets::side_frame())
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    side(ui, world, now, input.catalog);
                });
            });

        egui::CentralPanel::default()
            .frame(widgets::central_frame())
            .show(ui, |ui| {
                if let Some(e) = input.error {
                    ui.label(RichText::new(format!("{e}. Showing the last download.")).color(widgets::BAD));
                }
                self.fissures(ui, world, now, input.model, input.loading)
            });
    }

    fn fissures(
        &mut self,
        ui: &mut egui::Ui,
        world: &World,
        now: i64,
        model: Option<&Model>,
        loading: bool,
    ) {
        let open: Vec<&Fissure> = world.fissures.iter().filter(|f| f.expiry > now).collect();
        let owned = relics_by_tier(model);
        let has_relics = |t: Tier| owned.is_none_or(|o| o[t as usize] > 0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Void fissures").font(widgets::display_font(23.0)));
            if loading {
                ui.add(egui::Spinner::new().size(14.0));
            }
        });
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            for kind in [FissureKind::Normal, FissureKind::SteelPath, FissureKind::Storm] {
                let n = open.iter().filter(|f| f.kind == kind).count();
                let text = format!("{}  {n}", kind_label(kind));
                if ui.selectable_label(self.kind == kind, text).clicked() {
                    self.kind = kind;
                }
            }
            ui.separator();
            if ui.selectable_label(self.tier.is_none(), "All tiers").clicked() {
                self.tier = None;
            }
            for t in Tier::ALL {
                let n = open.iter().filter(|f| f.kind == self.kind && f.tier == t).count();
                let active = self.tier == Some(t);
                let label = RichText::new(format!("{}  {n}", t.label()))
                    .color(if active { tier_color(t) } else { TEXT });
                let mut resp = ui.selectable_label(active, label);
                if let Some(o) = owned {
                    resp = resp.on_hover_text(match t {
                        Tier::Omnia => format!("Omnia fissures take any relic. You own {}.", fmt_num(o[t as usize])),
                        _ => format!("You own {} {} relics.", fmt_num(o[t as usize]), t.label()),
                    });
                }
                if resp.clicked() {
                    self.tier = if active { None } else { Some(t) };
                }
            }
        });
        ui.horizontal(|ui| {
            widgets::search_box(
                ui,
                &mut self.search,
                "Search mission, node, planet or faction",
                ui.available_width().min(420.0),
            );
            if owned.is_some() {
                ui.checkbox(&mut self.owned_only, "Only tiers I have relics for");
            }
        });
        ui.add_space(4.0);

        let rows: Vec<&Fissure> = open
            .into_iter()
            .filter(|f| {
                f.kind == self.kind
                    && self.tier.is_none_or(|t| t == f.tier)
                    && (!self.owned_only || has_relics(f.tier))
                    && widgets::matches(
                        &format!("{} {} {} {}", f.mission, f.place.node, f.place.planet, f.faction),
                        &self.search,
                    )
            })
            .collect();
        if rows.is_empty() {
            ui.add_space(18.0);
            ui.label(RichText::new("No open fissures match your filters.").color(MUTED));
            return;
        }

        let wide = ui.available_width() >= 760.0;
        ui.style_mut().interaction.selectable_labels = false;
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(86.0))
            .column(Column::remainder().at_least(110.0).clip(true))
            .column(Column::remainder().at_least(130.0).clip(true));
        if wide {
            table = table.column(Column::exact(110.0)).column(Column::exact(84.0));
        }
        table
            .column(Column::exact(84.0))
            .header(ROW_H, |mut h| {
                let head = |ui: &mut egui::Ui, text: &str, right: bool| {
                    let layout = if right {
                        egui::Layout::right_to_left(egui::Align::Center)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    ui.with_layout(layout, |ui| {
                        ui.label(RichText::new(text.to_uppercase()).monospace().size(11.0).color(MUTED));
                    });
                };
                h.col(|ui| head(ui, "Tier", false));
                h.col(|ui| head(ui, "Mission", false));
                h.col(|ui| head(ui, "Node", false));
                if wide {
                    h.col(|ui| head(ui, "Faction", false));
                    h.col(|ui| head(ui, "Level", true))
                        .1
                        .on_hover_text("Enemy levels of the node. Steel Path adds 100.");
                }
                h.col(|ui| head(ui, "Ends in", true));
            })
            .body(|body| {
                body.rows(34.0, rows.len(), |mut row| {
                    let f = rows[row.index()];
                    row.col(|ui| widgets::chip(ui, f.tier.label(), tier_color(f.tier)));
                    row.col(|ui| {
                        ui.add(egui::Label::new(RichText::new(&f.mission).strong()).truncate());
                    });
                    row.col(|ui| {
                        let text = place_text(&f.place);
                        ui.add(egui::Label::new(&text).truncate()).on_hover_text(&text);
                    });
                    let right = |ui: &mut egui::Ui, text: RichText| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(text.monospace());
                        });
                    };
                    if wide {
                        row.col(|ui| {
                            ui.label(RichText::new(&f.faction).color(faction_color(&f.faction)));
                        });
                        row.col(|ui| {
                            let text = f.levels.map(|(lo, hi)| format!("{lo}–{hi}")).unwrap_or_default();
                            right(ui, RichText::new(text).color(MUTED));
                        });
                    }
                    row.col(|ui| {
                        let soon = f.expiry - now < 10 * 60_000;
                        let color = if soon { widgets::BAD } else { TEXT };
                        right(ui, RichText::new(fmt_left(f.expiry, now)).color(color));
                    });
                });
            });
    }
}

fn section(ui: &mut egui::Ui, title: &str, ends: Option<String>) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        widgets::eyebrow(ui, title);
        if let Some(e) = ends {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(e).monospace().size(11.5).color(MUTED));
            });
        }
    });
    ui.add_space(2.0);
}

fn side(ui: &mut egui::Ui, world: &World, now: i64, catalog: Option<&Catalog>) {
    widgets::eyebrow(ui, "Open worlds");
    ui.add_space(2.0);
    egui::Grid::new("cycles")
        .num_columns(3)
        .spacing([12.0, 5.0])
        .show(ui, |ui| {
            for c in world.cycles(now) {
                ui.label(c.place);
                ui.label(RichText::new(c.state).strong().color(TINT));
                ui.label(RichText::new(fmt_left(c.ends, now)).monospace().size(12.5).color(MUTED));
                ui.end_row();
            }
        });

    if let Some(s) = world.sortie.as_ref().filter(|s| s.expiry > now) {
        sortie(ui, "Sortie", s, now);
    }
    if let Some(s) = world.archon.as_ref().filter(|s| s.expiry > now) {
        sortie(ui, "Archon hunt", s, now);
    }
    if let Some(t) = world.trader.as_ref().filter(|t| t.expiry > now) {
        trader(ui, t, now, catalog);
    }
    if !world.invasions.is_empty() {
        section(ui, "Invasions", None);
        for inv in &world.invasions {
            invasion(ui, inv, catalog);
        }
    }
}

fn sortie(ui: &mut egui::Ui, title: &str, s: &Sortie, now: i64) {
    section(ui, title, Some(fmt_left(s.expiry, now)));
    ui.label(RichText::new(&s.boss).font(widgets::display_font(19.0)));
    for (i, m) in s.missions.iter().enumerate() {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{}", i + 1)).monospace().color(TINT));
            ui.vertical(|ui| {
                ui.label(RichText::new(&m.mission).strong());
                ui.label(RichText::new(place_text(&m.place)).size(13.0).color(MUTED));
                if let Some(modifier) = &m.modifier {
                    ui.label(RichText::new(modifier).size(13.0).color(widgets::RARE));
                }
            });
        });
    }
}

fn trader(ui: &mut egui::Ui, t: &Trader, now: i64, catalog: Option<&Catalog>) {
    let here = t.activation <= now;
    let when = if here {
        format!("leaves in {}", fmt_left(t.expiry, now))
    } else {
        format!("arrives in {}", fmt_left(t.activation, now))
    };
    section(ui, "Baro Ki'Teer", Some(when));
    ui.label(place_text(&t.place));
    if !here || t.items.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(format!("{} items for sale", t.items.len()))
        .id_salt("baro-items")
        .show(ui, |ui| {
            egui::Grid::new("baro")
                .num_columns(3)
                .striped(true)
                .spacing([10.0, 4.0])
                .show(ui, |ui| {
                    for item in &t.items {
                        ui.add(egui::Label::new(item_name(catalog, &item.path)).wrap());
                        ui.label(RichText::new(format!("{} d", fmt_num(item.ducats))).monospace().color(widgets::RARE))
                            .on_hover_text("Ducats");
                        ui.label(RichText::new(format!("{} cr", fmt_num(item.credits))).monospace().color(MUTED))
                            .on_hover_text("Credits");
                        ui.end_row();
                    }
                });
        });
}

fn invasion(ui: &mut egui::Ui, inv: &Invasion, catalog: Option<&Catalog>) {
    let reward = |r: &[(String, u64)]| -> String {
        r.iter()
            .map(|(p, n)| {
                let name = item_name(catalog, p);
                if *n > 1 { format!("{n} × {name}") } else { name }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    egui::Frame::new()
        .fill(widgets::RAISED)
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(place_text(&inv.place)).strong());
            let (a, d) = (faction_color(&inv.attacker), faction_color(&inv.defender));
            ui.horizontal(|ui| {
                ui.label(RichText::new(&inv.attacker).color(a));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(&inv.defender).color(d));
                });
            });
            let (rect, resp) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
            let split = rect.left() + rect.width() * inv.attacker_share;
            let p = ui.painter();
            p.rect_filled(rect, 3, d.linear_multiply(0.8));
            p.rect_filled(
                egui::Rect::from_min_max(rect.min, egui::pos2(split, rect.bottom())),
                3,
                a.linear_multiply(0.8),
            );
            resp.on_hover_text(format!(
                "{} {:.0}%, {} {:.0}%",
                inv.attacker,
                inv.attacker_share * 100.0,
                inv.defender,
                (1.0 - inv.attacker_share) * 100.0
            ));
            let small = |t: String| RichText::new(t).size(12.5).color(MUTED);
            ui.columns(2, |cols| {
                cols[0].add(egui::Label::new(small(reward(&inv.attacker_reward))).wrap());
                cols[1].with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    ui.add(egui::Label::new(small(reward(&inv.defender_reward))).wrap());
                });
            });
        });
    ui.add_space(6.0);
}
