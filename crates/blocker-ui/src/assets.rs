use std::borrow::Cow;

use gpui_kit::{App, AssetSource, Result, SharedString};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "assets"]
pub struct EmbeddedAssets;

/// Asset source serving Deadbolt's embedded fonts & Lucide/component SVGs.
pub struct DeadboltAssets;

impl AssetSource for DeadboltAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(EmbeddedAssets::get(path).map(|file| file.data))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths: Vec<SharedString> = EmbeddedAssets::iter()
            .filter(|file| file.starts_with(path))
            .map(|file| file.to_string().into())
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Registers embedded `Inter` and `JetBrains Mono` fonts with GPUI's text system
/// so typography never falls back to missing-glyph boxes (`□`).
pub fn register_embedded_fonts(cx: &App) {
    let mut fonts: Vec<Cow<'static, [u8]>> = Vec::new();
    for path in [
        "fonts/Inter-Regular.ttf",
        "fonts/JetBrainsMono-Regular.ttf",
    ] {
        if let Some(file) = EmbeddedAssets::get(path) {
            fonts.push(file.data);
        }
    }
    if !fonts.is_empty() {
        let _ = cx.text_system().add_fonts(fonts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fonts_and_component_icons_load() {
        let assets = DeadboltAssets;
        let inter = assets.load("fonts/Inter-Regular.ttf").unwrap();
        assert!(inter.is_some_and(|b| b.len() > 100_000));

        let mono = assets.load("fonts/JetBrainsMono-Regular.ttf").unwrap();
        assert!(mono.is_some_and(|b| b.len() > 50_000));

        for path in [
            "icons/deadbolt-mark.svg",
            "icons/house.svg",
            "icons/window-close.svg",
            "icons/window-minimize.svg",
            "icons/window-maximize.svg",
            "icons/window-restore.svg",
            "icons/check.svg",
            "icons/minus.svg",
            "icons/eye.svg",
            "icons/eye-off.svg",
            "icons/chevron-down.svg",
            "icons/chevron-left.svg",
            "icons/chevron-right.svg",
            "icons/close.svg",
            "icons/external-link.svg",
            "icons/loader.svg",
            "icons/loader-circle.svg",
        ] {
            let icon = assets.load(path).unwrap();
            assert!(
                icon.is_some_and(|b| !b.is_empty()),
                "missing embedded component icon: {path}"
            );
        }
    }
}
