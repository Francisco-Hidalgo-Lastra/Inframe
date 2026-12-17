use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, Stroke, TextureHandle, pos2, vec2,
};

use super::{Tab, widgets};

const BANNER_ASSETS: [(&str, &[u8]); 9] = [
    ("inventory", include_bytes!("../../assets/art/inventory.jpg")),
    ("relics", include_bytes!("../../assets/art/relics.jpg")),
    ("sets", include_bytes!("../../assets/art/sets.jpg")),
    ("world", include_bytes!("../../assets/art/world.jpg")),
    ("market", include_bytes!("../../assets/art/market.jpg")),
    ("groups", include_bytes!("../../assets/art/groups.jpg")),
    ("listings", include_bytes!("../../assets/art/listings.jpg")),
    ("weapons", include_bytes!("../../assets/art/weapons.jpg")),
    ("stats", include_bytes!("../../assets/art/stats.jpg")),
];

fn decode_banner(bytes: &[u8]) -> ColorImage {
    let im = image::load_from_memory(bytes)
        .expect("bundled section artwork")
        .into_rgba8();
    let size = [im.width() as usize, im.height() as usize];
    ColorImage::from_rgba_unmultiplied(size, &im)
}

pub struct Banners {
    textures: [Option<TextureHandle>; 9],
    rx: Receiver<(usize, ColorImage)>,
}

impl Banners {
    /// Decodes only the initial active tab's banner synchronously so the first
    /// frame renders immediately, and decodes the others in parallel on
    /// background threads.
    pub fn load(ctx: &egui::Context) -> Self {
        let mut textures: [Option<TextureHandle>; 9] = Default::default();
        let (name0, bytes0) = BANNER_ASSETS[0];
        textures[0] = Some(ctx.load_texture(
            name0,
            decode_banner(bytes0),
            egui::TextureOptions::LINEAR,
        ));

        let (tx, rx) = channel();
        let bg_ctx = ctx.clone();
        std::thread::spawn(move || {
            std::thread::scope(|s| {
                for idx in 1..BANNER_ASSETS.len() {
                    let tx = tx.clone();
                    s.spawn(move || {
                        let im = decode_banner(BANNER_ASSETS[idx].1);
                        let _ = tx.send((idx, im));
                    });
                }
            });
            bg_ctx.request_repaint();
        });

        Self { textures, rx }
    }

