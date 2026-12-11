use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};

use super::{Live, Shared};
use crate::market;
use crate::model::Item;

pub const BG: Color32 = Color32::from_rgb(17, 20, 29);
pub const PANEL: Color32 = Color32::from_rgb(22, 26, 37);
pub const RAISED: Color32 = Color32::from_rgb(34, 39, 54);
pub const LINE: Color32 = Color32::from_rgb(47, 53, 70);
pub const TEXT: Color32 = Color32::from_rgb(237, 239, 247);
pub const MUTED: Color32 = Color32::from_rgb(159, 168, 189);
pub const ACCENT: Color32 = Color32::from_rgb(185, 173, 255);
pub const GOOD: Color32 = Color32::from_rgb(118, 219, 186);
pub const BAD: Color32 = Color32::from_rgb(239, 156, 144);
pub const COMMON: Color32 = Color32::from_rgb(219, 169, 129);
pub const UNCOMMON: Color32 = Color32::from_rgb(184, 203, 221);
pub const RARE: Color32 = Color32::from_rgb(239, 204, 132);
pub const ROW_H: f32 = 33.0;

pub fn display_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("display".into()))
}

pub fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "barlow".into(),
        egui::FontData::from_static(include_bytes!("../../assets/fonts/Interface.ttf")).into(),
    );
    fonts.font_data.insert(
        "display".into(),
        egui::FontData::from_static(include_bytes!("../../assets/fonts/Display.ttf")).into(),
    );
    let body = fonts.families.get_mut(&egui::FontFamily::Proportional).unwrap();
    body.insert(0, "barlow".into());
    let mut display = body.clone();
    display.insert(0, "display".into());
    fonts
        .families
        .insert(egui::FontFamily::Name("display".into()), display);
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 5.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
        s.text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.faint_bg_color = Color32::from_rgb(26, 30, 42);
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = Color32::from_rgb(55, 49, 80);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT;
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.inactive.bg_fill = RAISED;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(52, 56, 74);
        v.widgets.active.weak_bg_fill = Color32::from_rgb(61, 56, 83);
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.noninteractive,
        ] {
            w.corner_radius = CornerRadius::same(5);
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    });
}

pub fn header_frame() -> egui::Frame {
    egui::Frame::new().fill(BG).inner_margin(Margin::symmetric(20, 7))
}
pub fn side_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .inner_margin(Margin::symmetric(18, 14))
}
pub fn central_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG)
        .inner_margin(Margin::symmetric(22, 14))
}

pub fn heading(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).font(display_font(22.0)).color(TEXT));
    ui.add_space(4.0);
}

pub fn eyebrow(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title.to_uppercase())
            .size(11.0)
            .monospace()
            .extra_letter_spacing(1.15)
            .color(MUTED),
    );
}

pub fn primary_button(label: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label.to_owned()).color(BG).strong())
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .min_size(egui::vec2(0.0, 30.0))
}

pub fn chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), egui::FontId::proportional(12.0), color);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(galley.size().x + 14.0, 20.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 4, color.linear_multiply(0.15));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
}

pub fn metrics(ui: &mut egui::Ui, values: &[(&str, String, Color32)]) {
    ui.columns(values.len(), |cols| {
        for (col, (name, value, color)) in cols.iter_mut().zip(values) {
            egui::Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0, LINE))
                .corner_radius(6)
                .inner_margin(Margin::symmetric(11, 8))
                .show(col, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(*name).size(13.0).color(MUTED));
                    ui.label(RichText::new(value).font(display_font(24.0)).color(*color));
                });
        }
    });
}

/// A search field with a clear button. Ctrl+F focuses it.
pub fn search_box(ui: &mut egui::Ui, text: &mut String, hint: &str, width: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let available = ui.available_width().min(width);
        let clear_width = if text.is_empty() { 0.0 } else { 34.0 };
        let resp = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .desired_width((available - clear_width).max(60.0))
                .background_color(RAISED)
                .margin(Margin {
                    left: 32,
                    right: 8,
                    top: 8,
                    bottom: 8,
                }),
        );
        let center = egui::pos2(resp.rect.left() + 14.0, resp.rect.center().y - 1.0);
        ui.painter().circle_stroke(center, 4.5, Stroke::new(1.3, MUTED));
        ui.painter().line_segment(
            [center + egui::vec2(3.0, 3.0), center + egui::vec2(7.0, 7.0)],
            Stroke::new(1.3, MUTED),
        );
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            resp.request_focus();
        }
        if (resp.has_focus() || resp.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            text.clear();
            changed = true;
        }
        changed |= resp.changed();
        if !text.is_empty() && ui.small_button("✕").on_hover_text("Clear search").clicked() {
            text.clear();
            changed = true;
        }
    });
    changed
}

