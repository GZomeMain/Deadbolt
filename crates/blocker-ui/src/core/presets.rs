use std::fs;
use std::mem::size_of;
use std::path::Path;
use std::ptr::null_mut;

use shared::schema::{normalize_domain, BlockMode, BlockProfile, BlockRule};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};

#[derive(Debug, Clone, Copy)]
pub struct SiteCategoryPack {
    pub label: &'static str,
    pub domains: &'static [&'static str],
}

pub const WEBSITE_CATEGORY_PACKS: &[SiteCategoryPack] = &[
    SiteCategoryPack {
        label: "+ Social Media",
        domains: &[
            "reddit.com",
            "x.com",
            "twitter.com",
            "instagram.com",
            "facebook.com",
            "tiktok.com",
            "threads.net",
        ],
    },
    SiteCategoryPack {
        label: "+ Video & Streaming",
        domains: &["youtube.com", "twitch.tv", "netflix.com", "kick.com"],
    },
    SiteCategoryPack {
        label: "+ Gaming & Chat",
        domains: &[
            "discord.com",
            "store.steampowered.com",
            "twitch.tv",
            "roblox.com",
        ],
    },
    SiteCategoryPack {
        label: "+ News & Forums",
        domains: &["news.ycombinator.com", "bbc.com", "cnn.com", "4chan.org"],
    },
];

#[derive(Debug, Clone, Copy)]
pub struct AppCategoryPack {
    pub label: &'static str,
    pub exes: &'static [&'static str],
}

pub const APP_CATEGORY_PACKS: &[AppCategoryPack] = &[
    AppCategoryPack {
        label: "+ Game Launchers",
        exes: &[
            "steam.exe",
            "EpicGamesLauncher.exe",
            "Battle.net.exe",
            "RiotClientServices.exe",
        ],
    },
    AppCategoryPack {
        label: "+ Chat & Social",
        exes: &["Discord.exe", "Telegram.exe", "WhatsApp.exe"],
    },
    AppCategoryPack {
        label: "+ Bypass Tools",
        exes: &["taskmgr.exe", "regedit.exe"],
    },
];

/// Appends normalized domains from `domains` into `target` without duplicates.
/// Returns the number of newly added domains.
pub fn merge_domains(target: &mut Vec<String>, domains: &[&str]) -> usize {
    let mut added = 0;
    for raw in domains {
        if let Some(norm) = normalize_domain(raw) {
            if !target.iter().any(|d| d.eq_ignore_ascii_case(&norm)) {
                target.push(norm);
                added += 1;
            }
        }
    }
    added
}

/// Appends executables from `exes` into `target` case-insensitively without duplicates.
/// Returns the number of newly added executables.
pub fn merge_exes(target: &mut Vec<String>, exes: &[&str]) -> usize {
    let mut added = 0;
    for raw in exes {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !target.iter().any(|e| e.eq_ignore_ascii_case(trimmed)) {
            target.push(trimmed.to_string());
            added += 1;
        }
    }
    added
}

/// Validates and parses a JSON `BlockProfile` for profile import.
pub fn parse_imported_profile_json(raw: &str) -> Result<BlockProfile, String> {
    let mut profile: BlockProfile = serde_json::from_str(raw)
        .map_err(|e| format!("Invalid Deadbolt profile JSON: {e}"))?;
    profile.enabled = false; // Imported profiles start unlocked/ready so user reviews before arming
    if profile.name.trim().is_empty() {
        profile.name = if profile.id.trim().is_empty() {
            "Imported Profile".to_string()
        } else {
            profile.id.clone()
        };
    }
    validate_imported_rule(&profile.rule)?;
    Ok(profile)
}

fn validate_imported_rule(rule: &BlockRule) -> Result<(), String> {
    if let Some(yt) = &rule.youtube {
        for ch in &yt.channel_ids {
            if !ch.starts_with("UC") || ch.len() < 10 {
                return Err(format!(
                    "Invalid YouTube channel ID '{ch}' (expected canonical UC... ID)."
                ));
            }
        }
    }
    if let Some(web) = &rule.websites {
        for d in &web.domains {
            if normalize_domain(d).is_none() {
                return Err(format!("Invalid website domain '{d}'."));
            }
        }
        if web.mode == BlockMode::Allowlist && web.domains.is_empty() {
            // Valid empty allowlist (blocks all sites), allowed intentionally
        }
    }
    Ok(())
}

