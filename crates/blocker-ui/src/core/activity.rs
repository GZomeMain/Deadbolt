use blocker_svc::enforcer::{evaluate_enforcement, EnforcementAction};
use blocker_svc::win_os::{WinProcessEnumerator, WinWindowEnumerator};
use chrono::{DateTime, Local, Utc};
use shared::os::{ProcessEnumerator, WindowEnumerator};
use shared::protocol::ActivityLogEntry;
use shared::schema::{BlockProfile, EffectiveRule};

use super::actions::SemanticTone;
use super::diagnostics::SvcHealthState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityFilter {
    All,
    Kills,
    Windows,
}

#[derive(Debug, Clone)]
pub enum DryRunRow {
    Terminate {
        pid: u32,
        exe: String,
        path: String,
        reason: String,
    },
    CloseWindow {
        hwnd: isize,
        pid: u32,
        title: String,
        reason: String,
    },
}

pub fn run_local_dry_run(profile: &BlockProfile) -> Result<(usize, usize, Vec<DryRunRow>), String> {
    let eff = EffectiveRule::from_single_rule(
        &profile.rule,
        profile.display_remaining_secs(Utc::now()).max(60),
    );
    let procs = WinProcessEnumerator::new()
        .enumerate_processes()
        .map_err(|e| format!("Failed enumerating processes: {e}"))?;
    let wins = WinWindowEnumerator
        .enumerate_windows()
        .map_err(|e| format!("Failed enumerating windows: {e}"))?;
    let actions = evaluate_enforcement(&eff, &procs, &wins, std::process::id());
    let rows = actions
        .into_iter()
        .map(|a| match a {
            EnforcementAction::TerminateProcess {
                pid,
                exe,
                full_path,
                reason,
            } => DryRunRow::Terminate {
                pid,
                exe,
                path: full_path,
                reason,
            },
            EnforcementAction::CloseWindow {
                hwnd,
                pid,
                title,
                reason,
            } => DryRunRow::CloseWindow {
                hwnd,
                pid,
                title,
                reason,
            },
        })
        .collect();
    Ok((procs.len(), wins.len(), rows))
}

pub fn friendly_app_name(exe: &str) -> String {
    let lower = exe.trim().to_ascii_lowercase();
    match lower.as_str() {
        "zen.exe" => "Zen Browser".to_string(),
        "chrome.exe" => "Google Chrome".to_string(),
        "msedge.exe" => "Microsoft Edge".to_string(),
        "brave.exe" => "Brave Browser".to_string(),
        "firefox.exe" => "Firefox".to_string(),
        "vivaldi.exe" => "Vivaldi".to_string(),
        "opera.exe" => "Opera".to_string(),
        "thorium.exe" => "Thorium".to_string(),
        "chromium.exe" => "Chromium".to_string(),
        "waterfox.exe" => "Waterfox".to_string(),
        "librewolf.exe" => "LibreWolf".to_string(),
        "floorp.exe" => "Floorp".to_string(),
        "taskmgr.exe" => "Task Manager".to_string(),
        "regedit.exe" => "Registry Editor".to_string(),
        "discord.exe" => "Discord".to_string(),
        "steam.exe" => "Steam".to_string(),
        "spotify.exe" => "Spotify".to_string(),
        "unknown" | "" => "Unknown App".to_string(),
        _ => {
            let stem = exe
                .trim()
                .strip_suffix(".exe")
                .or_else(|| exe.trim().strip_suffix(".EXE"))
                .unwrap_or(exe.trim());
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "Unknown App".to_string(),
            }
        }
    }
}

pub fn friendly_reason(reason: &str) -> String {
    let lower = reason.trim().to_ascii_lowercase();
    if lower.contains("matched blocked_exes") {
        "Blocked app rule".to_string()
    } else if lower.contains("picture-in-picture") {
        "Picture-in-Picture video window blocked".to_string()
    } else if lower.contains("heartbeat") || lower.contains("pong") {
        "Browser extension stopped responding".to_string()
    } else if lower.contains("not in allowed_browsers") {
        "Browser is not in your allowed browsers list".to_string()
    } else if lower.contains("bypass cli flag") {
        "Blocked private/incognito or bypass launch flag".to_string()
    } else if let Some(idx) = reason.find("window title matched '") {
        let rest = &reason[idx + "window title matched '".len()..];
        let kw = rest.trim_end_matches('\'');
        format!("Window matched blocked keyword \"{kw}\"")
    } else if lower.contains("brave companion") {
        "Blocked Tor/VPN companion browser".to_string()
    } else {
        reason.to_string()
    }
}

