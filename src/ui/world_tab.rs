use std::borrow::Cow;

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use super::widgets::{self, MUTED, ROW_H, SearchQuery, TEXT, fmt_num};
use crate::catalog::{self, Catalog};
use crate::model::Model;
use crate::world::{FissureKind, Invasion, Place, Sortie, Tier, Trader, World, now_ms};

pub const TINT: Color32 = Color32::from_rgb(151, 198, 250);

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Tier,
    Kind,
    Mission,
    Node,
    Faction,
    Level,
    Ends,
}

fn kind_rank(k: FissureKind) -> u8 {
    match k {
        FissureKind::Normal => 0,
        FissureKind::SteelPath => 1,
        FissureKind::Storm => 2,
    }
}

fn kind_color(k: FissureKind) -> Color32 {
    match k {
        FissureKind::Normal => MUTED,
        FissureKind::SteelPath => widgets::RARE,
        FissureKind::Storm => TINT,
    }
}

pub struct State {
    sort: Sort,
    descending: bool,
    search: String,
    cached_query: SearchQuery,
    /// Hide tiers the player has no relics for.
    owned_only: bool,
    /// Reusable index buffers so 1Hz ticks allocate zero Vecs.
    open_buf: Vec<usize>,
    rows_buf: Vec<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            sort: Sort::Tier,
            descending: false,
            search: String::new(),
            cached_query: SearchQuery::new(""),
            owned_only: false,
            open_buf: Vec::new(),
            rows_buf: Vec::new(),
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

fn item_name<'a>(catalog: Option<&'a Catalog>, path: &'a str) -> Cow<'a, str> {
    match catalog {
        Some(c) => c.name(path),
        None => Cow::Owned(catalog::pretty_path(path)),
    }
}

/// Relics owned per era, by tier, for the tier buttons (precomputed on Model).
fn relics_by_tier(model: Option<&Model>) -> Option<[u64; 6]> {
    model.map(|m| m.stats.relics_by_tier)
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
            .size_range(280.0..=(ui.available_width() - 625.0).clamp(280.0, 440.0))
            .frame(widgets::side_frame())
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    side(ui, world, now, input.catalog);
                });
            });

        widgets::workspace(ui, 1180.0, |ui| {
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
        self.open_buf.clear();
        self.open_buf
            .extend((0..world.fissures.len()).filter(|&i| world.fissures[i].expiry > now));
        let owned = relics_by_tier(model);
        let has_relics = |t: Tier| owned.is_none_or(|o| o[t as usize] > 0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Void fissures").font(widgets::display_font(23.0)));
            ui.label(RichText::new(format!("{} open", self.open_buf.len())).color(MUTED));
            if loading {
                ui.add(egui::Spinner::new().size(14.0));
            }
        });
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::search_box(
                ui,
                &mut self.search,
                "Search mission, node, planet or faction",
                ui.available_width().min(420.0),
            ) {
                self.cached_query = SearchQuery::new(&self.search);
            }
            if owned.is_some() {
                ui.checkbox(&mut self.owned_only, "Only tiers I have relics for");
            }
        });
        ui.add_space(4.0);

        self.rows_buf.clear();
        for &i in &self.open_buf {
            let f = &world.fissures[i];
            if (!self.owned_only || has_relics(f.tier))
                && self.cached_query.matches_multi(&[
                    &f.mission,
                    &f.place.node,
                    &f.place.planet,
                    &f.faction,
                ])
            {
                self.rows_buf.push(i);
            }
        }
        if self.rows_buf.is_empty() {
            ui.add_space(18.0);
            ui.label(RichText::new("No open fissures match your search.").color(MUTED));
            return;
        }
        let fissures = &world.fissures;
        let key = |i: usize| {
            let f = &fissures[i];
            (f.tier as u8, kind_rank(f.kind))
        };
        self.rows_buf.sort_by(|&a, &b| {
            let (fa, fb) = (&fissures[a], &fissures[b]);
            let ord = match self.sort {
                Sort::Tier => key(a).cmp(&key(b)),
                Sort::Kind => (kind_rank(fa.kind), fa.tier as u8).cmp(&(kind_rank(fb.kind), fb.tier as u8)),
                Sort::Mission => widgets::cmp_ignore_case(&fa.mission, &fb.mission),
                Sort::Node => widgets::cmp_ignore_case(&fa.place.node, &fb.place.node),
                Sort::Faction => widgets::cmp_ignore_case(&fa.faction, &fb.faction),
                Sort::Level => fa.levels.cmp(&fb.levels),
                Sort::Ends => fa.expiry.cmp(&fb.expiry),
            };
            let ord = if self.descending { ord.reverse() } else { ord };
            ord.then(fa.expiry.cmp(&fb.expiry))
        });

        let wide = ui.available_width() >= 820.0;
        ui.style_mut().interaction.selectable_labels = false;
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(86.0))
            .column(Column::exact(104.0))
            .column(Column::remainder().at_least(110.0).clip(true))
            .column(Column::remainder().at_least(130.0).clip(true));
        if wide {
            table = table.column(Column::exact(110.0)).column(Column::exact(84.0));
        }
        table
            .column(Column::exact(84.0))
            .header(ROW_H, |mut h| {
                let (sort, desc) = (&mut self.sort, &mut self.descending);
                h.col(|ui| _ = widgets::sort_header(ui, "Tier", Sort::Tier, sort, desc, false));
                h.col(|ui| _ = widgets::sort_header(ui, "Type", Sort::Kind, sort, desc, false));
                h.col(|ui| _ = widgets::sort_header(ui, "Mission", Sort::Mission, sort, desc, false));
                h.col(|ui| _ = widgets::sort_header(ui, "Node", Sort::Node, sort, desc, false));
                if wide {
                    h.col(|ui| _ = widgets::sort_header(ui, "Faction", Sort::Faction, sort, desc, false));
                    h.col(|ui| _ = widgets::sort_header(ui, "Level", Sort::Level, sort, desc, true))
                        .1
                        .on_hover_text("Enemy levels of the node. Steel Path adds 100.");
                }
                h.col(|ui| _ = widgets::sort_header(ui, "Ends in", Sort::Ends, sort, desc, true));
            })
            .body(|body| {
                body.rows(34.0, self.rows_buf.len(), |mut row| {
                    let f = &world.fissures[self.rows_buf[row.index()]];
                    row.col(|ui| widgets::chip(ui, f.tier.label(), tier_color(f.tier)));
                    row.col(|ui| {
                        ui.label(RichText::new(kind_label(f.kind)).color(kind_color(f.kind)));
                    });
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
            egui::ScrollArea::vertical()
                .id_salt("baro-scroll")
                .max_height(320.0)
                .show_rows(ui, 22.0, t.items.len(), |ui, range| {
                    for i in range {
                        let item = &t.items[i];
                        ui.horizontal(|ui| {
                            let name = item_name(catalog, &item.path);
                            ui.add(
                                egui::Label::new(name.as_ref()).truncate(),
                            )
                            .on_hover_text(name.as_ref());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{} cr", fmt_num(item.credits)))
                                        .monospace()
                                        .size(12.0)
                                        .color(MUTED),
                                )
                                .on_hover_text("Credits");
                                ui.label(
                                    RichText::new(format!("{} d", fmt_num(item.ducats)))
                                        .monospace()
                                        .size(12.0)
                                        .color(widgets::RARE),
                                )
                                .on_hover_text("Ducats");
                            });
                        });
                    }
                });
        });
}

fn invasion(ui: &mut egui::Ui, inv: &Invasion, catalog: Option<&Catalog>) {
    let reward = |r: &[(String, u64)]| -> String {
        let mut out = String::new();
        for (idx, (p, n)) in r.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            let name = item_name(catalog, p);
            if *n > 1 {
                use std::fmt::Write;
                let _ = write!(out, "{n} × {name}");
            } else {
                out.push_str(&name);
            }
        }
        out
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
            resp.on_hover_ui(|ui| {
                ui.label(format!(
                    "{} {:.0}%, {} {:.0}%",
                    inv.attacker,
                    inv.attacker_share * 100.0,
                    inv.defender,
                    (1.0 - inv.attacker_share) * 100.0
                ));
            });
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
