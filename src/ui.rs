use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};
use serde_json::Value;

use crate::api::{self, Fetcher};
use crate::catalog::Catalog;
use crate::inventory::{self, Inventory, Row};

const GOLD: Color32 = Color32::from_rgb(0xd8, 0xb8, 0x6a);
const MUTED: Color32 = Color32::from_rgb(0x8a, 0x8f, 0x98);
const TRADE: Color32 = Color32::from_rgb(0x6c, 0xc4, 0x9a);

enum Job {
    Catalog(Result<Catalog, String>),
    Inventory(Result<Value, String>, Source),
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Game,
    Disk,
}

#[derive(Clone, Copy, PartialEq)]
enum SortKey {
    Name,
    Category,
    Rank,
    Count,
}

pub struct App {
    tx: Sender<Job>,
    rx: Receiver<Job>,
    catalog: Option<Catalog>,
    raw: Option<Value>,
    inv: Option<Inventory>,
    /// Indices into `inv.rows` that pass the current filters, in display order.
    view: Vec<usize>,
    dirty: bool,
    busy: Option<&'static str>,
    status: String,
    error: Option<String>,
    updated: Option<(SystemTime, Source)>,

    search: String,
    category: Option<&'static str>,
    tradable_only: bool,
    sort: SortKey,
    descending: bool,
    fetch_wanted: bool,
    fetcher: Arc<Mutex<Fetcher>>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        style(&cc.egui_ctx);
        let (tx, rx) = channel();
        let mut app = Self {
            tx,
            rx,
            catalog: None,
            raw: None,
            inv: None,
            view: Vec::new(),
            dirty: false,
            busy: None,
            status: String::new(),
            error: None,
            updated: None,
            search: String::new(),
            category: None,
            tradable_only: false,
            sort: SortKey::Name,
            descending: false,
            fetch_wanted: false,
            fetcher: Arc::default(),
        };
        app.load_catalog(false, cc.egui_ctx.clone());
        app
    }

    fn load_catalog(&mut self, refresh: bool, ctx: egui::Context) {
        self.busy = Some(if refresh {
            "Downloading item data…"
        } else {
            "Loading item data…"
        });
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = Catalog::load(refresh).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Job::Catalog(res));
            ctx.request_repaint();
        });
    }

    fn fetch(&mut self, ctx: egui::Context) {
        self.busy = Some("Reading session from the game and downloading inventory…");
        self.error = None;
        let tx = self.tx.clone();
        let fetcher = self.fetcher.clone();
        std::thread::spawn(move || {
            let res = fetcher.lock().unwrap().fetch().map_err(|e| format!("{e:#}"));
            let _ = tx.send(Job::Inventory(res, Source::Game));
            ctx.request_repaint();
        });
    }

    fn load_saved(&mut self, ctx: egui::Context) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = api::load_saved().map_err(|e| format!("{e:#}"));
            let _ = tx.send(Job::Inventory(res, Source::Disk));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(job) = self.rx.try_recv() {
            self.busy = None;
            match job {
                Job::Catalog(Ok(c)) => {
                    self.status = format!("{} items known", c.len());
                    self.catalog = Some(c);
                    if self.raw.is_none() {
                        self.load_saved(ctx.clone());
                    }
                    self.reparse();
                }
                Job::Catalog(Err(e)) => self.error = Some(format!("Item data: {e}")),
                Job::Inventory(Ok(v), source) => {
                    self.raw = Some(v);
                    self.updated = Some((SystemTime::now(), source));
                    if source == Source::Disk {
                        let path = api::saved_inventory_path();
                        if let Ok(t) = std::fs::metadata(&path).and_then(|m| m.modified()) {
                            self.updated = Some((t, source));
                        }
                    }
                    self.reparse();
                }
                // A missing saved copy on first start is normal, not an error.
                Job::Inventory(Err(_), Source::Disk) => {}
                Job::Inventory(Err(e), Source::Game) => self.error = Some(e),
            }
        }
    }

    fn reparse(&mut self) {
        if let (Some(raw), Some(cat)) = (&self.raw, &self.catalog) {
            self.inv = Some(inventory::parse(raw, cat));
            self.dirty = true;
        }
    }

    fn rebuild_view(&mut self) {
        self.dirty = false;
        let Some(inv) = &self.inv else {
            self.view.clear();
            return;
        };
        let terms: Vec<String> = self
            .search
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut view: Vec<usize> = inv
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                (!self.tradable_only || r.tradable)
                    && self.category.is_none_or(|c| c == r.category)
                    && matches(r, &terms)
            })
            .map(|(i, _)| i)
            .collect();
        let rows = &inv.rows;
        view.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            let ord = match self.sort {
                SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortKey::Category => a.category.cmp(b.category),
                SortKey::Rank => a.rank.cmp(&b.rank),
                SortKey::Count => a.count.cmp(&b.count),
            }
            .then_with(|| a.name.cmp(&b.name));
            if self.descending { ord.reverse() } else { ord }
        });
        self.view = view;
    }
}

fn matches(r: &Row, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let name = r.name.to_lowercase();
    terms.iter().all(|t| name.contains(t.as_str()))
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.visuals.selection.bg_fill = GOLD.linear_multiply(0.35);
        s.visuals.hyperlink_color = GOLD;
    });
}

