//! App settings, saved as JSON next to the other app data, and the
//! settings dialog.

use std::path::PathBuf;

use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};

use super::{Tab, art, widgets};
use crate::bincache;
use widgets::MUTED;

/// Choices for how often the World tab downloads the world state.
const WORLD_INTERVALS: [(u64, &str); 4] = [
    (60, "Every minute"),
    (120, "Every 2 minutes"),
    (300, "Every 5 minutes"),
    (600, "Every 10 minutes"),
];

/// Choices for how often prices reload on their own. 0 turns it off.
const PRICE_INTERVALS: [(u64, &str); 5] = [
    (0, "Off"),
    (5 * 60, "Every 5 minutes"),
    (15 * 60, "Every 15 minutes"),
    (30 * 60, "Every 30 minutes"),
    (60 * 60, "Every hour"),
];

const ZOOMS: [f32; 6] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5];

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Every tab, in the order the top bar shows them.
    pub order: Vec<Tab>,
    /// Tabs left out of the top bar.
    pub hidden: Vec<Tab>,
    /// The tab to open at launch. `None` opens the last one used.
    pub start: Option<Tab>,
    pub last: Tab,
    pub zoom: f32,
    pub world_refresh_secs: u64,
    /// How often prices reload on their own, in seconds. 0 turns it off.
    pub price_refresh_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            order: Tab::ALL.to_vec(),
            hidden: Vec::new(),
            start: None,
            last: Tab::ALL[0],
            zoom: 1.0,
            world_refresh_secs: 120,
            price_refresh_secs: 0,
        }
    }
}

fn path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let mut s: Self = std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.repair();
        s
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            bincache::write_atomic(&path(), &json);
        }
    }

    /// Keeps `order` a permutation of every tab after a file from an older
    /// version, and at least one tab visible.
    fn repair(&mut self) {
        let mut order = Vec::with_capacity(Tab::ALL.len());
        for t in self.order.iter().chain(Tab::ALL.iter()) {
            if !order.contains(t) {
                order.push(*t);
            }
        }
        self.order = order;
        self.hidden.dedup();
        if self.hidden.len() >= Tab::ALL.len() {
            self.hidden.clear();
        }
        if self.start.is_some_and(|t| self.hidden.contains(&t)) {
            self.start = None;
        }
        if !self.zoom.is_finite() || !(0.5..=2.0).contains(&self.zoom) {
            self.zoom = 1.0;
        }
        if self.world_refresh_secs < 30 {
            self.world_refresh_secs = 120;
        }
    }

    pub fn visible(&self) -> impl Iterator<Item = Tab> + '_ {
        self.order.iter().copied().filter(|t| !self.hidden.contains(t))
    }

    pub fn start_tab(&self) -> Tab {
        let t = self.start.unwrap_or(self.last);
        if self.hidden.contains(&t) {
            self.visible().next().unwrap_or(Tab::ALL[0])
        } else {
            t
        }
    }
}

/// What the dialog asks the app to do besides changing settings.
#[derive(Default)]
pub struct Actions {
    pub update_names: bool,
    pub update_prices: bool,
    pub auto_sync: Option<bool>,
    pub close: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    General,
    Tabs,
    Live,
    Data,
}

