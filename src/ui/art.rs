use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, TextureHandle, pos2, vec2};

use super::{Tab, widgets};

pub struct Banners([TextureHandle; 7]);

impl Banners {
    pub fn load(ctx: &egui::Context) -> Self {
        let images: [(&str, &[u8]); 7] = [
            ("inventory", include_bytes!("../../assets/art/inventory.jpg")),
            ("relics", include_bytes!("../../assets/art/relics.jpg")),
            ("sets", include_bytes!("../../assets/art/sets.jpg")),
            ("world", include_bytes!("../../assets/art/world.jpg")),
            ("market", include_bytes!("../../assets/art/market.jpg")),
            ("weapons", include_bytes!("../../assets/art/weapons.jpg")),
            ("stats", include_bytes!("../../assets/art/stats.jpg")),
        ];
        Self(images.map(|(name, bytes)| {
            let im = image::load_from_memory(bytes)
                .expect("bundled section artwork")
                .into_rgba8();
            let size = [im.width() as usize, im.height() as usize];
            ctx.load_texture(
                name,
                egui::ColorImage::from_rgba_unmultiplied(size, &im),
                egui::TextureOptions::LINEAR,
            )
        }))
    }

    pub fn show(&self, ui: &mut egui::Ui, tab: Tab, summary: &str) {
        let height = (ui.ctx().content_rect().height() * 0.185).clamp(98.0, 158.0);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
        let texture = &self.0[tab as usize];
        let aspect = rect.aspect_ratio() / texture.aspect_ratio();
        let uv_size = vec2(aspect.min(1.0), (1.0 / aspect).min(1.0));
        let uv = Rect::from_min_size(pos2((1.0 - uv_size.x) * 0.75, 0.0), uv_size);
        egui::Image::from_texture(texture)
            .uv(uv)
            .corner_radius(8)
            .paint_at(ui, rect);
        let p = ui.painter();
        p.rect_stroke(rect, 8, Stroke::new(1.0, widgets::LINE), egui::StrokeKind::Inside);
        let (section, title) = match tab {
            Tab::Inventory => ("EQUIPMENT ARCHIVE", "Inventory manifest"),
            Tab::Relics => ("VOID ARTIFACTS", "Relic collection"),
            Tab::Sets => ("OROKIN BLUEPRINTS", "Prime sets"),
            Tab::World => ("VOID FISSURES", "World state"),
            Tab::Market => ("TRADE CHAT", "Market trends"),
            Tab::Weapons => ("ARSENAL", "Weapon stats"),
            Tab::Stats => ("OPERATOR PROFILE", "Account overview"),
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Heading, true, format!("{title}. {summary}"))
        });
        let x = rect.left() + 24.0;
        let cy = rect.center().y;
        let compact = height < 125.0;
        let line = if compact { 29.0 } else { 40.0 };
        let color = tab.tint();
        p.line_segment(
            [pos2(x, cy - line), pos2(x + 18.0, cy - line)],
            Stroke::new(2.0, color),
        );
        p.text(
            pos2(x + 25.0, cy - line),
            Align2::LEFT_CENTER,
            section,
            FontId::monospace(11.0),
            color,
        );
        p.text(
            pos2(x, cy - 2.0),
            Align2::LEFT_CENTER,
            title,
            widgets::display_font(if compact { 37.0 } else { 49.0 }),
            widgets::TEXT,
        );
        p.text(
            pos2(x + 1.0, cy + line),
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
    Brand,
}

pub fn icon(p: &egui::Painter, center: Pos2, size: f32, kind: Icon, color: Color32) {
    let point = |x: f32, y: f32| center + vec2(x - 10.0, y - 10.0) * (size / 20.0);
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
            // A tilted ring around the planet.
            let ring: Vec<(f32, f32)> = (0..=24)
                .map(|i| {
                    let a = i as f32 / 24.0 * std::f32::consts::TAU;
                    let (x, y) = (9.5 * a.cos(), 3.0 * a.sin());
                    let (s, c) = (-0.35f32).sin_cos();
                    (10. + x * c - y * s, 10. + x * s + y * c)
                })
                .collect();
            path(&ring);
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
        Icon::Bolt => path(&[
            (12., 1.),
            (4., 11.),
            (9., 11.),
            (7., 19.),
            (17., 8.),
            (11., 8.),
            (12., 1.),
        ]),
    }
}
