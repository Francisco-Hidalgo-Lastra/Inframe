mod art;
mod icons;
mod inventory_tab;
mod market_tab;
mod relics_tab;
mod rewards_panel;
mod sets_tab;
mod stats_tab;
mod weapons_tab;
mod widgets;
mod world_tab;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use serde_json::Value;

use crate::api::{self, Fetcher};
use crate::catalog::Catalog;
use crate::inventory::{self, Inventory};
use crate::market::{self, LiveOrders, PriceBook};
use crate::model::{MarketKey, Model};
use crate::rewards;
use crate::trends::History;
use crate::world::{self, World};
use widgets::{ACCENT, BAD, MUTED};

enum Job {
    Catalog(Result<Catalog, String>),
    Prices(Result<PriceBook, String>),
    Inventory(Result<Value, String>, Source),
    Orders(MarketKey, Result<LiveOrders, String>),
    Reward(rewards::Event),
    History(Result<History, String>),
    World(Result<(Arc<world::Names>, World), String>),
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
    World,
    Market,
    Weapons,
    Stats,
}

impl Tab {
    const ALL: [Self; 7] = [
        Self::Inventory,
        Self::Relics,
        Self::Sets,
        Self::World,
        Self::Market,
        Self::Weapons,
        Self::Stats,
    ];

    fn nav(self) -> (&'static str, art::Icon) {
        match self {
            Self::Inventory => ("Inventory", art::Icon::Box),
            Self::Relics => ("Relics", art::Icon::Relic),
            Self::Sets => ("Prime sets", art::Icon::Layers),
            Self::World => ("World", art::Icon::Planet),
            Self::Market => ("Market", art::Icon::Trend),
            Self::Weapons => ("Weapons", art::Icon::Bolt),
            Self::Stats => ("Stats", art::Icon::Bars),
        }
    }

    fn tint(self) -> egui::Color32 {
        match self {
            Self::Inventory | Self::Stats => ACCENT,
            Self::Relics => widgets::GOOD,
            Self::Sets => widgets::RARE,
            Self::Market => market_tab::TINT,
            Self::Weapons => weapons_tab::TINT,
            Self::World => world_tab::TINT,
        }
    }
}

pub enum Live {
    Loading,
    Done(LiveOrders),
    Failed(String),
}

/// State the tabs share: data, live order lookups, and pending actions.
pub struct Shared {
    pub model: Option<Model>,
    pub prices_loading: bool,
    live: HashMap<MarketKey, Live>,
    /// The item whose live orders the detail panel wants, and since when.
    wanted: Option<(MarketKey, Instant)>,
    pub icons: icons::Icons,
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
    /// read the model at the same time. The answer lands in `live`.
    pub fn request_orders(&mut self, key: &MarketKey) {
        if !self.live.contains_key(key) && self.wanted.as_ref().is_none_or(|(k, _)| k != key) {
            self.wanted = Some((key.clone(), Instant::now()));
        }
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
    fetcher: Arc<Mutex<Fetcher>>,
    tab: Tab,
    banners: art::Banners,
    source: Option<Source>,
    inventory_tab: inventory_tab::State,
    relics_tab: relics_tab::State,
    sets_tab: sets_tab::State,
    market_tab: market_tab::State,
    weapons_tab: weapons_tab::State,
    world_tab: world_tab::State,
    /// The last world state, the names it was parsed with, and when it
    /// was fetched.
    world: Option<World>,
    world_names: Option<Arc<world::Names>>,
    world_at: Option<Instant>,
    world_loading: bool,
    world_error: Option<String>,
    history: Option<History>,
    history_loading: bool,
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
                prices_loading: false,
                live: HashMap::new(),
                wanted: None,
                icons: Default::default(),
            },
            busy: None,
            error: None,
            fetcher: Arc::default(),
            tab: Tab::Inventory,
            banners: art::Banners::load(&cc.egui_ctx),
            source: None,
            inventory_tab: Default::default(),
            relics_tab: Default::default(),
            sets_tab: Default::default(),
            market_tab: Default::default(),
            weapons_tab: Default::default(),
            world_tab: Default::default(),
            world: None,
            world_names: None,
            world_at: None,
            world_loading: false,
            world_error: None,
            history: None,
            history_loading: false,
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