impl Page {
    const ALL: [(Self, &'static str, art::Icon); 4] = [
        (Self::General, "General", art::Icon::Gear),
        (Self::Tabs, "Tabs", art::Icon::Grid),
        (Self::Live, "Live data", art::Icon::Planet),
        (Self::Data, "Downloads", art::Icon::Trend),
    ];
}

/// Shows the settings dialog over a darkened app. Returns whether the
/// settings changed, and what else to do.
pub fn dialog(ctx: &egui::Context, s: &mut Settings, auto_sync: bool) -> (bool, Actions) {
    let mut changed = false;
    let mut actions = Actions::default();
    let page_id = egui::Id::unique("settings-page");
    let mut page = ctx.data(|d| d.get_temp::<Page>(page_id)).unwrap_or(Page::General);
    let screen = ctx.content_rect().size();
    let size = egui::vec2((screen.x - 80.0).clamp(420.0, 780.0), (screen.y - 120.0).clamp(300.0, 560.0));
    let response = egui::Modal::new(egui::Id::unique("settings"))
        .backdrop_color(egui::Color32::from_black_alpha(170))
        .frame(
            egui::Frame::new()
                .fill(widgets::BG)
                .stroke(egui::Stroke::new(1.0, widgets::LINE))
                .corner_radius(12.0)
                .inner_margin(egui::Margin::ZERO),
        )
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let side = egui::Rect::from_min_size(rect.min, egui::vec2(SIDEBAR_W, rect.height()));
            ui.painter().rect_filled(
                side,
                egui::CornerRadius { nw: 12, sw: 12, ne: 0, se: 0 },
                widgets::PANEL,
            );
            ui.painter().vline(side.right(), side.y_range(), egui::Stroke::new(1.0, widgets::LINE));

            // Sidebar: the page list.
            let mut nav = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(side.shrink2(egui::vec2(12.0, 18.0)))
                    .layout(egui::Layout::top_down_justified(egui::Align::LEFT)),
            );
            nav.spacing_mut().item_spacing.y = 4.0;
            nav.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("Settings").font(widgets::display_font(22.0)));
            });
            nav.add_space(16.0);
            for (p, label, glyph) in Page::ALL {
                if nav_item(&mut nav, label, glyph, page == p) {
                    page = p;
                }
            }

            // Content: the page title, then its settings.
            let body = egui::Rect::from_min_max(egui::pos2(side.right() + 1.0, rect.top()), rect.max)
                .shrink2(egui::vec2(24.0, 18.0));
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(body)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            let (title, blurb) = match page {
                Page::General => ("General", "How Inframe starts and looks."),
                Page::Tabs => ("Tabs", "Which tabs the top bar shows, and in what order."),
                Page::Live => ("Live data", "Data Inframe keeps current while it runs."),
                Page::Data => ("Downloads", "Fetch the item and price data again."),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).font(widgets::display_font(22.0)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("✕").on_hover_text("Close (Esc)").clicked() {
                        actions.close = true;
                    }
                });
            });
            ui.label(RichText::new(blurb).color(MUTED));
            ui.add_space(14.0);
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(&mut ui, |ui| match page {
                    Page::General => {
                        changed |= start_tab(ui, s);
                        changed |= display(ui, s);
                    }
                    Page::Tabs => changed |= tabs_section(ui, s),
                    Page::Live => {
                        changed |= world(ui, s);
                        changed |= prices(ui, s);
                        let mut sync = auto_sync;
                        row(
                            ui,
                            "Update listings after trades",
                            "Lower or remove your warframe.market sell orders for items you trade away.",
                            |ui| {
                                if ui.checkbox(&mut sync, "").changed() {
                                    actions.auto_sync = Some(sync);
                                }
                            },
                        );
                    }
                    Page::Data => {
                        row(
                            ui,
                            "Item names",
                            "Download the item data again, for items added in a game update.",
                            |ui| {
                                if ui.button("Update now").clicked() {
                                    actions.update_names = true;
                                }
                            },
                        );
                        row(ui, "Prices", "Download the daily price file again.", |ui| {
                            if ui.button("Update now").clicked() {
                                actions.update_prices = true;
                            }
                        });
                    }
                });
        });
    ctx.data_mut(|d| d.insert_temp(page_id, page));
    if response.should_close() {
        actions.close = true;
    }
    (changed, actions)
}

const SIDEBAR_W: f32 = 190.0;

fn nav_item(ui: &mut egui::Ui, label: &str, glyph: art::Icon, active: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    if active || resp.hovered() {
        let fill = if active { widgets::ACCENT.linear_multiply(0.16) } else { widgets::RAISED };
        ui.painter().rect_filled(r, 6.0, fill);
    }
    let color = if active { widgets::ACCENT } else { MUTED };
    art::icon(ui.painter(), egui::pos2(r.left() + 18.0, r.center().y), 15.0, glyph, color);
    ui.painter().text(
        egui::pos2(r.left() + 36.0, r.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(15.0),
        if active { widgets::TEXT } else { MUTED },
    );
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// One setting: its name and a hint on the left, its control on the right.
fn row(ui: &mut egui::Ui, title: &str, hint: &str, control: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(widgets::PANEL)
        .stroke(egui::Stroke::new(1.0, widgets::LINE))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let full = ui.available_width();
            let text_w = (full - 220.0).max(160.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(text_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(text_w);
                        ui.label(RichText::new(title).strong());
                        ui.add(egui::Label::new(RichText::new(hint).size(12.5).color(MUTED)).wrap());
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
            });
        });
    ui.add_space(8.0);
}

fn world(ui: &mut egui::Ui, s: &mut Settings) -> bool {
    let mut changed = false;
    row(ui, "World state refresh", "How often the World tab downloads fissures, sorties and the rest while it is open.", |ui| {
        let current = WORLD_INTERVALS
            .iter()
            .find(|(secs, _)| *secs == s.world_refresh_secs)
            .map_or("Custom", |(_, l)| l);
        egui::ComboBox::from_id_salt("world-refresh")
            .selected_text(current)
            .width(150.0)
            .show_ui(ui, |ui| {
                for (secs, label) in WORLD_INTERVALS {
                    changed |= ui.selectable_value(&mut s.world_refresh_secs, secs, label).changed();
                }
            });
    });
    changed
}

