use std::cmp::Ordering;

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use super::widgets::{self, MUTED, ROW_H, SearchQuery, cmp_ignore_case, fmt_num};
use super::art;
use super::icons::{self, Icons};
use crate::catalog::Catalog;
use crate::weapons::{DAMAGE_TYPES, Incarnon, Weapon};

pub const TINT: Color32 = Color32::from_rgb(247, 158, 92);

/// Order of the weapon types in the side panel.
const KINDS: &[&str] = &[
    "Primary",
    "Secondary",
    "Melee",
    "Arch-guns",
    "Arch-melee",
    "Companion weapons",
    "Exalted",
    "Amps",
    "Drifter melee",
];

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Kind,
    Damage,
    Dps,
    FireRate,
    Crit,
    CritMult,
    Status,
    Multishot,
    Magazine,
    Reload,
    Mastery,
    MaxRank,
    Incarnon,
}

pub struct State {
    pub dirty: bool,
    search: String,
    kind: Option<&'static str>,
    incarnon_only: bool,
    rank40_only: bool,
    sort: Sort,
    descending: bool,
    /// Path of the weapon in the detail panel.
    selected: Option<String>,
    /// Cached index into `Catalog::weapons` for `selected`.
    selected_idx: Option<usize>,
    /// Indices into `Catalog::weapons`.
    view: Vec<usize>,
    /// Cached sidebar counts `(kind, label, count)` rebuilt only on dirty.
    kind_counts: Vec<(Option<&'static str>, &'static str, usize)>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            dirty: true,
            search: String::new(),
            kind: None,
            incarnon_only: false,
            rank40_only: false,
            sort: Sort::Name,
            descending: false,
            selected: None,
            selected_idx: None,
            view: Vec::new(),
            kind_counts: Vec::new(),
        }
    }
}

/// Sorts missing values below every real one.
fn cmp_opt<T: PartialOrd>(a: Option<T>, b: Option<T>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        (a, b) => a.is_some().cmp(&b.is_some()),
    }
}

fn incarnon_rank(w: &Weapon) -> u8 {
    match w.incarnon {
        None => 0,
        Some(Incarnon::Genesis) => 1,
        Some(Incarnon::Native) => 2,
    }
}