    /// Loads the daily price history, which the price book's item list
    /// has to be on disk for.
    fn load_history(&mut self, ctx: &egui::Context) {
        if self.history_loading {
            return;
        }
        self.history_loading = true;
        self.spawn(ctx, || {
            Job::History(History::load().map_err(|e| format!("{e:#}")))
        });
    }

    /// Downloads the world state. The node names load once, with the first
    /// download.
    fn load_world(&mut self, ctx: &egui::Context) {
        if self.world_loading {
            return;
        }
        self.world_loading = true;
        self.world_at = Some(Instant::now());
        let names = self.world_names.clone();
        self.spawn(ctx, move || {
            let res = (|| {
                let names = match names {
                    Some(n) => n,
                    None => Arc::new(world::Names::load(false)?),
                };
                let world = World::fetch(&names)?;
                anyhow::Ok((names, world))
            })();
            Job::World(res.map_err(|e| format!("{e:#}")))
        });
    }

    /// Reads the inventory from the game and reloads prices, both the daily
    /// price file and the live orders shown in detail panels. On the World
    /// tab it reloads the world state too.
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.tab == Tab::World {
            self.load_world(ctx);
        }
        self.fetch(ctx);
        self.shared.live.clear();
        if !self.shared.prices_loading {
            self.load_prices(false, ctx);
        }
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
                            self.weapons_tab.dirty = true;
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
                            self.prices = Some(p);
                            self.rebuild_model();
                            self.load_history(ctx);
                        }
                        Err(e) => self.error = Some(format!("Prices: {e}")),
                    }
                }
                Job::Inventory(Ok(v), source) => {
                    self.source = Some(source);
                    self.busy = None;
                    self.raw = Some(v);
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
                Job::History(res) => {
                    self.history_loading = false;
                    match res {
                        Ok(h) => {
                            self.history = Some(h);
                            self.market_tab.dirty = true;
                        }
                        Err(e) => self.error = Some(format!("Price history: {e}")),
                    }
                }
                Job::World(res) => {
                    self.world_loading = false;
                    match res {
                        Ok((names, w)) => {
                            self.world_names = Some(names);
                            self.world = Some(w);
                            self.world_error = None;
                        }
                        Err(e) => self.world_error = Some(format!("World state: {e}")),
                    }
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
            self.market_tab.dirty = true;
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            let (mark, _) = ui.allocate_exact_size(egui::vec2(29.0, 38.0), egui::Sense::hover());
            art::icon(ui.painter(), mark.center(), 29.0, art::Icon::Brand, ACCENT);
            ui.label(
                RichText::new("INFRAME")
                    .font(widgets::display_font(23.0))
                    .extra_letter_spacing(1.6),
            );
            ui.add_space(16.0);
            ui.separator();
            ui.add_space(8.0);
            let labels: Vec<_> = Tab::ALL
                .iter()
                .map(|tab| {
                    ui.painter().layout_no_wrap(
                        tab.nav().0.to_owned(),
                        egui::FontId::proportional(15.0),
                        if self.tab == *tab { widgets::TEXT } else { MUTED },
                    )
                })
                .collect();
            // Room for the refresh button and the menu. Below that the tabs
            // show only their icons.
            let full: f32 = labels.iter().map(|t| t.size().x + 40.0 + ui.spacing().item_spacing.x).sum();
            let compact = full > ui.available_width() - 210.0;
            for (tab, text) in Tab::ALL.into_iter().zip(labels) {
                let (label, glyph) = tab.nav();
                let active = self.tab == tab;
                let width = if compact { 34.0 } else { text.size().x + 40.0 };
                let (r, response) =
                    ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
                let response = if compact { response.on_hover_text(label) } else { response };
                response
                    .widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, label));
                if active || response.hovered() {
                    ui.painter().rect_filled(
                        r,
                        5.0,
                        if active {
                            tab.tint().linear_multiply(0.19)
                        } else {
                            widgets::RAISED
                        },
                    );
                }
                art::icon(
                    ui.painter(),
                    egui::pos2(if compact { r.center().x } else { r.left() + 15.0 }, r.center().y),
                    15.0,
                    glyph,
                    if active { tab.tint() } else { MUTED },
                );
                if !compact {
                    ui.painter().galley(
                        egui::pos2(r.left() + 28.0, r.center().y - text.size().y / 2.0),
                        text,
                        widgets::TEXT,
                    );
                }
                if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.tab = tab;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("•••", |ui| {
                    if ui.button("Update item names").clicked() {
                        self.load_catalog(true, &ctx);
                        // The world tab reads node names again with its next download.
                        self.world_names = None;
                        ui.close();
                    }
                    if ui.button("Update prices").clicked() {
                        self.load_prices(true, &ctx);
                        ui.close();
                    }
                })
                .response
                .on_hover_text("Data updates");
                let can = self.busy.is_none() && self.catalog.is_some();
                if ui
                    .add_enabled(can, widgets::primary_button("Refresh from game"))
                    .on_hover_text("Read your inventory and refresh market prices (F5)")
                    .clicked()
                {
                    self.refresh(&ctx);
                }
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
    }

    fn footer(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let loading = self
                .busy
                .or(self.shared.prices_loading.then_some("Loading prices"));
            let label = loading.unwrap_or(match self.source {
                Some(Source::Game) => "Inventory refreshed",
                Some(Source::Disk) => "Saved inventory",
                None => "Awaiting inventory",
            });
            let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 16.0), egui::Sense::hover());
            ui.painter().circle_filled(
                r.center(),
                3.0,
                if loading.is_some() {
                    widgets::RARE
                } else if self.source.is_some() {
                    widgets::GOOD
                } else {
                    MUTED
                },
            );
            ui.label(RichText::new(label).size(12.0).color(MUTED));
            if loading.is_some() {
                ui.add(egui::Spinner::new().size(12.0));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("F5   Refresh").monospace().size(11.0).color(MUTED));
                let searchable = self.shared.model.is_some()
                    || self.tab == Tab::Weapons && self.catalog.is_some()
                    || self.tab == Tab::World && self.world.is_some();
                if self.tab != Tab::Stats && searchable {
                    ui.separator();
                    ui.label(
                        RichText::new("Ctrl F   Search")
                            .monospace()
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            });
        });
    }

    fn banner(&self, ui: &mut egui::Ui) {
        use widgets::fmt_num;
        let summary = if let Some(m) = &self.shared.model {
            match self.tab {
                Tab::Inventory => format!(
                    "{} item entries    /    {} tradable entries",
                    fmt_num(m.items.len() as u64),
                    fmt_num(m.items.iter().filter(|i| i.row.tradable).count() as u64)
                ),
                Tab::Relics => format!(
                    "{} relics owned    /    {} relic types",
                    fmt_num(m.relics.iter().map(|r| r.total_owned()).sum()),
                    fmt_num(m.relics.len() as u64)
                ),
                Tab::Sets => format!(
                    "{} sets in your collection    /    {} complete copies",
                    fmt_num(m.sets.len() as u64),
                    fmt_num(m.sets.iter().map(|s| s.complete).sum())
                ),
                Tab::World => self.world_summary(),
                Tab::Market => self.market_summary(),
                Tab::Weapons => self.weapons_summary(),
                Tab::Stats => self
                    .inv
                    .as_ref()
                    .map(|i| {
                        format!(
                            "Mastery rank {}    /    {} trades left today",
                            i.summary.mastery_rank, i.summary.trades_left
                        )
                    })
                    .unwrap_or_default(),
            }
        } else {
            match self.tab {
                Tab::Market => self.market_summary(),
                Tab::Weapons => self.weapons_summary(),
                Tab::World => self.world_summary(),
                _ => "Warframe inventory companion".into(),
            }
        };
        self.banners.show(ui, self.tab, &summary);
    }

    fn weapons_summary(&self) -> String {
        let Some(cat) = &self.catalog else {
            return "Damage, fire rate, crit and status for every weapon".into();
        };
        let w = cat.weapons();
        format!(
            "{} weapons    /    {} with Incarnon    /    {} reach rank 40",
            widgets::fmt_num(w.len() as u64),
            w.iter().filter(|w| w.incarnon.is_some()).count(),
            w.iter().filter(|w| w.max_rank >= 40).count()
        )
    }

    fn world_summary(&self) -> String {
        let Some(w) = &self.world else {
            return if self.world_loading {
                "Downloading the world state".into()
            } else {
                "Void fissures, sorties and Baro Ki'Teer".into()
            };
        };
        let now = world::now_ms();
        let count = |kind| {
            w.fissures
                .iter()
                .filter(|f| f.kind == kind && f.expiry > now)
                .count()
        };
        format!(
            "{} fissures open    /    {} Steel Path    /    {} void storms",
            count(world::FissureKind::Normal),
            count(world::FissureKind::SteelPath),
            count(world::FissureKind::Storm)
        )
    }

    fn market_summary(&self) -> String {
        match &self.history {
            Some(h) if !h.dates.is_empty() => format!(
                "{} items tracked    /    {} days of sales",
                widgets::fmt_num(h.entries.len() as u64),
                h.dates.len()
            ),
            _ if self.history_loading => "Downloading two weeks of market statistics".into(),
            _ => "Prices over time from warframe.market".into(),
        }
    }

    fn empty_state(&self, ui: &mut egui::Ui) {
        ui.add_space((ui.available_height() * 0.24).max(12.0));
        ui.vertical_centered(|ui| {
            if self.busy.is_some() {
                ui.spinner();
                return;
            }
            let (r, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
            art::icon(ui.painter(), r.center(), 38.0, art::Icon::Box, ACCENT);
            widgets::heading(ui, "No inventory yet");
            ui.add_space(6.0);
            ui.label(
                RichText::new("Start Warframe and log in, then press Refresh from game.").color(MUTED),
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
            self.refresh(&ctx);
        }

        egui::Panel::top("header")
            .frame(widgets::header_frame())
            .show(ui, |ui| self.header(ui));

        egui::Panel::bottom("status-bar")
            .frame(widgets::header_frame())
            .show(ui, |ui| self.footer(ui));
        if self.reward_screen.is_none() {
            egui::Panel::top("section-banner")
                .frame(egui::Frame::new().fill(widgets::BG).inner_margin(egui::Margin {
                    left: 18,
                    right: 18,
                    top: 5,
                    bottom: 13,
                }))
                .show(ui, |ui| self.banner(ui));
        }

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

        // The Market tab needs no inventory.
        if self.tab == Tab::Market {
            let loading = self.history_loading || self.shared.prices_loading;
            self.market_tab.show(
                ui,
                &mut self.shared,
                self.history.as_ref(),
                loading,
                self.catalog.as_ref(),
            );
            return;
        }
        // Nor does the World tab. It downloads the world state when opened
        // and again every two minutes while it stays open.
        if self.tab == Tab::World {
            let stale = self
                .world_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(120));
            if stale {
                self.load_world(&ctx);
            }
            self.world_tab.show(
                ui,
                world_tab::Input {
                    world: self.world.as_ref(),
                    loading: self.world_loading,
                    error: self.world_error.as_deref(),
                    catalog: self.catalog.as_ref(),
                    model: self.shared.model.as_ref(),
                },
            );
            return;
        }
        // So does the Weapons tab, which reads the item data only.
        if self.tab == Tab::Weapons {
            self.weapons_tab
                .show(ui, self.catalog.as_ref(), self.busy.is_some(), &mut self.shared.icons);
            return;
        }
        if self.shared.model.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.empty_state(ui));
            return;
        }

        match self.tab {
            Tab::Inventory => self.inventory_tab.show(ui, &mut self.shared),
            Tab::Relics => self.relics_tab.show(ui, &mut self.shared),
            Tab::Sets => self.sets_tab.show(ui, &mut self.shared),
            Tab::World | Tab::Market | Tab::Weapons => {}
            Tab::Stats => {
                if let (Some(inv), Some(model)) = (&self.inv, &self.shared.model) {
                    stats_tab::show(ui, &inv.summary, model);
                }
            }
        }
    }
}