fn prices(ui: &mut egui::Ui, s: &mut Settings) -> bool {
    let mut changed = false;
    row(
        ui,
        "Price refresh",
        "How often market prices and the live orders in detail panels reload on their own. F5 reloads them any time.",
        |ui| {
            let current = PRICE_INTERVALS
                .iter()
                .find(|(secs, _)| *secs == s.price_refresh_secs)
                .map_or("Custom", |(_, l)| l);
            egui::ComboBox::from_id_salt("price-refresh")
                .selected_text(current)
                .width(150.0)
                .show_ui(ui, |ui| {
                    for (secs, label) in PRICE_INTERVALS {
                        changed |= ui.selectable_value(&mut s.price_refresh_secs, secs, label).changed();
                    }
                });
        },
    );
    changed
}

fn tabs_section(ui: &mut egui::Ui, s: &mut Settings) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Shown tabs appear left to right in this order.").size(12.5).color(MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Reset").on_hover_text("Default order, all tabs shown").clicked() {
                s.order = Tab::ALL.to_vec();
                s.hidden.clear();
                changed = true;
            }
        });
    });
    ui.add_space(4.0);
    let n = s.order.len();
    let mut swap = None;
    for i in 0..n {
        let tab = s.order[i];
        let (label, glyph) = tab.nav();
        let shown = !s.hidden.contains(&tab);
        egui::Frame::new()
            .fill(widgets::RAISED.linear_multiply(if shown { 1.0 } else { 0.5 }))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{:>2}", i + 1)).monospace().color(MUTED));
                    let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 24.0), egui::Sense::hover());
                    art::icon(
                        ui.painter(),
                        r.center(),
                        15.0,
                        glyph,
                        if shown { tab.tint() } else { MUTED },
                    );
                    ui.label(RichText::new(label).color(if shown { widgets::TEXT } else { MUTED }));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(i + 1 < n, egui::Button::new("⬇").small())
                            .on_hover_text("Move right")
                            .clicked()
                        {
                            swap = Some((i, i + 1));
                        }
                        if ui
                            .add_enabled(i > 0, egui::Button::new("⬆").small())
                            .on_hover_text("Move left")
                            .clicked()
                        {
                            swap = Some((i - 1, i));
                        }
                        let mut on = shown;
                        let last_visible = shown && s.hidden.len() + 1 >= n;
                        if ui
                            .add_enabled(!last_visible, egui::Checkbox::new(&mut on, "Show"))
                            .changed()
                        {
                            if on {
                                s.hidden.retain(|t| *t != tab);
                            } else {
                                s.hidden.push(tab);
                                if s.start == Some(tab) {
                                    s.start = None;
                                }
                            }
                            changed = true;
                        }
                    });
                });
            });
        ui.add_space(2.0);
    }
    if let Some((a, b)) = swap {
        s.order.swap(a, b);
        changed = true;
    }
    changed
}

fn start_tab(ui: &mut egui::Ui, s: &mut Settings) -> bool {
    let mut changed = false;
    row(ui, "Open on launch", "The tab Inframe shows when it starts.", |ui| {
        let text = s.start.map_or("Last tab used", |t| t.nav().0);
        egui::ComboBox::from_id_salt("start-tab")
            .selected_text(text)
            .width(150.0)
            .show_ui(ui, |ui| {
                changed |= ui.selectable_value(&mut s.start, None, "Last tab used").changed();
                let tabs: Vec<_> = s.visible().collect();
                for t in tabs {
                    changed |= ui.selectable_value(&mut s.start, Some(t), t.nav().0).changed();
                }
            });
    });
    changed
}

fn display(ui: &mut egui::Ui, s: &mut Settings) -> bool {
    let mut changed = false;
    row(ui, "Interface scale", "Size of text and controls. Ctrl + and Ctrl - also work.", |ui| {
        egui::ComboBox::from_id_salt("zoom")
            .selected_text(format!("{:.0}%", s.zoom * 100.0))
            .width(150.0)
            .show_ui(ui, |ui| {
                for z in ZOOMS {
                    if ui
                        .selectable_label((s.zoom - z).abs() < 0.01, format!("{:.0}%", z * 100.0))
                        .clicked()
                    {
                        s.zoom = z;
                        changed = true;
                    }
                }
            });
    });
    changed
}