/// True when every word of the search appears in the name.
pub fn matches(name: &str, search: &str) -> bool {
    let name = name.to_lowercase();
    search
        .split_whitespace()
        .all(|t| name.contains(&t.to_lowercase()))
}

/// A clickable column header that shows the sort direction.
pub fn sort_header<K: PartialEq + Copy>(
    ui: &mut egui::Ui,
    label: &str,
    key: K,
    sort: &mut K,
    descending: &mut bool,
    default_descending: bool,
) -> bool {
    let arrow = if *sort == key {
        if *descending { " ▼" } else { " ▲" }
    } else {
        ""
    };
    let color = if *sort == key { ACCENT } else { MUTED };
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
    let (pos, align) = if default_descending {
        (rect.right_center(), egui::Align2::RIGHT_CENTER)
    } else {
        (rect.left_center(), egui::Align2::LEFT_CENTER)
    };
    ui.painter().text(
        pos,
        align,
        format!("{}{arrow}", label.to_uppercase()),
        egui::FontId::monospace(11.0),
        color,
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Sort by {label}")));
    if resp.clicked() {
        if *sort == key {
            *descending = !*descending;
        } else {
            *sort = key;
            *descending = default_descending;
        }
        return true;
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    false
}

pub fn fmt_num(n: u64) -> String {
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

/// Platinum amount: whole numbers stay whole, small fractions keep one decimal.
pub fn fmt_plat(p: f64) -> String {
    if p >= 100.0 || p.fract() == 0.0 {
        format!("{}p", fmt_num(p.round() as u64))
    } else {
        format!("{p:.1}p")
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(
        RichText::new(title.to_uppercase())
            .size(11.5)
            .color(MUTED)
            .strong(),
    );
    ui.add_space(2.0);
}

/// Right-hand panel for one item: price, online sellers, market link.
pub fn item_details(ui: &mut egui::Ui, item: &Item, shared: &mut Shared) {
    let row = &item.row;
    eyebrow(ui, row.category);
    heading(ui, &row.name);
    if row.tradable {
        let price = item.unit_value().map(fmt_plat).unwrap_or_else(|| {
            if shared.prices_loading {
                "Loading…".into()
            } else {
                "Unpriced".into()
            }
        });
        metrics(
            ui,
            &[("Owned", fmt_num(row.count), TEXT), ("Unit price", price, ACCENT)],
        );
        if let Some(total) = item.total_value() {
            ui.label(RichText::new(format!("Stack value   {}", fmt_plat(total))).color(MUTED));
        }
        match item.price {
            Some(p) if p.days_ago == 1 => {
                ui.label(RichText::new("Last sold 2 days ago").color(MUTED));
            }
            Some(p) if p.days_ago > 1 => {
                ui.label(RichText::new(format!("Last sold {} days ago", p.days_ago + 1)).color(MUTED));
            }
            None if item.market.is_some() && !shared.prices_loading => {
                ui.label(RichText::new("Nothing sold in the last two weeks").color(MUTED));
            }
            _ => {}
        }
    } else {
        ui.label(RichText::new(format!("{} owned", fmt_num(row.count))).color(MUTED));
        chip(ui, "Not tradable", MUTED);
    }
    let Some(key) = item.market.clone().filter(|_| row.tradable) else {
        return;
    };
    section(ui, "Online sellers now");
    match shared.want_orders(&key) {
        None | Some(Live::Loading) => {
            ui.spinner();
        }
        Some(Live::Failed(e)) => {
            ui.label(RichText::new(e).color(BAD));
        }
        Some(Live::Done(orders)) if orders.sell.is_empty() => {
            ui.label(RichText::new("Nobody online is selling this.").color(MUTED));
        }
        Some(Live::Done(orders)) => {
            egui::Grid::new("orders")
                .num_columns(2)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    for o in orders.sell.iter().take(3) {
                        ui.label(RichText::new(fmt_plat(o.platinum as f64)).strong().color(ACCENT));
                        let who = RichText::new(&o.user);
                        let who = if o.status == "ingame" {
                            who
                        } else {
                            who.color(MUTED)
                        };
                        ui.label(who).on_hover_text(&o.status);
                        ui.end_row();
                    }
                });
        }
    }
    ui.add_space(8.0);
    ui.hyperlink_to("warframe.market", market::item_url(&key.slug));
}

pub fn rarity_color(r: crate::catalog::Rarity) -> Color32 {
    match r {
        crate::catalog::Rarity::Common => COMMON,
        crate::catalog::Rarity::Uncommon => UNCOMMON,
        crate::catalog::Rarity::Rare => RARE,
    }
}