/// A number with at most `decimals` decimals and no trailing zeros.
fn num(x: f64, decimals: usize) -> String {
    let s = format!("{x:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

fn pct(x: Option<f64>) -> String {
    x.map(|x| format!("{}%", num(x * 100.0, 1))).unwrap_or_else(|| "–".into())
}

fn opt(x: Option<f64>, decimals: usize, unit: &str) -> String {
    x.map(|x| format!("{}{unit}", num(x, decimals)))
        .unwrap_or_else(|| "–".into())
}

/// Colour for a damage type, by index into `DAMAGE_TYPES`.
fn damage_color(i: usize) -> Color32 {
    match i {
        0..=2 => widgets::UNCOMMON,
        3 => Color32::from_rgb(247, 140, 84),
        4 => Color32::from_rgb(140, 206, 247),
        5 => Color32::from_rgb(196, 168, 255),
        6 => Color32::from_rgb(140, 222, 110),
        7 => Color32::from_rgb(242, 186, 96),
        8 => Color32::from_rgb(240, 222, 110),
        9 => Color32::from_rgb(120, 214, 190),
        10 => Color32::from_rgb(110, 160, 250),
        11 => Color32::from_rgb(236, 130, 176),
        12 => Color32::from_rgb(200, 224, 96),
        13 | 14 => widgets::ACCENT,
        _ => widgets::TEXT,
    }
}

impl State {
    fn rebuild(&mut self, weapons: &[Weapon]) {
        self.dirty = false;

        // Compute all sidebar kind counts in a single pass instead of 10 scans per frame.
        let mut per_kind = [0usize; 9];
        let mut total = 0usize;
        for w in weapons {
            if (!self.incarnon_only || w.incarnon.is_some())
                && (!self.rank40_only || w.max_rank >= 40)
            {
                total += 1;
                let k = kind_order(w.kind);
                if k < per_kind.len() {
                    per_kind[k] += 1;
                }
            }
        }
        self.kind_counts.clear();
        self.kind_counts.push((None, "All weapons", total));
        for (idx, &k) in KINDS.iter().enumerate() {
            let n = per_kind[idx];
            if n > 0 {
                self.kind_counts.push((Some(k), k, n));
            }
        }
        self.selected_idx = self
            .selected
            .as_deref()
            .and_then(|p| weapons.iter().position(|w| w.path == p));

        let query = SearchQuery::new(&self.search);
        self.view.clear();
        self.view.extend((0..weapons.len()).filter(|&i| {
            let w = &weapons[i];
            self.kind.is_none_or(|k| k == w.kind)
                && (!self.incarnon_only || w.incarnon.is_some())
                && (!self.rank40_only || w.max_rank >= 40)
                && query.matches(&w.name)
        }));
        self.view.sort_unstable_by(|&ai, &bi| {
            let (a, b) = (&weapons[ai], &weapons[bi]);
            let ord = match self.sort {
                Sort::Name => Ordering::Equal,
                Sort::Kind => kind_order(a.kind).cmp(&kind_order(b.kind)),
                Sort::Damage => a.damage.total_cmp(&b.damage),
                Sort::Dps => cmp_opt(a.dps(), b.dps()),
                Sort::FireRate => cmp_opt(a.fire_rate, b.fire_rate),
                Sort::Crit => cmp_opt(a.crit_chance, b.crit_chance),
                Sort::CritMult => cmp_opt(a.crit_mult, b.crit_mult),
                Sort::Status => cmp_opt(a.status, b.status),
                Sort::Multishot => cmp_opt(a.multishot, b.multishot),
                Sort::Magazine => cmp_opt(a.magazine, b.magazine),
                Sort::Reload => cmp_opt(a.reload, b.reload),
                Sort::Mastery => cmp_opt(a.mastery, b.mastery),
                Sort::MaxRank => a.max_rank.cmp(&b.max_rank),
                Sort::Incarnon => incarnon_rank(a).cmp(&incarnon_rank(b)),
            };
            let ord = if self.descending { ord.reverse() } else { ord };
            ord.then_with(|| cmp_ignore_case(&a.name, &b.name))
                .then_with(|| a.path.cmp(&b.path))
        });
        if self.sort == Sort::Name && self.descending {
            self.view.reverse();
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        catalog: Option<&Catalog>,
        loading: bool,
        icons: &mut Icons,
    ) {
        let Some(cat) = catalog else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space((ui.available_height() * 0.24).max(12.0));
                ui.vertical_centered(|ui| {
                    if loading {
                        ui.spinner();
                    } else {
                        widgets::heading(ui, "No weapon data");
                        ui.label(
                            RichText::new("Use Update item names in the ••• menu to download it.")
                                .color(MUTED),
                        );
                    }
                });
            });
            return;
        };
        let weapons = cat.weapons();
        if self.dirty {
            self.rebuild(weapons);
        }

        let selected = self.selected_idx.and_then(|i| weapons.get(i));
        let compact = selected.is_some() && ui.available_width() < 1260.0;
        if !compact {
            egui::Panel::left("weapon-kinds")
                .resizable(false)
                .exact_size(218.0)
                .frame(widgets::side_frame())
                .show(ui, |ui| {
                    widgets::heading(ui, "Weapon types");
                    self.filters(ui);
                });
        }
        if let Some(w) = selected {
            egui::Panel::right("weapon-detail")
                .resizable(true)
                .default_size(300.0)
                .size_range(240.0..=380.0)
                .frame(widgets::side_frame())
                .show(ui, |ui| {
                    if widgets::inspector_header(ui, "Weapon details") {
                        self.selected = None;
                        self.selected_idx = None;
                    }
                    egui::ScrollArea::vertical().show(ui, |ui| details(ui, w, icons));
                });
        }

        widgets::workspace(ui, 1350.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.kind.unwrap_or("All weapons"))
                        .font(widgets::display_font(23.0)),
                );
                widgets::chip(ui, &fmt_num(self.view.len() as u64), MUTED);
                if compact {
                    ui.menu_button("Filters", |ui| {
                        ui.set_min_width(190.0);
                        self.filters(ui);
                    });
                }
            });
            self.dirty |= widgets::search_box(
                ui,
                &mut self.search,
                "Search weapons",
                ui.available_width().min(480.0),
            );
            ui.add_space(4.0);
            self.table(ui, weapons);
        });
    }

    fn filters(&mut self, ui: &mut egui::Ui) {
        self.dirty |= ui
            .checkbox(&mut self.incarnon_only, "Only Incarnon")
            .on_hover_text("Weapons with a built-in Incarnon form, or one an Incarnon Genesis unlocks.")
            .changed();
        self.dirty |= ui
            .checkbox(&mut self.rank40_only, "Only rank 40")
            .on_hover_text("Kuva, Tenet, Coda and other weapons that level to 40 instead of 30.")
            .changed();
        ui.add_space(6.0);
        ui.separator();
        let mut clicked_kind: Option<Option<&'static str>> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for &(kind, label, n) in &self.kind_counts {
                let active = self.kind == kind;
                let resp = ui.add_sized(
                    [ui.available_width(), 26.0],
                    egui::Button::selectable(active, "").frame_when_inactive(false),
                );
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        true,
                        active,
                        format!("{label}, {n} weapons"),
                    )
                });
                let rect = resp.rect.shrink2(egui::vec2(8.0, 0.0));
                let color = if active { TINT } else { widgets::TEXT };
                art::icon(
                    ui.painter(),
                    rect.left_center() + egui::vec2(8.0, 0.0),
                    13.0,
                    if kind.is_none() { art::Icon::Grid } else { art::Icon::Bolt },
                    if active { TINT } else { widgets::COMMON },
                );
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
                    clicked_kind = Some(kind);
                }
            }
        });
        if let Some(kind) = clicked_kind {
            self.kind = kind;
            self.dirty = true;
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, weapons: &[Weapon]) {
        if self.view.is_empty() {
            ui.add_space(18.0);
            ui.label(RichText::new("No weapons match your filters.").color(MUTED));
            return;
        }
        // Narrow windows drop the columns the detail panel also shows.
        let available = ui.available_width();
        ui.style_mut().interaction.selectable_labels = false;
        let mut resort = false;
        let mut clicked = None;

        struct Col {
            label: &'static str,
            sort: Sort,
            width: f32,
            hint: &'static str,
            wide_only: bool,
        }
        const ALL_COLS: [Col; 13] = [
            Col { label: "Type", sort: Sort::Kind, width: 120.0, hint: "", wide_only: true },
            Col { label: "Damage", sort: Sort::Damage, width: 76.0, hint: "Base damage per shot, or per hit for melee, before mods.", wide_only: false },
            Col { label: "DPS", sort: Sort::Dps, width: 76.0, hint: "Estimated damage per second before mods: damage × multishot × rate, with the average crit bonus, averaged over firing the magazine and reloading. Ignores status.", wide_only: false },
            Col { label: "Rate", sort: Sort::FireRate, width: 64.0, hint: "Shots per second. For melee, attack speed.", wide_only: false },
            Col { label: "Crit", sort: Sort::Crit, width: 64.0, hint: "Critical chance.", wide_only: false },
            Col { label: "Crit ×", sort: Sort::CritMult, width: 62.0, hint: "Critical damage multiplier.", wide_only: false },
            Col { label: "Status", sort: Sort::Status, width: 66.0, hint: "Status chance.", wide_only: false },
            Col { label: "Multi", sort: Sort::Multishot, width: 56.0, hint: "Multishot: projectiles per shot.", wide_only: true },
            Col { label: "Mag", sort: Sort::Magazine, width: 56.0, hint: "Magazine size.", wide_only: true },
            Col { label: "Reload", sort: Sort::Reload, width: 64.0, hint: "Reload time in seconds.", wide_only: true },
            Col { label: "MR", sort: Sort::Mastery, width: 44.0, hint: "Mastery rank needed to use it.", wide_only: true },
            Col { label: "Max rank", sort: Sort::MaxRank, width: 76.0, hint: "Highest rank the weapon levels to.", wide_only: false },
            Col { label: "Incarnon", sort: Sort::Incarnon, width: 84.0, hint: "Built in, or unlocked with an Incarnon Genesis.", wide_only: false },
        ];
        // Reserve room for the name and cell padding before adding secondary stats.
        let visible = |c: &&Col| {
            if available >= 1250.0 {
                true
            } else if available >= 830.0 {
                !c.wide_only
            } else if available >= 590.0 {
                matches!(c.sort, Sort::Damage | Sort::Dps | Sort::Crit | Sort::Status | Sort::Incarnon)
            } else {
                matches!(c.sort, Sort::Damage | Sort::Dps | Sort::Crit)
            }
        };
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(130.0).clip(true));
        for c in ALL_COLS.iter().filter(visible) {
            table = table.column(Column::exact(c.width));
        }
        table
            .header(ROW_H, |mut h| {
                let (s, d) = (&mut self.sort, &mut self.descending);
                h.col(|ui| resort |= widgets::sort_header(ui, "Name", Sort::Name, s, d, false));
                for c in ALL_COLS.iter().filter(visible) {
                    // Text columns read left to right; numbers line up on the right.
                    let numeric = !matches!(c.sort, Sort::Kind | Sort::Incarnon);
                    let resp = h
                        .col(|ui| resort |= widgets::sort_header(ui, c.label, c.sort, s, d, numeric))
                        .1;
                    if !c.hint.is_empty() {
                        resp.on_hover_text(c.hint);
                    }
                }
            })
            .body(|body| {
                body.rows(34.0, self.view.len(), |mut row| {
                    let idx = self.view[row.index()];
                    let w = &weapons[idx];
                    row.set_selected(self.selected_idx == Some(idx));
                    row.col(|ui| {
                        ui.add(egui::Label::new(&w.name).truncate()).on_hover_text(&w.name);
                    });
                    let right = |ui: &mut egui::Ui, text: RichText| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(text.monospace());
                        });
                    };
                    for c in ALL_COLS.iter().filter(visible) {
                        row.col(|ui| match c.sort {
                            Sort::Kind => {
                                ui.label(RichText::new(w.kind).size(13.0).color(MUTED));
                            }
                            Sort::Damage => right(ui, RichText::new(num(w.damage, 1)).color(TINT)),
                            Sort::Dps => right(ui, RichText::new(opt(w.dps(), 0, ""))),
                            Sort::FireRate => right(ui, RichText::new(opt(w.fire_rate, 2, ""))),
                            Sort::Crit => right(ui, RichText::new(pct(w.crit_chance))),
                            Sort::CritMult => right(ui, RichText::new(opt(w.crit_mult, 2, "×"))),
                            Sort::Status => right(ui, RichText::new(pct(w.status))),
                            Sort::Multishot => right(ui, RichText::new(opt(w.multishot, 2, ""))),
                            Sort::Magazine => right(
                                ui,
                                RichText::new(w.magazine.map(fmt_num).unwrap_or_else(|| "–".into())),
                            ),
                            Sort::Reload => right(ui, RichText::new(opt(w.reload, 2, "s"))),
                            Sort::Mastery => right(
                                ui,
                                RichText::new(w.mastery.map(|m| m.to_string()).unwrap_or_else(|| "–".into())),
                            ),
                            Sort::MaxRank => {
                                let color = if w.max_rank >= 40 { widgets::RARE } else { MUTED };
                                right(ui, RichText::new(w.max_rank.to_string()).color(color));
                            }
                            Sort::Incarnon => {
                                if let Some(i) = w.incarnon {
                                    widgets::chip(ui, i.label(), widgets::GOOD);
                                }
                            }
                            Sort::Name => {}
                        });
                    }
                    if row.response().clicked() {
                        clicked = Some((idx, w.path.clone()));
                    }
                });
            });
        if let Some((idx, p)) = clicked {
            if self.selected_idx == Some(idx) {
                self.selected = None;
                self.selected_idx = None;
            } else {
                self.selected = Some(p);
                self.selected_idx = Some(idx);
            }
        }
        if resort {
            self.dirty = true;
        }
    }
}

