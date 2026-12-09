mod inventory_tab;
mod planner_tab;
mod relics_tab;
mod rewards_panel;
mod sets_tab;
mod stats_tab;
mod widgets;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, RichText};
use serde_json::Value;

use crate::api::{self, Fetcher};
use crate::catalog::Catalog;
use crate::inventory::{self, Inventory};
use crate::market::{self, LiveOrders, PriceBook};
use crate::model::{MarketKey, Model};
use crate::rewards;
use widgets::{ACCENT, BAD, MUTED};

enum Job {
    Catalog(Result<Catalog, String>),
    Prices(Result<PriceBook, String>),
    Inventory(Result<Value, String>, Source),
    Orders(MarketKey, Result<LiveOrders, String>),
    Reward(rewards::Event),
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Game,
    Disk,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Inventory,
    Relics,
    Sets,
    Planner,
    Stats,
}

pub enum Live {
    Loading,
    Done(LiveOrders),
    Failed(String),
}

/// State the tabs share: data, live order lookups, and pending actions.
pub struct Shared {
    pub model: Option<Model>,
    pub prices_date: Option<String>,
    pub prices_loading: bool,
    live: HashMap<MarketKey, Live>,
    /// The item whose live orders the detail panel wants, and since when.
    wanted: Option<(MarketKey, Instant)>,
}

impl Shared {
    /// Asks for live orders of an item. The request goes out once the
    /// selection has stayed put briefly, so arrow-key browsing stays under
    /// warframe.market's rate limit.
    pub fn want_orders(&mut self, key: &MarketKey) -> Option<&Live> {
        self.request_orders(key);
        self.live.get(key)
    }

    /// Like `want_orders`, without borrowing the result, for callers that
    /// read the model at the same time. Read the answer with `orders`.
    pub fn request_orders(&mut self, key: &MarketKey) {
        if !self.live.contains_key(key)
            && self.wanted.as_ref().is_none_or(|(k, _)| k != key)
        {
            self.wanted = Some((key.clone(), Instant::now()));
        }
    }

    pub fn orders(&self, key: &MarketKey) -> Option<&Live> {
        self.live.get(key)
    }
}

