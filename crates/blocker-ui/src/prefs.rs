use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const ZOOM_PRESETS: [f32; 4] = [0.85, 1.0, 1.15, 1.25];
pub const MIN_ZOOM: f32 = 0.85;
pub const MAX_ZOOM: f32 = 1.25;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub zoom_factor: f32,
    pub skipped_version: Option<String>,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            zoom_factor: 1.0,
            skipped_version: None,
        }
    }
}

impl UiPrefs {
    pub fn prefs_path() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|local| PathBuf::from(local).join("Deadbolt").join("ui-prefs.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::prefs_path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &std::path::Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut prefs: Self = serde_json::from_str(&raw).unwrap_or_default();
        prefs.zoom_factor = normalize_zoom(prefs.zoom_factor);
        prefs
    }

    pub fn save(&self) {
        if let Some(path) = Self::prefs_path() {
            let _ = self.save_to(&path);
        }
    }

    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(path, json)
    }
}

pub fn normalize_zoom(z: f32) -> f32 {
    if !z.is_finite() {
        return 1.0;
    }
    let clamped = z.clamp(MIN_ZOOM, MAX_ZOOM);
    // Snap to nearest preset if within epsilon, otherwise round to 2 decimals.
    for &p in &ZOOM_PRESETS {
        if (clamped - p).abs() < 0.03 {
            return p;
        }
    }
    (clamped * 100.0).round() / 100.0
}

pub fn step_zoom_up(current: f32) -> f32 {
    let cur = normalize_zoom(current);
    for &p in &ZOOM_PRESETS {
        if p > cur + 0.01 {
            return p;
        }
    }
    MAX_ZOOM
}

pub fn step_zoom_down(current: f32) -> f32 {
    let cur = normalize_zoom(current);
    for &p in ZOOM_PRESETS.iter().rev() {
        if p < cur - 0.01 {
            return p;
        }
    }
    MIN_ZOOM
}

pub fn format_zoom_pct(z: f32) -> String {
    format!("{}%", (normalize_zoom(z) * 100.0).round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_and_normalization_work() {
        assert_eq!(normalize_zoom(f32::NAN), 1.0);
        assert_eq!(normalize_zoom(0.5), 0.85);
        assert_eq!(normalize_zoom(2.0), 1.25);
        assert_eq!(step_zoom_up(0.85), 1.0);
        assert_eq!(step_zoom_up(1.0), 1.15);
        assert_eq!(step_zoom_up(1.15), 1.25);
        assert_eq!(step_zoom_up(1.25), 1.25);
        assert_eq!(step_zoom_down(1.25), 1.15);
        assert_eq!(step_zoom_down(1.0), 0.85);
        assert_eq!(step_zoom_down(0.85), 0.85);
    }

    #[test]
    fn prefs_roundtrip_on_disk() {
        let dir = std::env::temp_dir().join(format!("deadbolt_prefs_test_{}", std::process::id()));
        let path = dir.join("ui-prefs.json");
        let prefs = UiPrefs {
            zoom_factor: 1.15,
            skipped_version: Some("0.2.0".into()),
        };
        prefs.save_to(&path).unwrap();
        let loaded = UiPrefs::load_from(&path);
        assert_eq!(loaded, prefs);
        let _ = fs::remove_dir_all(&dir);
    }
}
