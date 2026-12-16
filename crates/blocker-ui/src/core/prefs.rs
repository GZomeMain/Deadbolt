use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::actions::{CooldownUnit, MAX_COOLDOWN_SECS, MIN_COOLDOWN_SECS};

pub const ZOOM_PRESETS: [f32; 4] = [0.85, 1.0, 1.15, 1.25];
pub const MIN_ZOOM: f32 = 0.85;
pub const MAX_ZOOM: f32 = 1.25;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickLockPrefs {
    pub name: String,
    pub mins: u64,
    pub until_mode: bool,
    pub until_date_str: String,
    pub until_time_str: String,
    pub block_shorts: bool,
    pub block_home: bool,
    pub block_taskmgr: bool,
    pub block_pip: bool,
    pub blocked_sites_text: String,
    pub unlock_kind: usize,
    pub random_chars: usize,
    pub cooldown_secs: u64,
    pub cooldown_unit: CooldownUnit,
}

impl Default for QuickLockPrefs {
    fn default() -> Self {
        Self {
            name: "Focus Sprint".into(),
            mins: 30,
            until_mode: false,
            until_date_str: String::new(),
            until_time_str: "23:59".into(),
            block_shorts: true,
            block_home: true,
            block_taskmgr: true,
            block_pip: false,
            blocked_sites_text: String::new(),
            unlock_kind: 0,
            random_chars: 32,
            cooldown_secs: 120,
            cooldown_unit: CooldownUnit::Mins,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub zoom_factor: f32,
    pub skipped_version: Option<String>,
    pub channel_titles: HashMap<String, String>,
    pub quick_lock: QuickLockPrefs,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default = "default_true")]
    pub notify_phase_and_expiry: bool,
    #[serde(default)]
    pub sound_alerts: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            zoom_factor: 1.0,
            skipped_version: None,
            channel_titles: HashMap::new(),
            quick_lock: QuickLockPrefs::default(),
            minimize_to_tray: true,
            notify_phase_and_expiry: true,
            sound_alerts: false,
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
        prefs.quick_lock.mins = prefs.quick_lock.mins.clamp(1, 1440);
        prefs.quick_lock.random_chars = prefs.quick_lock.random_chars.clamp(20, 500);
        prefs.quick_lock.cooldown_secs = prefs
            .quick_lock
            .cooldown_secs
            .clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS);
        cap_channel_titles(&mut prefs.channel_titles, None);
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
        let tmp_name = format!(
            "{}.tmp",
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("ui-prefs.json")
        );
        let tmp_path = path.with_file_name(tmp_name);
        {
            let mut f = fs::File::create(&tmp_path)?;
            f.write_all(json.as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp_path, path)
    }
}

pub const MAX_CHANNEL_TITLES: usize = 500;

/// Caps cached YouTube channel titles at `MAX_CHANNEL_TITLES`, keeping `preserve_id` if present.
pub fn cap_channel_titles(map: &mut HashMap<String, String>, preserve_id: Option<&str>) {
    while map.len() > MAX_CHANNEL_TITLES {
        let evict = map
            .keys()
            .find(|k| preserve_id != Some(k.as_str()))
            .cloned();
        match evict {
            Some(k) => {
                map.remove(&k);
            }
            None => break,
        }
    }
}

pub fn normalize_zoom(z: f32) -> f32 {
    if !z.is_finite() {
        return 1.0;
    }
    let clamped = z.clamp(MIN_ZOOM, MAX_ZOOM);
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
    fn prefs_roundtrip_on_disk_and_persists_metadata() {
        let dir = std::env::temp_dir().join(format!("deadbolt_prefs_test_{}", std::process::id()));
        let path = dir.join("ui-prefs.json");
        let mut titles = HashMap::new();
        titles.insert("UC2C_jShtL725hvbm1arSV9w".into(), "CGP Grey".into());

        let prefs = UiPrefs {
            zoom_factor: 1.15,
            skipped_version: Some("0.2.0".into()),
            channel_titles: titles,
            quick_lock: QuickLockPrefs {
                name: "Deep Focus".into(),
                mins: 45,
                until_mode: true,
                until_date_str: "24/12/2026".into(),
                until_time_str: "22:30".into(),
                block_shorts: true,
                block_home: true,
                block_taskmgr: true,
                block_pip: true,
                blocked_sites_text: "reddit.com, x.com".into(),
                unlock_kind: 1,
                random_chars: 40,
                cooldown_secs: 259_200,
                cooldown_unit: CooldownUnit::Days,
            },
            minimize_to_tray: false,
            notify_phase_and_expiry: false,
            sound_alerts: true,
        };
        prefs.save_to(&path).unwrap();
        let loaded = UiPrefs::load_from(&path);
        assert_eq!(loaded, prefs);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefs_loads_older_json_missing_new_fields() {
        let dir = std::env::temp_dir().join(format!("deadbolt_prefs_compat_{}", std::process::id()));
        let path = dir.join("ui-prefs.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, r#"{"zoom_factor": 1.25, "skipped_version": "0.1.5"}"#).unwrap();
        let loaded = UiPrefs::load_from(&path);
        assert_eq!(loaded.zoom_factor, 1.25);
        assert_eq!(loaded.skipped_version.as_deref(), Some("0.1.5"));
        assert!(loaded.channel_titles.is_empty());
        assert_eq!(loaded.quick_lock.mins, 30);
        assert!(!loaded.quick_lock.until_mode);
        assert_eq!(loaded.quick_lock.until_time_str, "23:59");
        assert_eq!(loaded.quick_lock.cooldown_unit, CooldownUnit::Mins);
        assert!(loaded.minimize_to_tray);
        assert!(loaded.notify_phase_and_expiry);
        assert!(!loaded.sound_alerts);
        let _ = fs::remove_dir_all(&dir);
    }
}
