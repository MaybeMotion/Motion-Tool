//! The MotionTool logo, drawn in code (see `brand_draw.rs`, shared with `build.rs`).

use eframe::egui;

pub use crate::brand_draw::icon_rgba;

pub fn icon_data(size: u32) -> egui::IconData {
    egui::IconData { rgba: icon_rgba(size), width: size, height: size }
}

pub fn texture(ctx: &egui::Context) -> egui::TextureHandle {
    ctx.load_texture("brand", egui::ColorImage::from_rgba_unmultiplied([128, 128], &icon_rgba(128)), egui::TextureOptions::LINEAR)
}