pub struct App {
    tx: Sender<Job>,
    rx: Receiver<Job>,
    catalog: Option<Catalog>,
    prices: Option<PriceBook>,
    raw: Option<Value>,
    inv: Option<Inventory>,
    shared: Shared,
    busy: Option<&'static str>,
    error: Option<String>,
    updated: Option<(SystemTime, Source)>,
    fetcher: Arc<Mutex<Fetcher>>,
    tab: Tab,
    inventory_tab: inventory_tab::State,
    relics_tab: relics_tab::State,
    sets_tab: sets_tab::State,
    planner_tab: planner_tab::State,
    /// Reward names mapped to their paths, set once the watcher runs.
    reward_paths: Option<HashMap<String, String>>,
    reward_screen: Option<rewards_panel::Screen>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        widgets::style(&cc.egui_ctx);
        let (tx, rx) = channel();
        let mut app = Self {
            tx,
            rx,
            catalog: None,
            prices: None,
            raw: None,
            inv: None,
            shared: Shared {
                model: None,
                prices_date: None,
                prices_loading: false,
                live: HashMap::new(),
                wanted: None,
            },
            busy: None,
            error: None,
            updated: None,
            fetcher: Arc::default(),
            tab: Tab::Inventory,
            inventory_tab: Default::default(),
            relics_tab: Default::default(),
            sets_tab: Default::default(),
            planner_tab: Default::default(),
            reward_paths: None,
            reward_screen: None,
        };
        app.load_catalog(false, &cc.egui_ctx);
        app.load_prices(false, &cc.egui_ctx);
        app
    }

    fn spawn(&self, ctx: &egui::Context, f: impl FnOnce() -> Job + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    fn load_catalog(&mut self, refresh: bool, ctx: &egui::Context) {
        self.busy = Some(if refresh {
            "Downloading item data"
        } else {
            "Loading item data"
        });
        self.spawn(ctx, move || {
            Job::Catalog(Catalog::load(refresh).map_err(|e| format!("{e:#}")))
        });
    }

    fn load_prices(&mut self, refresh: bool, ctx: &egui::Context) {
        self.shared.prices_loading = true;
        self.spawn(ctx, move || {
            Job::Prices(PriceBook::load(refresh).map_err(|e| format!("{e:#}")))
        });
    }

    fn fetch(&mut self, ctx: &egui::Context) {
        self.busy = Some("Reading your session from the game");
        self.error = None;
        let fetcher = self.fetcher.clone();
        self.spawn(ctx, move || {
            let res = fetcher.lock().unwrap().fetch().map_err(|e| format!("{e:#}"));
            Job::Inventory(res, Source::Game)
        });
    }

    fn load_saved(&mut self, ctx: &egui::Context) {
        self.spawn(ctx, || {
            Job::Inventory(api::load_saved().map_err(|e| format!("{e:#}")), Source::Disk)
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(job) = self.rx.try_recv() {
            match job {
                Job::Catalog(res) => {
                    self.busy = None;
                    match res {
                        Ok(c) => {
                            self.start_reward_watcher(&c, ctx);
                            self.catalog = Some(c);
                            if self.raw.is_none() {
                                self.load_saved(ctx);
                            }
                            self.reparse();
                        }
                        Err(e) => self.error = Some(format!("Item data: {e}")),
                    }
                }
                Job::Prices(res) => {
                    self.shared.prices_loading = false;
                    match res {
                        Ok(p) => {
                            self.shared.prices_date = Some(p.date.clone());
                            self.prices = Some(p);
                            self.rebuild_model();
                        }
                        Err(e) => self.error = Some(format!("Prices: {e}")),
                    }
                }
                Job::Inventory(Ok(v), source) => {
                    self.busy = None;
                    self.raw = Some(v);
                    let mut when = SystemTime::now();
                    if source == Source::Disk
                        && let Ok(t) = std::fs::metadata(api::saved_inventory_path())
                            .and_then(|m| m.modified())
                    {
                        when = t;
                    }
                    self.updated = Some((when, source));
                    self.reparse();
                }
                // No saved copy on first start is normal.
                Job::Inventory(Err(_), Source::Disk) => self.busy = None,
                Job::Inventory(Err(e), Source::Game) => {
                    self.busy = None;
                    self.error = Some(e);
                }
                Job::Orders(key, res) => {
                    let live = match res {
                        Ok(o) => Live::Done(o),
                        Err(e) => Live::Failed(e),
                    };
                    self.shared.live.insert(key, live);
                }
                Job::Reward(event) => {
                    use rewards_panel::Screen;
                    self.reward_screen = match event {
                        rewards::Event::Opened => Some(Screen::Reading),
                        rewards::Event::Choices(c) => Some(Screen::Choices(c)),
                        rewards::Event::NotFound => Some(Screen::NotFound),
                        rewards::Event::Closed => None,
                    };
                }
            }
        }

        // Send the debounced live order request.
        if let Some((key, since)) = &self.shared.wanted {
            let wait = Duration::from_millis(350);
            if since.elapsed() >= wait {
                let key = key.clone();
                self.shared.wanted = None;
                self.shared.live.insert(key.clone(), Live::Loading);
                self.spawn(ctx, move || {
                    let res = market::live_orders(&key.slug, key.rank, key.subtype)
                        .map_err(|e| format!("{e:#}"));
                    Job::Orders(key, res)
                });
            } else {
                ctx.request_repaint_after(wait - since.elapsed());
            }
        }
    }

    /// Starts watching for relic reward screens. Runs once; a later
    /// "Update item names" keeps the names it started with.
    fn start_reward_watcher(&mut self, cat: &Catalog, ctx: &egui::Context) {
        if self.reward_paths.is_some() {
            return;
        }
        let paths = cat.reward_paths_by_name();
        let names = paths.keys().cloned().collect();
        self.reward_paths = Some(paths);
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        rewards::watch(names, move |event| {
            let _ = tx.send(Job::Reward(event));
            ctx.request_repaint();
        });
    }

    fn reparse(&mut self) {
        if let (Some(raw), Some(cat)) = (&self.raw, &self.catalog) {
            self.inv = Some(inventory::parse(raw, cat));
            self.rebuild_model();
        }
    }

    fn rebuild_model(&mut self) {
        if let (Some(inv), Some(cat)) = (&self.inv, &self.catalog) {
            self.shared.model = Some(Model::new(inv, cat, self.prices.as_ref()));
            self.inventory_tab.dirty = true;
            self.relics_tab.dirty = true;
            self.sets_tab.dirty = true;
            self.planner_tab.dirty = true;
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("INFRAME").size(20.0).strong().color(ACCENT));
            ui.add_space(16.0);
            for (tab, label) in [
                (Tab::Inventory, "Inventory"),
                (Tab::Relics, "Relics"),
                (Tab::Sets, "Prime sets"),
                (Tab::Planner, "Planner"),
                (Tab::Stats, "Stats"),
            ] {
                if widgets::tab_button(ui, label, self.tab == tab).clicked() {
                    self.tab = tab;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can = self.busy.is_none() && self.catalog.is_some();
                let refresh = ui
                    .add_enabled(can, widgets::primary_button("Refresh from game"))
                    .on_hover_text("Reads your session from the running game and downloads your inventory. Shortcut: F5");
                if refresh.clicked() {
                    self.fetch(&ctx);
                }
                ui.menu_button("⋯", |ui| {
                    if ui.button("Update item names").clicked() {
                        self.load_catalog(true, &ctx);
                        ui.close();
                    }
                    if ui.button("Update prices").clicked() {
                        self.load_prices(true, &ctx);
                        ui.close();
                    }
                });
                ui.add_space(12.0);
                self.status(ui);
            });
        });

        if let Some(e) = self.error.clone() {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(BAD.linear_multiply(0.15))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&e).color(BAD));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                self.error = None;
                            }
                        });
                    });
                });
        }
        ui.add_space(8.0);
    }

    fn status(&self, ui: &mut egui::Ui) {
        if let Some(msg) = self.busy {
            ui.label(RichText::new(msg).color(MUTED));
            ui.spinner();
            return;
        }
        let mut parts = Vec::new();
        if let Some((t, src)) = self.updated {
            parts.push(match src {
                Source::Game => format!("Inventory updated {}", widgets::ago(t)),
                Source::Disk => format!("Saved inventory from {}", widgets::ago(t)),
            });
        }
        if self.shared.prices_loading {
            parts.push("Loading prices".into());
        } else if let Some(d) = &self.shared.prices_date {
            parts.push(format!("Prices from {d}"));
        }
        // Newest first reads better right-aligned, so lay the lines out top-down.
        ui.vertical(|ui| {
            for p in parts {
                ui.label(RichText::new(p).size(12.5).color(MUTED));
            }
        });
    }

    fn empty_state(&self, ui: &mut egui::Ui) {
        ui.add_space(80.0);
        ui.vertical_centered(|ui| {
            if self.busy.is_some() {
                ui.spinner();
                return;
            }
            ui.label(RichText::new("No inventory yet").size(18.0).strong());
            ui.add_space(6.0);
            ui.label(
                RichText::new("Start Warframe and log in, then press Refresh from game.")
                    .color(MUTED),
            );
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);

        let refresh = ctx.input(|i| i.key_pressed(egui::Key::F5));
        if refresh && self.busy.is_none() && self.catalog.is_some() {
            self.fetch(&ctx);
        }

        egui::Panel::top("header")
            .frame(widgets::header_frame())
            .show(ui, |ui| self.header(ui));

        if let (Some(screen), Some(paths), Some(cat)) =
            (&self.reward_screen, &self.reward_paths, &self.catalog)
        {
            let mut dismissed = false;
            egui::Panel::top("rewards")
                .frame(widgets::header_frame())
                .show(ui, |ui| {
                    dismissed = rewards_panel::show(
                        ui,
                        screen,
                        paths,
                        cat,
                        self.prices.as_ref(),
                        self.shared.model.as_ref(),
                    );
                });
            if dismissed {
                self.reward_screen = None;
            }
        }

        if self.shared.model.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.empty_state(ui));
            return;
        }

        match self.tab {
            Tab::Inventory => self.inventory_tab.show(ui, &mut self.shared),
            Tab::Relics => self.relics_tab.show(ui, &mut self.shared),
            Tab::Sets => self.sets_tab.show(ui, &mut self.shared),
            Tab::Planner => self.planner_tab.show(ui, &mut self.shared),
            Tab::Stats => {
                if let (Some(inv), Some(model)) = (&self.inv, &self.shared.model) {
                    stats_tab::show(ui, &inv.summary, model);
                }
            }
        }
    }
}
