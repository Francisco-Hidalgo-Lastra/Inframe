use std::cmp::Ordering;
use std::sync::OnceLock;

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};

use egui_extras::{Column, TableBuilder};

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

static DISPLAY_FAMILY: OnceLock<egui::FontFamily> = OnceLock::new();

pub fn display_font(size: f32) -> egui::FontId {
    let family = DISPLAY_FAMILY
        .get_or_init(|| egui::FontFamily::Name("display".into()))
        .clone();
    egui::FontId::new(size, family)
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
        v.table.header_fill = RAISED;
        v.table.header_stroke = Stroke::new(1.0, LINE);
        v.table.outer_stroke = Stroke::new(1.0, LINE);
        v.table.corner_radius = CornerRadius::same(5);
        v.table.stripe_fill = Some(Color32::from_rgb(27, 31, 44));
        v.table.hovered_row_fill = Some(Color32::from_rgb(44, 48, 65));
        v.table.cell_margin = Margin::symmetric(5, 2);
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
        .inner_margin(Margin::symmetric(18, 14))
}

/// Keep related columns within reading distance on large monitors.
pub fn workspace(ui: &mut egui::Ui, max_width: f32, contents: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default().frame(central_frame()).show(ui, |ui| {
        let mut rect = ui.available_rect_before_wrap();
        let inset = ((rect.width() - max_width) * 0.5).max(0.0);
        rect = rect.shrink2(egui::vec2(inset, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), contents);
    });
}

/// Use the workspace for the inspector when keeping both panes would squeeze the list.
/// Return whether the inspector occupied the workspace.
pub fn inspector(
    ui: &mut egui::Ui,
    id: &'static str,
    list_width: f32,
    contents: impl FnOnce(&mut egui::Ui),
) -> bool {
    let available = ui.available_width();
    let full = available < list_width + 320.0;
    let scroll = |ui: &mut egui::Ui| {
        egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, contents);
    };
    if full {
        workspace(ui, 760.0, scroll);
    } else {
        egui::Panel::right(id)
            .resizable(true)
            .default_size(380.0)
            .size_range(320.0..=(available - list_width).min(500.0))
            .frame(side_frame())
            .show(ui, scroll);
    }
    full
}

pub fn inspector_header(ui: &mut egui::Ui, title: &str) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        eyebrow(ui, title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close = ui.small_button("Close").on_hover_text("Close details").clicked();
        });
    });
    ui.separator();
    close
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
    let columns = (((ui.available_width() + 8.0) / 103.0) as usize).clamp(1, values.len().max(1));
    for row in values.chunks(columns) {
        ui.columns(columns, |cols| {
            for (col, (name, value, color)) in cols.iter_mut().zip(row) {
                egui::Frame::new()
                    .fill(RAISED)
                    .corner_radius(5)
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(col, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(RichText::new(*name).size(12.0).color(MUTED)).truncate());
                        ui.add(egui::Label::new(RichText::new(value).font(display_font(23.0)).color(*color)).truncate());
                    });
            }
        });
    }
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

/// Pre-parsed search query: splits and lowercases search terms once so filtering
/// thousands of rows performs zero allocations for ASCII item names.
pub struct SearchQuery {
    terms: Vec<String>,
    ascii: bool,
}

impl SearchQuery {
    pub fn new(search: &str) -> Self {
        let terms: Vec<String> = search
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let ascii = terms.iter().all(|t| t.is_ascii());
        Self { terms, ascii }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// True when every word of the search appears in `name` (case-insensitive).
    #[inline]
    pub fn matches(&self, name: &str) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        if self.ascii {
            // In UTF-8, multi-byte codepoints never contain ASCII bytes, so
            // ASCII case-insensitive byte matching is exact for all UTF-8 text.
            let hay = name.as_bytes();
            return self
                .terms
                .iter()
                .all(|t| contains_ascii_ci(hay, t.as_bytes()));
        }
        let lower = name.to_lowercase();
        self.terms.iter().all(|t| lower.contains(t.as_str()))
    }