fn fmt_num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn ago(t: SystemTime) -> String {
    let secs = t.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if self.fetch_wanted {
            self.fetch_wanted = false;
            self.fetch(ctx.clone());
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) && self.busy.is_none() {
            self.fetch(ctx.clone());
        }

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("INFRAME").strong().size(18.0).color(GOLD));
                ui.separator();
                let can = self.busy.is_none() && self.catalog.is_some();
                if ui
                    .add_enabled(can, egui::Button::new("Refresh from game"))
                    .on_hover_text("Reads the session from the running game and downloads the inventory (F5)")
                    .clicked()
                {
                    self.fetch_wanted = true;
                }
                if ui
                    .add_enabled(self.busy.is_none(), egui::Button::new("Update item data"))
                    .on_hover_text("Downloads item names again, after a game update")
                    .clicked()
                {
                    self.load_catalog(true, ctx.clone());
                }
                if let Some(msg) = self.busy {
                    ui.spinner();
                    ui.label(RichText::new(msg).color(MUTED));
                } else if let Some((t, src)) = self.updated {
                    let from = match src {
                        Source::Game => "from game",
                        Source::Disk => "saved copy",
                    };
                    ui.label(RichText::new(format!("Inventory {}, {from}", ago(t))).color(MUTED));
                }
            });
            if let Some(inv) = &self.inv {
                let s = &inv.summary;
                ui.horizontal(|ui| {
                    for (label, value) in [
                        ("Platinum", s.platinum),
                        ("Credits", s.credits),
                        ("Endo", s.endo),
                        ("Aya", s.aya),
                        ("Trades left", s.trades_left),
                        ("MR", s.mastery_rank),
                    ] {
                        ui.label(RichText::new(label).color(MUTED));
                        ui.label(RichText::new(fmt_num(value)).monospace().strong());
                        ui.add_space(10.0);
                    }
                });
            }
            if let Some(e) = &self.error {
                ui.colored_label(Color32::from_rgb(0xe0, 0x6c, 0x6c), e);
            }
            ui.add_space(4.0);
        });

        egui::Panel::left("cats")
            .resizable(false)
            .exact_size(190.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                if ui.checkbox(&mut self.tradable_only, "Tradable only").changed() {
                    self.dirty = true;
                }
                ui.separator();
                let Some(inv) = &self.inv else { return };
                let mut counts: Vec<(&'static str, usize)> = Vec::new();
                for r in &inv.rows {
                    if self.tradable_only && !r.tradable {
                        continue;
                    }
                    match counts.iter_mut().find(|(c, _)| *c == r.category) {
                        Some((_, n)) => *n += 1,
                        None => counts.push((r.category, 1)),
                    }
                }
                counts.sort();
                let total: usize = counts.iter().map(|(_, n)| n).sum();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let mut pick = |ui: &mut egui::Ui, cat: Option<&'static str>, label: &str, n: usize| {
                        let text = format!("{label}  {n}");
                        if ui.selectable_label(self.category == cat, text).clicked() {
                            self.category = cat;
                            self.dirty = true;
                        }
                    };
                    pick(ui, None, "All", total);
                    for (c, n) in counts {
                        pick(ui, Some(c), c, n);
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search items  (Ctrl+F)")
                    .desired_width(f32::INFINITY),
            );
            if resp.changed() {
                self.dirty = true;
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
                resp.request_focus();
            }
            if self.dirty {
                self.rebuild_view();
            }

            let Some(inv) = &self.inv else {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No inventory yet").size(16.0));
                    ui.label(
                        RichText::new("Start Warframe, log in, then press Refresh from game.")
                            .color(MUTED),
                    );
                });
                return;
            };
            ui.label(RichText::new(format!("{} entries", self.view.len())).color(MUTED));

            let mut clicked = None;
            let row_h = 22.0;
            TableBuilder::new(ui)
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::remainder().at_least(240.0).clip(true))
                .column(Column::exact(170.0))
                .column(Column::exact(60.0))
                .column(Column::exact(110.0))
                .column(Column::exact(80.0))
                .header(row_h, |mut h| {
                    for (key, label) in [
                        (Some(SortKey::Name), "Name"),
                        (Some(SortKey::Category), "Category"),
                        (Some(SortKey::Rank), "Rank"),
                        (Some(SortKey::Count), "Count"),
                        (None, "Tradable"),
                    ] {
                        h.col(|ui| {
                            let arrow = match key {
                                Some(k) if k == self.sort && self.descending => " ▼",
                                Some(k) if k == self.sort => " ▲",
                                _ => "",
                            };
                            let r = ui.add(
                                egui::Label::new(RichText::new(format!("{label}{arrow}")).strong())
                                    .sense(egui::Sense::click()),
                            );
                            if let Some(k) = key
                                && r.clicked()
                            {
                                clicked = Some(k);
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(row_h, self.view.len(), |mut row| {
                        let r = &inv.rows[self.view[row.index()]];
                        row.col(|ui| {
                            ui.label(&r.name).on_hover_text(&r.path);
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(r.category).color(MUTED));
                        });
                        row.col(|ui| {
                            if let Some(rank) = r.rank {
                                ui.label(RichText::new(rank.to_string()).monospace());
                            }
                        });
                        row.col(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(fmt_num(r.count)).monospace());
                            });
                        });
                        row.col(|ui| {
                            if r.tradable {
                                ui.label(RichText::new("yes").color(TRADE));
                            }
                        });
                    });
                });

            if let Some(k) = clicked {
                if self.sort == k {
                    self.descending = !self.descending;
                } else {
                    self.sort = k;
                    self.descending = k == SortKey::Count;
                }
                self.dirty = true;
            }
        });
    }
}
