use std::time::SystemTime;

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};

use super::{Live, Shared};
use crate::market;
use crate::model::Item;

pub const BG: Color32 = Color32::from_rgb(0x14, 0x16, 0x1b);
pub const PANEL: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x25);
pub const RAISED: Color32 = Color32::from_rgb(0x24, 0x28, 0x31);
pub const TEXT: Color32 = Color32::from_rgb(0xdc, 0xdf, 0xe5);
pub const MUTED: Color32 = Color32::from_rgb(0x8b, 0x91, 0x9c);
pub const ACCENT: Color32 = Color32::from_rgb(0xd9, 0xb7, 0x6a);
pub const GOOD: Color32 = Color32::from_rgb(0x6c, 0xc4, 0x9a);
pub const BAD: Color32 = Color32::from_rgb(0xe0, 0x6c, 0x6c);
pub const COMMON: Color32 = Color32::from_rgb(0xc2, 0x8f, 0x5c);
pub const UNCOMMON: Color32 = Color32::from_rgb(0xb8, 0xc0, 0xcc);
pub const RARE: Color32 = Color32::from_rgb(0xe8, 0xc8, 0x5a);

pub const ROW_H: f32 = 28.0;

pub fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        for font in s.text_styles.values_mut() {
            font.size *= 1.08;
        }
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.extreme_bg_color = Color32::from_rgb(0x10, 0x12, 0x16);
        v.faint_bg_color = Color32::from_rgb(0x19, 0x1c, 0x22);
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = ACCENT.linear_multiply(0.28);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT;
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.inactive.bg_fill = RAISED;
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2e, 0x33, 0x3e);
        v.widgets.active.weak_bg_fill = Color32::from_rgb(0x36, 0x3c, 0x48);
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.noninteractive,
        ] {
            w.corner_radius = CornerRadius::same(6);
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x2a, 0x2e, 0x37));
    });
}

pub fn header_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .inner_margin(Margin::symmetric(16, 4))
}

pub fn side_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .inner_margin(Margin::symmetric(12, 10))
}

pub fn central_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG)
        .inner_margin(Margin::symmetric(14, 10))
}

pub fn tab_button(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let text = RichText::new(label).size(15.0);
    let text = if active { text.color(BG).strong() } else { text.color(MUTED) };
    let fill = if active { ACCENT } else { Color32::TRANSPARENT };
    ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6))
            .min_size(egui::vec2(96.0, 30.0)),
    )
}

pub fn primary_button(label: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label.to_owned()).color(BG).strong())
        .fill(ACCENT)
        .min_size(egui::vec2(0.0, 30.0))
}

pub fn chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.linear_multiply(0.18))
        .corner_radius(4.0)
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(color));
        });
}

/// A search field with a clear button. Ctrl+F focuses it.
pub fn search_box(ui: &mut egui::Ui, text: &mut String, hint: &str, width: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .desired_width(width)
                .margin(egui::vec2(8.0, 5.0)),
        );
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            resp.request_focus();
        }
        if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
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
    let resp = ui.add(
        egui::Label::new(RichText::new(format!("{label}{arrow}")).color(color).strong())
            .sense(egui::Sense::click()),
    );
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

pub fn ago(t: SystemTime) -> String {
    let secs = t.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title.to_uppercase()).size(11.5).color(MUTED).strong());
    ui.add_space(2.0);
}

/// Right-hand panel for one item: price, online sellers, market link.
pub fn item_details(ui: &mut egui::Ui, item: &Item, shared: &mut Shared) {
    let row = &item.row;
    ui.label(RichText::new(&row.name).size(18.0).strong());
    if row.tradable {
        let price = match item.unit_value() {
            Some(v) => RichText::new(fmt_plat(v)).size(16.0).strong().color(ACCENT),
            None if shared.prices_loading => RichText::new("Loading price…").color(MUTED),
            None => RichText::new("No price").color(MUTED),
        };
        ui.label(price);
    } else {
        ui.label(RichText::new("Not tradable").color(MUTED));
    }

    let Some(key) = item.market.clone().filter(|_| row.tradable) else { return };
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
                        let who = if o.status == "ingame" { who } else { who.color(MUTED) };
                        ui.label(who).on_hover_text(&o.status);
                        ui.end_row();
                    }
                });
        }
    }
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.hyperlink_to("warframe.market", market::item_url(&key.slug));
        let price = item.unit_value().map(|v| format!(" {}", fmt_plat(v.round()))).unwrap_or_default();
        let rank = row.rank.filter(|&r| r > 0).map(|r| format!(" rank {r}")).unwrap_or_default();
        let msg = format!("WTS [{}]{rank}{price}", row.name);
        if ui.button("Copy WTS message").on_hover_text(&msg).clicked() {
            ui.ctx().copy_text(msg);
        }
    });
}

pub fn rarity_color(r: crate::catalog::Rarity) -> Color32 {
    match r {
        crate::catalog::Rarity::Common => COMMON,
        crate::catalog::Rarity::Uncommon => UNCOMMON,
        crate::catalog::Rarity::Rare => RARE,
    }
}