/// Writes a `BlockProfile` to `path` as pretty JSON.
pub fn export_profile_to_file(profile: &BlockProfile, path: &Path) -> Result<(), String> {
    let json = serde_json::to_string_pretty(profile)
        .map_err(|e| format!("Failed serializing profile: {e}"))?;
    fs::write(path, json).map_err(|e| format!("Failed writing '{}': {e}", path.display()))
}

/// Reads and validates a `BlockProfile` from `path`.
pub fn import_profile_from_file(path: &Path) -> Result<BlockProfile, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed reading '{}': {e}", path.display()))?;
    parse_imported_profile_json(&raw)
}

/// Opens a native Windows Save File dialog for `.json` profile export.
pub fn pick_save_json_path(default_name: &str) -> Option<std::path::PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let suggested = format!("{default_name}.json");
    for (i, ch) in suggested.encode_utf16().take(file_buf.len() - 1).enumerate() {
        file_buf[i] = ch;
    }

    let filter: Vec<u16> = "Deadbolt Profile (*.json)\0*.json\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Export Deadbolt Profile\0".encode_utf16().collect();
    let def_ext: Vec<u16> = "json\0".encode_utf16().collect();

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
    ofn.hwndOwner = null_mut();

    let ok = unsafe { GetSaveFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path_str = String::from_utf16_lossy(&file_buf[..end]);
    (!path_str.is_empty()).then(|| std::path::PathBuf::from(path_str))
}

/// Opens a native Windows Open File dialog for `.json` profile import.
pub fn pick_open_json_path() -> Option<std::path::PathBuf> {
    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> = "Deadbolt Profile (*.json)\0*.json\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Import Deadbolt Profile\0".encode_utf16().collect();

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    ofn.hwndOwner = null_mut();

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path_str = String::from_utf16_lossy(&file_buf[..end]);
    (!path_str.is_empty()).then(|| std::path::PathBuf::from(path_str))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::schema::{LockType, UnlockMethod, WebsiteRule, YoutubeRule};

    #[test]
    fn merges_domains_and_exes_case_insensitively_without_duplicates() {
        let mut domains = vec!["reddit.com".to_string()];
        let added = merge_domains(&mut domains, &["https://www.Reddit.com/", "x.com", "bad domain"]);
        assert_eq!(added, 1);
        assert_eq!(domains, vec!["reddit.com", "x.com"]);

        let mut exes = vec!["Discord.exe".to_string()];
        let added_exes = merge_exes(&mut exes, &["discord.exe", "steam.exe", "  "]);
        assert_eq!(added_exes, 1);
        assert_eq!(exes, vec!["Discord.exe", "steam.exe"]);
    }

    #[test]
    fn import_export_roundtrip_disarms_lock_and_validates_fields() {
        let profile = BlockProfile {
            id: "focus".into(),
            name: "Focus".into(),
            enabled: true,
            rule: BlockRule {
                websites: Some(WebsiteRule {
                    mode: BlockMode::Blocklist,
                    domains: vec!["reddit.com".into()],
                }),
                youtube: Some(YoutubeRule {
                    mode: BlockMode::Allowlist,
                    channel_ids: vec!["UC2C_jShtL725hvbm1arSV9w".into()],
                    handles: vec![],
                    block_home_feed: true,
                    block_shorts: true,
                    block_search: false,
                    block_embeds: false,
                    block_live: false,
                }),
                ..Default::default()
            },
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 1800,
            },
            unlock_method: UnlockMethod::Cooldown { wait_secs: 120 },
        };

        let dir = std::env::temp_dir().join(format!("deadbolt_preset_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("focus.json");

        export_profile_to_file(&profile, &file).unwrap();
        let imported = import_profile_from_file(&file).unwrap();
        assert!(!imported.enabled);
        assert_eq!(imported.name, "Focus");
        assert_eq!(imported.rule, profile.rule);

        assert!(parse_imported_profile_json(r#"{"id":"x","name":"X","enabled":false,"rule":{"youtube":{"mode":"allowlist","channel_ids":["not-uc"]}},"lock_type":{"type":"timer","remaining_monotonic_secs":60},"unlock_method":{"type":"unbreakable"}}"#).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