    /// True when every word of the search appears in at least one of `fields`
    /// (case-insensitive), avoiding temporary concatenated Strings.
    #[inline]
    pub fn matches_multi(&self, fields: &[&str]) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        if self.ascii {
            return self.terms.iter().all(|t| {
                let tb = t.as_bytes();
                fields.iter().any(|f| contains_ascii_ci(f.as_bytes(), tb))
            });
        }
        self.terms.iter().all(|t| {
            fields
                .iter()
                .any(|f| f.to_lowercase().contains(t.as_str()))
        })
    }
}

/// Zero-allocation ASCII case-insensitive substring check where `needle` is
/// already lowercase ASCII.
#[inline]
fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    let n = needle.len();
    if n == 0 {
        return true;
    }
    if n > haystack.len() {
        return false;
    }
    let first = needle[0];
    let tail = &needle[1..];
    let limit = haystack.len() - n + 1;
    if first.is_ascii_lowercase() {
        for i in 0..limit {
            if (haystack[i] | 0x20) == first
                && haystack[i + 1..i + n]
                    .iter()
                    .zip(tail)
                    .all(|(&h, &nd)| h.to_ascii_lowercase() == nd)
            {
                return true;
            }
        }
    } else {
        for i in 0..limit {
            if haystack[i] == first
                && haystack[i + 1..i + n]
                    .iter()
                    .zip(tail)
                    .all(|(&h, &nd)| h.to_ascii_lowercase() == nd)
            {
                return true;
            }
        }
    }
    false
}

/// Zero-allocation case-insensitive string comparison for sorting.
#[inline]
pub fn cmp_ignore_case(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (&ab, &bb) in a.as_bytes().iter().zip(b.as_bytes()) {
            let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len());
    }
    let mut ac = a.chars().flat_map(char::to_lowercase);
    let mut bc = b.chars().flat_map(char::to_lowercase);
    loop {
        match (ac.next(), bc.next()) {
            (Some(x), Some(y)) => {
                let ord = x.cmp(&y);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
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

pub fn fmt_num(mut n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    // u64::MAX is 20 digits + 6 commas = 26 bytes max.
    let mut buf = [0u8; 26];
    let mut pos = buf.len();
    let mut digits = 0;
    while n > 0 {
        if digits > 0 && digits % 3 == 0 {
            pos -= 1;
            buf[pos] = b',';
        }
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        digits += 1;
    }
    // SAFETY: buf[pos..] contains only ASCII digits and commas.
    std::str::from_utf8(&buf[pos..]).unwrap().to_owned()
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
            TableBuilder::new(ui)
                .id_salt("orders")
                .vscroll(false)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::remainder().clip(true))
                .column(Column::exact(58.0))
                .body(|mut body| {
                    for o in orders.sell.iter().take(3) {
                        body.row(27.0, |mut row| {
                            row.col(|ui| {
                                let color = if o.status == "ingame" { TEXT } else { MUTED };
                                ui.add(egui::Label::new(RichText::new(&o.user).color(color)).truncate())
                                    .on_hover_text(format!("{} · {}", o.user, o.status));
                            });
                            row.col(|ui| table_number(ui, fmt_plat(o.platinum as f64), ACCENT));
                        });
                    }
                });
        }
    }
    ui.add_space(8.0);
    ui.hyperlink_to("warframe.market", market::item_url(&key.slug));
}

pub fn table_number(ui: &mut egui::Ui, text: String, color: Color32) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.add(egui::Label::new(RichText::new(text).monospace().color(color)).truncate());
    });
}