    fn texture(&mut self, ctx: &egui::Context, tab: Tab) -> &TextureHandle {
        while let Ok((idx, im)) = self.rx.try_recv() {
            if self.textures[idx].is_none() {
                self.textures[idx] = Some(ctx.load_texture(
                    BANNER_ASSETS[idx].0,
                    im,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        let idx = tab as usize;
        if self.textures[idx].is_none() {
            let (name, bytes) = BANNER_ASSETS[idx];
            self.textures[idx] = Some(ctx.load_texture(
                name,
                decode_banner(bytes),
                egui::TextureOptions::LINEAR,
            ));
        }
        self.textures[idx].as_ref().unwrap()
    }

    pub fn show(&mut self, ui: &mut egui::Ui, tab: Tab, summary: &str) {
        let height = (ui.ctx().content_rect().height() * 0.118).clamp(72.0, 110.0);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
        let ctx = ui.ctx().clone();
        let texture = self.texture(&ctx, tab);
        let aspect = rect.aspect_ratio() / texture.aspect_ratio();
        let uv_size = vec2(aspect.min(1.0), (1.0 / aspect).min(1.0));
        let uv = Rect::from_min_size(pos2((1.0 - uv_size.x) * 0.75, 0.0), uv_size);
        egui::Image::from_texture(texture)
            .uv(uv)
            .corner_radius(8)
            .paint_at(ui, rect);
        let p = ui.painter();
        p.rect_stroke(rect, 8, Stroke::new(1.0, widgets::LINE), egui::StrokeKind::Inside);
        let title = match tab {
            Tab::Inventory => "Inventory manifest",
            Tab::Relics => "Relic collection",
            Tab::Sets => "Prime sets",
            Tab::World => "World state",
            Tab::Market => "Market trends",
            Tab::Groups => "Item groups",
            Tab::Listings => "Your listings",
            Tab::Weapons => "Weapon stats",
            Tab::Stats => "Account overview",
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Heading, true, format!("{title}. {summary}"))
        });
        let x = rect.left() + 24.0;
        let cy = rect.center().y;
        p.rect_filled(
            Rect::from_center_size(pos2(rect.left() + 10.0, cy), vec2(3.0, height * 0.45)),
            2,
            tab.tint(),
        );
        p.text(
            pos2(x, cy - 10.0),
            Align2::LEFT_CENTER,
            title,
            widgets::display_font(if height < 82.0 { 28.0 } else { 34.0 }),
            widgets::TEXT,
        );
        p.text(
            pos2(x + 1.0, cy + 19.0),
            Align2::LEFT_CENTER,
            summary,
            FontId::proportional(15.0),
            Color32::from_rgb(205, 208, 224),
        );
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    Box,
    Relic,
    Layers,
    Planet,
    Bars,
    Grid,
    Bolt,
    Trend,
    Tag,
    Brand,
    Gear,
}

static PLANET_RING: OnceLock<[(f32, f32); 25]> = OnceLock::new();

fn planet_ring() -> &'static [(f32, f32); 25] {
    PLANET_RING.get_or_init(|| {
        let (s, c) = (-0.35f32).sin_cos();
        std::array::from_fn(|i| {
            let a = i as f32 / 24.0 * std::f32::consts::TAU;
            let (x, y) = (9.5 * a.cos(), 3.0 * a.sin());
            (10. + x * c - y * s, 10. + x * s + y * c)
        })
    })
}

pub fn icon(p: &egui::Painter, center: Pos2, size: f32, kind: Icon, color: Color32) {
    let scale = size / 20.0;
    let point = |x: f32, y: f32| center + vec2(x - 10.0, y - 10.0) * scale;
    let stroke = Stroke::new((size / 15.0).clamp(1.1, 2.2), color);
    let path = |pts: &[(f32, f32)]| {
        p.add(egui::Shape::line(
            pts.iter().map(|&(x, y)| point(x, y)).collect(),
            stroke,
        ));
    };
    match kind {
        Icon::Brand => {
            for pts in [
                &[(1., 13.), (9., 0.), (12., 5.), (5., 17.)][..],
                &[
                    (8., 17.),
                    (14., 7.),
                    (20., 17.),
                    (16., 17.),
                    (14., 13.),
                    (11., 19.),
                ],
            ] {
                p.add(egui::Shape::convex_polygon(
                    pts.iter().map(|&(x, y)| point(x, y)).collect(),
                    color,
                    Stroke::NONE,
                ));
            }
        }
        Icon::Box => {
            path(&[
                (2., 6.),
                (10., 2.),
                (18., 6.),
                (18., 14.),
                (10., 18.),
                (2., 14.),
                (2., 6.),
                (10., 10.),
                (18., 6.),
            ]);
            path(&[(10., 10.), (10., 18.)]);
        }
        Icon::Relic => {
            path(&[
                (10., 1.),
                (17., 8.),
                (15., 14.),
                (10., 19.),
                (4., 14.),
                (3., 8.),
                (10., 1.),
                (13., 8.),
                (10., 19.),
            ]);
            path(&[(3., 8.), (13., 8.), (17., 8.)]);
        }
        Icon::Layers => {
            path(&[(1., 7.), (10., 2.), (19., 7.), (10., 12.), (1., 7.)]);
            path(&[(2., 11.), (10., 16.), (18., 11.)]);
            path(&[(4., 15.), (10., 19.), (16., 15.)]);
        }
        Icon::Planet => {
            p.circle_stroke(point(10., 10.), size * 0.3, stroke);
            path(planet_ring());
        }
        Icon::Bars => {
            for (x, y) in [(4., 12.), (10., 7.), (16., 2.)] {
                path(&[(x, y), (x, 17.)]);
            }
        }
        Icon::Grid => {
            for (x, y) in [(2., 2.), (12., 2.), (2., 12.), (12., 12.)] {
                p.rect_stroke(
                    Rect::from_two_pos(point(x, y), point(x + 6., y + 6.)),
                    1,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
        }
        Icon::Trend => {
            path(&[(2., 15.), (7., 10.), (11., 13.), (18., 5.)]);
            path(&[(13., 5.), (18., 5.), (18., 10.)]);
        }
        Icon::Tag => {
            path(&[
                (2., 3.),
                (9., 2.),
                (18., 11.),
                (11., 18.),
                (2., 9.),
                (2., 3.),
            ]);
            p.circle_stroke(point(6.5, 6.5), size * 0.08, stroke);
        }
        Icon::Bolt => path(&[
            (12., 1.),
            (4., 11.),
            (9., 11.),
            (7., 19.),
            (17., 8.),
            (11., 8.),
            (12., 1.),
        ]),
        Icon::Gear => {
            for i in 0..8 {
                let (sin, cos) = (i as f32 * std::f32::consts::TAU / 8.0).sin_cos();
                path(&[(10. + 5.5 * cos, 10. + 5.5 * sin), (10. + 8.5 * cos, 10. + 8.5 * sin)]);
            }
            p.circle_stroke(center, 5.5 * scale, stroke);
            p.circle_stroke(center, 2.2 * scale, stroke);
        }
    }
}
