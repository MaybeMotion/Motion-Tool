//! App icons for the Apps page, built into the exe (assets\icons\<app id>.png,
//! 96 px). Decoded the first time each one is drawn. Apps without one (and
//! your own entries) get a monogram tile instead.

use std::collections::HashMap;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

mod table {
    include!(concat!(env!("OUT_DIR"), "/icons.rs"));
}

#[derive(Default)]
pub struct Icons {
    loaded: HashMap<String, Option<TextureHandle>>,
}

impl Icons {
    pub fn get(&mut self, ctx: &egui::Context, id: &str) -> Option<TextureHandle> {
        if let Some(t) = self.loaded.get(id) {
            return t.clone();
        }
        let tex = table::ICONS.iter().find(|(name, _)| *name == id).and_then(|(_, bytes)| decode(bytes)).map(|img| ctx.load_texture(format!("app-icon-{id}"), img, TextureOptions::LINEAR));
        self.loaded.insert(id.to_string(), tex.clone());
        tex
    }
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_decodes_and_matches_an_app() {
        let cat = motiontool_core::apps::Catalogue::builtin();
        assert!(table::ICONS.len() >= 40);
        for (id, bytes) in table::ICONS {
            let img = decode(bytes).unwrap_or_else(|| panic!("{id}.png doesn't decode"));
            assert_eq!(img.size, [96, 96], "{id}");
            assert!(cat.get(id).is_some(), "{id}.png has no app in apps.toml");
        }
    }
}