fn kind_order(kind: &str) -> usize {
    KINDS.iter().position(|&k| k == kind).unwrap_or(KINDS.len())
}

/// Right-hand panel for one weapon: damage by type and the full stat list.
fn details(ui: &mut egui::Ui, w: &Weapon, icons: &mut Icons) {
    widgets::eyebrow(ui, w.kind);
    widgets::heading(ui, &w.name);
    if let Some(path) = &w.icon {
        icons::card(ui, icons, path, &w.name, f32::INFINITY);
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(i) = w.incarnon {
            widgets::chip(ui, &format!("Incarnon: {}", i.label()), widgets::GOOD);
        }
        if w.max_rank >= 40 {
            widgets::chip(ui, "Rank 40", widgets::RARE);
        }
        if w.tradable {
            widgets::chip(ui, "Tradable", widgets::ACCENT);
        }
    });
    ui.add_space(6.0);
    widgets::metrics(
        ui,
        &[
            ("Damage", num(w.damage, 1), TINT),
            ("Crit", pct(w.crit_chance), widgets::TEXT),
            ("Status", pct(w.status), widgets::TEXT),
        ],
    );

    if !w.breakdown.is_empty() {
        ui.add_space(10.0);
        widgets::eyebrow(ui, "Damage by type");
        let max = w.breakdown.iter().map(|&(_, x)| x).fold(0.0, f64::max);
        for &(i, x) in &w.breakdown {
            let color = damage_color(i);
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::hover());
            let p = ui.painter();
            let bar_left = rect.left() + 92.0;
            let bar_right = rect.right() - 58.0;
            p.text(
                rect.left_center(),
                egui::Align2::LEFT_CENTER,
                DAMAGE_TYPES[i],
                egui::FontId::proportional(13.5),
                color,
            );
            let track = egui::Rect::from_min_max(
                egui::pos2(bar_left, rect.center().y - 3.0),
                egui::pos2(bar_right, rect.center().y + 3.0),
            );
            p.rect_filled(track, 3.0, widgets::RAISED);
            let mut fill = track;
            fill.set_right(bar_left + (bar_right - bar_left) * (x / max) as f32);
            p.rect_filled(fill, 3.0, color);
            p.text(
                rect.right_center(),
                egui::Align2::RIGHT_CENTER,
                num(x, 1),
                egui::FontId::monospace(12.0),
                widgets::TEXT,
            );
        }
    }

    ui.add_space(10.0);
    widgets::eyebrow(ui, "Stats");
    let melee = w.magazine.is_none() && w.heavy_attack.is_some();
    let mut rows: Vec<(&str, String)> = vec![
        (if melee { "Attack speed" } else { "Fire rate" }, opt(w.fire_rate, 3, "")),
        ("Crit multiplier", opt(w.crit_mult, 2, "×")),
        ("Estimated DPS", opt(w.dps(), 0, "")),
    ];
    if w.dps() != w.burst_dps() {
        rows.push(("Burst DPS", opt(w.burst_dps(), 0, "")));
    }
    let mut add = |label: &'static str, value: Option<String>| {
        if let Some(v) = value {
            rows.push((label, v));
        }
    };
    add("Multishot", w.multishot.map(|x| num(x, 2)));
    add("Magazine", w.magazine.map(fmt_num));
    add("Reload", w.reload.map(|x| format!("{} s", num(x, 2))));
    add("Accuracy", w.accuracy.map(|x| num(x, 1)));
    add("Range", w.range.map(|x| format!("{} m", num(x, 2))));
    add("Heavy attack", w.heavy_attack.map(|x| num(x, 1)));
    add("Slam attack", w.slam.map(|x| num(x, 1)));
    add("Slide attack", w.slide.map(|x| num(x, 1)));
    add("Trigger", w.trigger.as_deref().map(title_case));
    add("Noise", w.noise.as_deref().map(title_case));
    add("Mastery rank", w.mastery.map(|m| m.to_string()));
    add("Max rank", Some(w.max_rank.to_string()));
    egui::Grid::new("weapon-stats")
        .num_columns(2)
        .spacing([16.0, 5.0])
        .show(ui, |ui| {
            for (label, value) in rows {
                ui.label(RichText::new(label).color(MUTED));
                ui.label(RichText::new(value).monospace());
                ui.end_row();
            }
        });
}

/// "SEMI" becomes "Semi".
fn title_case(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut c = lower.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_drop_trailing_zeros() {
        assert_eq!(num(24.0, 1), "24");
        assert_eq!(num(45.999996, 1), "46");
        assert_eq!(num(7.92, 2), "7.92");
        assert_eq!(pct(Some(0.083333)), "8.3%");
        assert_eq!(pct(None), "–");
        assert_eq!(title_case("ALARMING"), "Alarming");
    }
}