pub fn friendly_timestamp(raw: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw.trim()) {
        dt.with_timezone(&Local).format("%b %d, %H:%M:%S").to_string()
    } else {
        raw.to_string()
    }
}

pub fn svc_state_label(state: SvcHealthState) -> (&'static str, SemanticTone) {
    match state {
        SvcHealthState::Running => ("RUNNING", SemanticTone::Sage),
        SvcHealthState::Stopped => ("STOPPED", SemanticTone::Crimson),
        SvcHealthState::StopPending => ("STOPPING", SemanticTone::Ochre),
        SvcHealthState::NotInstalledOrDenied => ("NOT INSTALLED", SemanticTone::Muted),
    }
}

#[derive(Debug, Clone)]
pub struct OwnedActivityBurstGroup {
    pub key: String,
    pub entry_indices: Vec<usize>,
}

fn burst_signature(e: &ActivityLogEntry) -> (String, String, String, String) {
    (
        e.action.to_ascii_lowercase(),
        e.exe.to_ascii_lowercase(),
        friendly_reason(&e.reason),
        e.title
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase(),
    )
}

fn parse_rfc3339_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Groups pre-filtered activity log indices into consecutive identical burst groups within `window_secs`.
pub fn group_activity_burst_indices(
    entries: &[ActivityLogEntry],
    filtered_indices: &[usize],
    window_secs: i64,
) -> Vec<OwnedActivityBurstGroup> {
    let mut groups: Vec<OwnedActivityBurstGroup> = Vec::new();
    let mut prev_sig: Option<(String, String, String, String)> = None;
    let mut prev_ts: Option<DateTime<Utc>> = None;

    for (pos, &entry_idx) in filtered_indices.iter().enumerate() {
        let entry = &entries[entry_idx];
        let sig = burst_signature(entry);
        let ts = parse_rfc3339_utc(&entry.timestamp);
        let within_window = match (prev_ts, ts) {
            (Some(a), Some(b)) => (a - b).num_seconds().abs() <= window_secs,
            _ => true,
        };

        if prev_sig.as_ref() == Some(&sig) && within_window {
            if let Some(last) = groups.last_mut() {
                last.entry_indices.push(entry_idx);
                prev_ts = ts;
                continue;
            }
        }

        let key = format!("{pos}:{}:{}:{}", entry.timestamp, entry.action, entry.exe);
        groups.push(OwnedActivityBurstGroup {
            key,
            entry_indices: vec![entry_idx],
        });
        prev_sig = Some(sig);
        prev_ts = ts;
    }

    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(ts: &str, exe: &str, reason: &str) -> ActivityLogEntry {
        ActivityLogEntry {
            timestamp: ts.to_string(),
            action: "KILL".to_string(),
            pid: 100,
            exe: exe.to_string(),
            cmdline: String::new(),
            title: None,
            reason: reason.to_string(),
        }
    }

    #[test]
    fn groups_consecutive_identical_bursts_within_window() {
        let a = mk_entry(
            "2026-12-16T08:00:10Z",
            "chrome.exe",
            "missing heartbeat pong",
        );
        let b = mk_entry(
            "2026-12-16T08:00:05Z",
            "chrome.exe",
            "missing heartbeat pong",
        );
        let c = mk_entry(
            "2026-12-16T07:50:00Z",
            "chrome.exe",
            "missing heartbeat pong",
        );
        let d = mk_entry("2026-12-16T07:49:55Z", "steam.exe", "matched blocked_exes");

        let all = vec![a, b, c, d];
        let owned = group_activity_burst_indices(&all, &[0, 1, 2, 3], 60);
        assert_eq!(owned.len(), 3);
        assert_eq!(owned[0].entry_indices, vec![0, 1]);
        assert_eq!(owned[1].entry_indices, vec![2]);
        assert_eq!(owned[2].entry_indices, vec![3]);
    }
}
