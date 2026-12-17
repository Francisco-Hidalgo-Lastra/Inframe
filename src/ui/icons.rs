//! Item pictures from browse.wf, which serves the game's icons by their game
//! path. Downloads run on a background thread and are cached on disk.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::Result;
use eframe::egui::{self, ColorImage, TextureHandle};

const BASE_URL: &str = "https://browse.wf";

enum Slot {
    Loading,
    Ready(TextureHandle),
    Failed,
}

enum Picture<'a> {
    Loading,
    Ready(&'a TextureHandle),
    Missing,
}

pub struct Icons {
    slots: HashMap<String, Slot>,
    tx: Sender<(String, Result<ColorImage>)>,
    rx: Receiver<(String, Result<ColorImage>)>,
}

impl Default for Icons {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { slots: HashMap::new(), tx, rx }
    }
}

fn cache_path(path: &str) -> PathBuf {
    let name = path.trim_start_matches('/').replace('/', "_");
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("icons")
        .join(name)
}

/// Reads the icon from the disk cache, downloading it first when missing.
/// Decodes the image exactly once even on a cache miss.
fn load(path: &str) -> Result<ColorImage> {
    let file = cache_path(path);
    let im = match std::fs::read(&file) {
        Ok(b) => image::load_from_memory(&b)?.into_rgba8(),
        Err(_) => {
            let bytes = crate::catalog::fetch(&format!("{BASE_URL}{path}"))?;
            // Decode once: validates before caching and reuses the decoded pixels.
            let im = image::load_from_memory(&bytes)?.into_rgba8();
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let _ = std::fs::write(&file, &bytes);
            im
        }
    };
    let size = [im.width() as usize, im.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, &im))
}

impl Icons {
    /// The picture for a game icon path. The first call starts the download.
    fn get(&mut self, ctx: &egui::Context, path: &str) -> Picture<'_> {
        while let Ok((p, result)) = self.rx.try_recv() {
            let slot = match result {
                Ok(im) => Slot::Ready(ctx.load_texture(&p, im, egui::TextureOptions::LINEAR)),
                Err(e) => {
                    eprintln!("icon {p}: {e:#}");
                    Slot::Failed
                }
            };
            self.slots.insert(p, slot);
        }
        if !self.slots.contains_key(path) {
            self.slots.insert(path.to_owned(), Slot::Loading);
            let (tx, ctx, path) = (self.tx.clone(), ctx.clone(), path.to_owned());
            std::thread::spawn(move || {
                let result = load(&path);
                let _ = tx.send((path, result));
                ctx.request_repaint();
            });
        }
        match &self.slots[path] {
            Slot::Loading => Picture::Loading,
            Slot::Ready(t) => Picture::Ready(t),
            Slot::Failed => Picture::Missing,
        }
    }
}

/// The picture on a raised card, at most `max_width` wide. Shows a spinner
/// while it downloads and draws nothing if the download failed.
pub fn card(ui: &mut egui::Ui, icons: &mut Icons, path: &str, name: &str, max_width: f32) {
    let ctx = ui.ctx().clone();
    let picture = icons.get(&ctx, path);
    if matches!(picture, Picture::Missing) {
        return;
    }
    let width = ui.available_width().min(max_width);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(width, (width * 0.6).min(190.0)), egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
    ui.painter().rect_filled(rect, 8, super::widgets::RAISED);
    match picture {
        Picture::Ready(texture) => {
            let native = texture.resolution_vec2();
            let size = native * (rect.shrink(10.0).size() / native).min_elem();
            egui::Image::from_texture(texture)
                .paint_at(ui, egui::Rect::from_center_size(rect.center(), size));
        }
        Picture::Loading => {
            let spot = egui::Rect::from_center_size(rect.center(), egui::vec2(20.0, 20.0));
            egui::Spinner::new().paint_at(ui, spot);
        }
        Picture::Missing => {}
    }
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "needs network"]
    fn downloads_weapon_icon() {
        let im = super::load("/Lotus/Interface/Icons/StoreIcons/Weapons/SecondaryWeapons/Weapons/MaraDetron.png")
            .unwrap();
        let [w, h] = im.resolution();
        assert!(w > 64 && h > 64, "{w}x{h}");
    }
}