/// A bounded order book keeps prices aligned and gives player names the remaining space.
pub fn order_book(ui: &mut egui::Ui, orders: &market::LiveOrders) {
    let sides = [("Sell orders", &orders.sell), ("Buy orders", &orders.buy)];
    let draw = |ui: &mut egui::Ui, index: usize| {
        let (title, rows) = sides[index];
        eyebrow(ui, title);
        if rows.is_empty() {
            let empty = if index == 0 { "No sellers online." } else { "No buyers online." };
            ui.label(RichText::new(empty).color(MUTED));
            return;
        }
        TableBuilder::new(ui)
            .id_salt(title)
            .vscroll(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().clip(true))
            .column(Column::exact(44.0))
            .column(Column::exact(60.0))
            .body(|mut body| {
                for order in rows.iter().take(5) {
                    body.row(26.0, |mut row| {
                        row.col(|ui| {
                            let color = if order.status == "ingame" { TEXT } else { MUTED };
                            ui.add(egui::Label::new(RichText::new(&order.user).color(color)).truncate())
                                .on_hover_text(format!("{} · {}", order.user, order.status));
                        });
                        for (text, color) in [
                            (format!("×{}", order.quantity), MUTED),
                            (fmt_plat(order.platinum as f64), ACCENT),
                        ] {
                            row.col(|ui| table_number(ui, text, color));
                        }
                    });
                }
            });
    };
    if ui.available_width() >= 590.0 {
        ui.columns(2, |cols| {
            draw(&mut cols[0], 0);
            draw(&mut cols[1], 1);
        });
    } else {
        draw(ui, 0);
        ui.add_space(8.0);
        draw(ui, 1);
    }
}

pub fn rarity_color(r: crate::catalog::Rarity) -> Color32 {
    match r {
        crate::catalog::Rarity::Common => COMMON,
        crate::catalog::Rarity::Uncommon => UNCOMMON,
        crate::catalog::Rarity::Rare => RARE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_contents_fit_after_resizing() {
        let ctx = egui::Context::default();
        style(&ctx);
        let order = market::Order {
            user: "A_player_with_a_long_unbroken_display_name".into(),
            platinum: 12345,
            quantity: 42,
            status: "ingame".into(),
        };
        let orders = market::LiveOrders { sell: vec![order.clone()], buy: vec![order] };
        for width in [860.0, 275.0, 590.0, 320.0] {
            for _ in 0..3 {
                let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_width(width);
                    let content = ui.vertical(|ui| {
                        metrics(ui, &[("Lowest seller", "12,345p".into(), ACCENT), ("Owned", "42".into(), TEXT), ("Sold for", "12p".into(), GOOD)]);
                        order_book(ui, &orders);
                    });
                    assert!(content.response.rect.width() <= width + 1.0);
                    assert!(content.response.rect.height() < 300.0);
                });
                frame.textures_delta.clear();
            }
        }
    }

    #[test]
    fn search_query_matches_ascii_and_unicode() {
        let empty = SearchQuery::new("   ");
        assert!(empty.is_empty());
        assert!(empty.matches("Braton Prime"));

        let q = SearchQuery::new("  prime   barrel ");
        assert!(q.matches("Braton Prime Barrel"));
        assert!(q.matches("BRATON PRIME BARREL"));
        assert!(!q.matches("Braton Prime Receiver"));
        assert!(q.matches_multi(&["Braton Prime", "Barrel"]));
        assert!(!q.matches_multi(&["Braton Prime", "Stock"]));

        let uq = SearchQuery::new("é");
        assert!(uq.matches("Café"));
    }

    #[test]
    fn cmp_ignore_case_orders_ascii_and_unicode() {
        assert_eq!(cmp_ignore_case("braton", "BRATON"), Ordering::Equal);
        assert_eq!(cmp_ignore_case("ash", "Braton"), Ordering::Less);
        assert_eq!(cmp_ignore_case("Zakti", "ash"), Ordering::Greater);
        assert_eq!(cmp_ignore_case("café", "CAFÉ"), Ordering::Equal);
    }

    #[test]
    fn fmt_num_formats_thousands() {
        assert_eq!(fmt_num(0), "0");
        assert_eq!(fmt_num(999), "999");
        assert_eq!(fmt_num(1_000), "1,000");
        assert_eq!(fmt_num(1_234_567), "1,234,567");
    }
}
