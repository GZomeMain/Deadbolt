use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, NaiveTime, Timelike, Utc, Weekday};
use rand::RngCore;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

use crate::hmac_auth::{compute_state_hmac, verify_state_hmac};
use crate::os::DataProtector;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockMode {
    Allowlist,
    Blocklist,
}

impl Default for BlockMode {
    fn default() -> Self {
        Self::Blocklist
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserEngine {
    Chromium,
    Gecko,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowedBrowser {
    pub exe: String,
    pub engine: BrowserEngine,
    #[serde(default)]
    pub allowed_user_data_dirs: Vec<String>,
}

/// Exempted renderer executable (e.g. Obsidian, VS Code) matched by verified exe/PE metadata/path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExemptRenderer {
    pub exe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_contains: Option<String>,
}

impl<'de> Deserialize<'de> for ExemptRenderer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Simple(String),
            Detailed {
                exe: String,
                #[serde(default)]
                original_filename: Option<String>,
                #[serde(default)]
                path_contains: Option<String>,
            },
        }
        match Repr::deserialize(deserializer)? {
            Repr::Simple(exe) => Ok(Self {
                exe,
                original_filename: None,
                path_contains: None,
            }),
            Repr::Detailed {
                exe,
                original_filename,
                path_contains,
            } => Ok(Self {
                exe,
                original_filename,
                path_contains,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YoutubeRule {
    pub mode: BlockMode,
    #[serde(default)]
    pub channel_ids: Vec<String>,
    #[serde(default)]
    pub handles: Vec<String>,
    #[serde(default)]
    pub block_home_feed: bool,
    #[serde(default)]
    pub block_shorts: bool,
    #[serde(default)]
    pub block_search: bool,
    #[serde(default)]
    pub block_embeds: bool,
    #[serde(default)]
    pub block_live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebsiteRule {
    pub mode: BlockMode,
    #[serde(default)]
    pub domains: Vec<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

/// Normalizes a user-entered website domain or URL into a bare lowercase hostname
/// (e.g. `https://www.reddit.com/r/rust` -> `reddit.com`).
pub fn normalize_domain(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix("https://") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix("http://") {
        s = rest.to_string();
    }
    if let Some((host_port, _)) = s.split_once('/') {
        s = host_port.to_string();
    }
    if let Some((host_only, _)) = s.split_once('?') {
        s = host_only.to_string();
    }
    if let Some((host_only, _)) = s.split_once('#') {
        s = host_only.to_string();
    }
    if let Some((host_only, _)) = s.split_once(':') {
        s = host_only.to_string();
    }
    while let Some(stripped) = s.strip_prefix("*.") {
        s = stripped.to_string();
    }
    if let Some(stripped) = s.strip_prefix("www.") {
        s = stripped.to_string();
    }
    let clean = s.trim_matches('.');
    if clean.is_empty()
        || (!clean.contains('.') && clean != "localhost")
        || clean
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
    {
        return None;
    }
    Some(clean.to_string())
}

/// Returns `true` if `host` matches `domain` exactly or as a subdomain (`sub.domain`).
pub fn host_matches_domain(host: &str, domain: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = domain.trim().trim_matches('.').to_ascii_lowercase();
    if h.is_empty() || d.is_empty() {
        return false;
    }
    h == d || h.ends_with(&format!(".{d}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BlockRule {
    #[serde(default)]
    pub mode: BlockMode,
    #[serde(default)]
    pub blocked_exes: Vec<String>,
    #[serde(default)]
    pub blocked_window_titles: Vec<String>,
    #[serde(default)]
    pub allowed_browsers: Vec<AllowedBrowser>,
    #[serde(default)]
    pub exempt_renderer_exes: Vec<ExemptRenderer>,
    #[serde(default)]
    pub youtube: Option<YoutubeRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websites: Option<WebsiteRule>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub block_pip: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScheduleWindow {
    #[serde(default)]
    pub days: Vec<Weekday>,
    pub start_hhmm: String,
    pub end_hhmm: String,
    /// Offset from UTC in minutes (e.g. `+330` for UTC+05:30). `0` = UTC (legacy default).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub utc_offset_mins: i32,
}

/// Parses `"HH:MM"` (`"00:00"`..`"23:59"`) into minutes `0..=1439`, plus `"24:00"` into `1440` (end of day).
pub fn parse_schedule_hhmm(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed == "24:00" {
        return Some(1440);
    }
    NaiveTime::parse_from_str(trimmed, "%H:%M")
        .ok()
        .map(|t| t.hour() * 60 + t.minute())
}

const WEEKDAYS_MON_FIRST: [Weekday; 7] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
    Weekday::Sat,
    Weekday::Sun,
];

/// Computes canonical UTC weekly coverage across 7×1440 = 10,080 minutes (`Mon 00:00`..`Sun 23:59`).
/// Empty `windows` means always-on (all `true`). Each local `(weekday, minute)` covered by any
/// window is shifted by `-utc_offset_mins` modulo `10_080` into canonical UTC space.
pub fn schedule_coverage_bitset(windows: &[ScheduleWindow]) -> [bool; 10_080] {
    if windows.is_empty() {
        return [true; 10_080];
    }

    let mut covered = [false; 10_080];
    for w in windows {
        let Some(start) = parse_schedule_hhmm(&w.start_hhmm) else {
            continue;
        };
        let Some(end) = parse_schedule_hhmm(&w.end_hhmm) else {
            continue;
        };
        if start >= 1440 {
            continue;
        }

        for (day_idx, &weekday) in WEEKDAYS_MON_FIRST.iter().enumerate() {
            if !w.days.is_empty() && !w.days.contains(&weekday) {
                continue;
            }
            let day_base = (day_idx as i64) * 1440;
            let mark_range = |covered: &mut [bool; 10_080], base: i64, from: u32, to: u32| {
                for m in from..to {
                    let utc_min = (base + i64::from(m) - i64::from(w.utc_offset_mins))
                        .rem_euclid(10_080) as usize;
                    covered[utc_min] = true;
                }
            };

            if start == end {
                mark_range(&mut covered, day_base, 0, 1440);
            } else if start < end {
                mark_range(&mut covered, day_base, start, end);
            } else {
                // Overnight: today's start..24:00 plus next day's 00:00..end
                mark_range(&mut covered, day_base, start, 1440);
                let next_day_base = (((day_idx + 1) % 7) as i64) * 1440;
                mark_range(&mut covered, next_day_base, 0, end);
            }
        }
    }
    covered
}

impl ScheduleWindow {
    /// Evaluates whether `now_utc` falls inside this scheduled time window
    /// (shifted by `utc_offset_mins` when evaluating local-time windows).
    /// Supports same-day windows (`09:00`..`17:00`, `22:00`..`24:00`) and overnight windows (`22:00`..`06:00`).
    pub fn matches(&self, now_utc: DateTime<Utc>) -> bool {
        let Some(start) = parse_schedule_hhmm(&self.start_hhmm) else {
            return false;
        };
        let Some(end) = parse_schedule_hhmm(&self.end_hhmm) else {
            return false;
        };
        if start >= 1440 {
            return false;
        }
        let local_dt = now_utc + chrono::Duration::minutes(self.utc_offset_mins as i64);
        let now_mins = local_dt.hour() * 60 + local_dt.minute();
        let today = local_dt.weekday();

        if start == end {
            return self.days.is_empty() || self.days.contains(&today);
        }

        if start < end {
            let day_ok = self.days.is_empty() || self.days.contains(&today);
            day_ok && now_mins >= start && now_mins < end
        } else {
            // Overnight window: either today's start..24:00 or yesterday's 00:00..end
            let yesterday = today.pred();
            let matches_today =
                (self.days.is_empty() || self.days.contains(&today)) && now_mins >= start;
            let matches_yesterday =
                (self.days.is_empty() || self.days.contains(&yesterday)) && now_mins < end;
            matches_today || matches_yesterday
        }
    }
}

/// Formats a concise human-readable summary of the targets configured in a `BlockRule`.
pub fn format_target_summary(rule: &BlockRule) -> String {
    let mut parts = Vec::new();
    if !rule.blocked_exes.is_empty() {
        parts.push(format!(
            "{} app{}",
            rule.blocked_exes.len(),
            if rule.blocked_exes.len() == 1 { "" } else { "s" }
        ));
    }
    if !rule.blocked_window_titles.is_empty() {
        parts.push(format!(
            "{} window title{}",
            rule.blocked_window_titles.len(),
            if rule.blocked_window_titles.len() == 1 { "" } else { "s" }
        ));
    }
    if !rule.allowed_browsers.is_empty() {
        parts.push(format!(
            "{} allowed browser{}",
            rule.allowed_browsers.len(),
            if rule.allowed_browsers.len() == 1 { "" } else { "s" }
        ));
    }
    if let Some(web) = &rule.websites {
        let label = match web.mode {
            BlockMode::Allowlist => "allowed sites",
            BlockMode::Blocklist => "blocked sites",
        };
        parts.push(format!("{} {label}", web.domains.len()));
    }
    if rule.block_pip {
        parts.push("No PiP".into());
    }
    if let Some(yt) = &rule.youtube {
        let mut yt_flags = Vec::new();
        if yt.block_shorts {
            yt_flags.push("Shorts");
        }
        if yt.block_home_feed {
            yt_flags.push("Home");
        }
        if yt.block_search {
            yt_flags.push("Search");
        }
        if yt.block_embeds {
            yt_flags.push("Embeds");
        }
        if yt.block_live {
            yt_flags.push("Live");
        }
        if !yt_flags.is_empty() {
            parts.push(yt_flags.join(" + "));
        }
        if !yt.channel_ids.is_empty() {
            let label = match yt.mode {
                BlockMode::Allowlist => "allowed channels",
                BlockMode::Blocklist => "blocked channels",
            };
            parts.push(format!("{} {label}", yt.channel_ids.len()));
        }
    }
    if parts.is_empty() {
        "No targets configured".into()
    } else {
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LockType {
    Timer {
        remaining_monotonic_secs: u64,
    },
    UntilDate {
        lock_end_utc: DateTime<Utc>,
    },
    Schedule {
        #[serde(default)]
        windows: Vec<ScheduleWindow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lock_end_utc: Option<DateTime<Utc>>,
    },
    Allowance {
        daily_budget_secs: u64,
        #[serde(default)]
        used_today_secs: u64,
        #[serde(default)]
        last_reset_day: String,
    },
    Routine {
        work_secs: u64,
        break_secs: u64,
        remaining_cycles: u32,
        #[serde(default)]
        in_break: bool,
        phase_remaining_secs: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UnlockMethod {
    Unbreakable,
    RandomText {
        char_count: usize,
    },
    Passcode {
        salt_hex: String,
        hash_hex: String,
    },
    Cooldown {
        wait_secs: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockProfile {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub rule: BlockRule,
    pub lock_type: LockType,
    pub unlock_method: UnlockMethod,
}

impl BlockProfile {
    /// Returns `true` if this block is currently locked against weakening/deletion.
    pub fn is_locked_at(&self, now_utc: DateTime<Utc>) -> bool {
        if !self.enabled {
            return false;
        }
        match &self.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => *remaining_monotonic_secs > 0,
            LockType::UntilDate { lock_end_utc } => now_utc < *lock_end_utc,
            LockType::Schedule { lock_end_utc, .. } => {
                lock_end_utc.is_none_or(|end| now_utc < end)
            }
            LockType::Allowance { .. } => true,
            LockType::Routine {
                remaining_cycles,
                phase_remaining_secs,
                ..
            } => *remaining_cycles > 0 || *phase_remaining_secs > 0,
        }
    }

    /// Returns `true` if this block's rules should be actively enforced right now.
    pub fn is_actively_blocking(&self, now_utc: DateTime<Utc>) -> bool {
        if !self.enabled {
            return false;
        }
        match &self.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => *remaining_monotonic_secs > 0,
            LockType::UntilDate { lock_end_utc } => now_utc < *lock_end_utc,
            LockType::Schedule {
                windows,
                lock_end_utc,
            } => {
                lock_end_utc.is_none_or(|end| now_utc < end)
                    && (windows.is_empty() || windows.iter().any(|w| w.matches(now_utc)))
            }
            LockType::Allowance {
                daily_budget_secs,
                used_today_secs,
                ..
            } => *used_today_secs >= *daily_budget_secs,
            LockType::Routine {
                remaining_cycles,
                in_break,
                phase_remaining_secs,
                ..
            } => !*in_break && (*remaining_cycles > 0 || *phase_remaining_secs > 0),
        }
    }

    /// Returns remaining seconds relevant to the block's lock type for status display.
    pub fn display_remaining_secs(&self, now_utc: DateTime<Utc>) -> u64 {
        if !self.enabled {
            return 0;
        }
        match &self.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => *remaining_monotonic_secs,
            LockType::UntilDate { lock_end_utc } => {
                (*lock_end_utc - now_utc).num_seconds().max(0) as u64
            }
            LockType::Schedule { lock_end_utc, .. } => {
                lock_end_utc.map_or(0, |end| (end - now_utc).num_seconds().max(0) as u64)
            }
            LockType::Allowance {
                daily_budget_secs,
                used_today_secs,
                ..
            } => daily_budget_secs.saturating_sub(*used_today_secs),
            LockType::Routine {
                phase_remaining_secs,
                ..
            } => *phase_remaining_secs,
        }
    }

    /// Transitions a block into an unlocked/disabled state after passing its `UnlockMethod`.
    pub fn mark_unlocked(&mut self) {
        self.enabled = false;
        match &mut self.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => *remaining_monotonic_secs = 0,
            LockType::Routine {
                remaining_cycles,
                in_break,
                phase_remaining_secs,
                ..
            } => {
                *remaining_cycles = 0;
                *in_break = false;
                *phase_remaining_secs = 0;
            }
            LockType::UntilDate { .. }
            | LockType::Schedule { .. }
            | LockType::Allowance { .. } => {}
        }
    }
}

/// Union of all currently active `BlockProfile` rules (most restrictive wins).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EffectiveRule {
    pub locked: bool,
    #[serde(default)]
    pub restricts_browsers: bool,
    #[serde(default)]
    pub blocked_exes: Vec<String>,
    #[serde(default)]
    pub blocked_window_titles: Vec<String>,
    #[serde(default)]
    pub allowed_browsers: Vec<AllowedBrowser>,
    #[serde(default)]
    pub exempt_renderer_exes: Vec<ExemptRenderer>,
    #[serde(default)]
    pub youtube: Option<YoutubeRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websites: Option<WebsiteRule>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub block_pip: bool,
    #[serde(default)]
    pub remaining_monotonic_secs: u64,
    #[serde(default)]
    pub locked_until_utc: Option<DateTime<Utc>>,
}

impl EffectiveRule {
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn has_browser_or_youtube_block(&self) -> bool {
        self.locked
            && (self.youtube.is_some()
                || self.websites.is_some()
                || self.block_pip
                || !self.allowed_browsers.is_empty()
                || self.restricts_browsers)
    }

    /// Builds an `EffectiveRule` for a single `BlockRule` (used by `blocker-ctl dry-run`).
    pub fn from_single_rule(rule: &BlockRule, remaining_secs: u64) -> Self {
        let restricts_browsers =
            rule.mode == BlockMode::Allowlist || !rule.allowed_browsers.is_empty();
        Self {
            locked: true,
            restricts_browsers,
            blocked_exes: rule.blocked_exes.clone(),
            blocked_window_titles: rule.blocked_window_titles.clone(),
            allowed_browsers: rule.allowed_browsers.clone(),
            exempt_renderer_exes: rule.exempt_renderer_exes.clone(),
            youtube: rule.youtube.clone(),
            websites: rule.websites.clone(),
            block_pip: rule.block_pip,
            remaining_monotonic_secs: remaining_secs,
            locked_until_utc: None,
        }
    }

    /// Computes the union across all actively blocking `BlockProfile` instances.
    /// Most restrictive wins:
    /// - `blocked_exes`, `blocked_window_titles`, `exempt_renderer_exes`: union
    /// - `allowed_browsers`: intersection across browser-restricting blocks
    /// - `youtube`: OR of boolean flags; allowlists intersect minus any blocklist entries
    pub fn compute_union(
        blocks: &[BlockProfile],
        now_utc: DateTime<Utc>,
        fail_closed_tamper: bool,
    ) -> Self {
        let active: Vec<&BlockProfile> = blocks
            .iter()
            .filter(|b| b.is_actively_blocking(now_utc))
            .collect();

        if active.is_empty() && !fail_closed_tamper {
            return Self::default();
        }

        let mut blocked_exes = Vec::new();
        let mut seen_exes = HashSet::new();
        let mut blocked_window_titles = Vec::new();
        let mut seen_titles = HashSet::new();
        let mut exempt_renderer_exes = Vec::new();
        let mut seen_exempts = HashSet::new();

        for b in &active {
            for exe in &b.rule.blocked_exes {
                let norm = exe.trim().to_ascii_lowercase();
                if !norm.is_empty() && seen_exes.insert(norm) {
                    blocked_exes.push(exe.trim().to_string());
                }
            }
            for title in &b.rule.blocked_window_titles {
                let norm = title.trim().to_ascii_lowercase();
                if !norm.is_empty() && seen_titles.insert(norm) {
                    blocked_window_titles.push(title.trim().to_string());
                }
            }
            for ex in &b.rule.exempt_renderer_exes {
                let norm = ex.exe.trim().to_ascii_lowercase();
                if !norm.is_empty() && seen_exempts.insert(norm) {
                    exempt_renderer_exes.push(ex.clone());
                }
            }
        }

        if fail_closed_tamper {
            for exe in ["taskmgr.exe", "regedit.exe"] {
                if seen_exes.insert(exe.to_string()) {
                    blocked_exes.push(exe.to_string());
                }
            }
            for title in ["Registry Editor", "Date & time", "Installed apps"] {
                if seen_titles.insert(title.to_ascii_lowercase()) {
                    blocked_window_titles.push(title.to_string());
                }
            }
        }

        // Browser allowlist intersection across blocks that restrict browsers
        let browser_restricting: Vec<&BlockProfile> = active
            .iter()
            .copied()
            .filter(|b| b.rule.mode == BlockMode::Allowlist || !b.rule.allowed_browsers.is_empty())
            .collect();

        let restricts_browsers = fail_closed_tamper || !browser_restricting.is_empty();
        let allowed_browsers = if fail_closed_tamper || browser_restricting.is_empty() {
            Vec::new()
        } else {
            let mut intersected = browser_restricting[0].rule.allowed_browsers.clone();
            for other in &browser_restricting[1..] {
                intersected.retain_mut(|ab| {
                    if let Some(match_other) = other.rule.allowed_browsers.iter().find(|ob| {
                        ob.engine == ab.engine && ob.exe.eq_ignore_ascii_case(&ab.exe)
                    }) {
                        // Empty `allowed_user_data_dirs` means default profile dir only (strictest).
                        if ab.allowed_user_data_dirs.is_empty()
                            || match_other.allowed_user_data_dirs.is_empty()
                        {
                            ab.allowed_user_data_dirs.clear();
                        } else {
                            let other_dirs = lower_set(
                                match_other.allowed_user_data_dirs.iter().map(String::as_str),
                            );
                            ab.allowed_user_data_dirs
                                .retain(|d| other_dirs.contains(&d.trim().to_ascii_lowercase()));
                        }
                        true
                    } else {
                        false
                    }
                });
            }
            intersected
        };

        // YouTube union: OR flags, intersect allowlists, union blocklists
        let yt_rules: Vec<&YoutubeRule> = active
            .iter()
            .filter_map(|b| b.rule.youtube.as_ref())
            .collect();

        let youtube = if yt_rules.is_empty() {
            None
        } else {
            let block_home_feed = yt_rules.iter().any(|y| y.block_home_feed);
            let block_shorts = yt_rules.iter().any(|y| y.block_shorts);
            let block_search = yt_rules.iter().any(|y| y.block_search);
            let block_embeds = yt_rules.iter().any(|y| y.block_embeds);
            let block_live = yt_rules.iter().any(|y| y.block_live);

            let allow_rules: Vec<&&YoutubeRule> = yt_rules
                .iter()
                .filter(|y| y.mode == BlockMode::Allowlist)
                .collect();
            let block_rules: Vec<&&YoutubeRule> = yt_rules
                .iter()
                .filter(|y| y.mode == BlockMode::Blocklist)
                .collect();

            let mut blocked_ids = BTreeSet::new();
            let mut blocked_handles = BTreeSet::new();
            for br in block_rules {
                for id in &br.channel_ids {
                    blocked_ids.insert(id.trim().to_string());
                }
                for h in &br.handles {
                    blocked_handles.insert(h.trim().to_ascii_lowercase());
                }
            }

            if !allow_rules.is_empty() {
                let mut allowed_ids: BTreeSet<String> = allow_rules[0]
                    .channel_ids
                    .iter()
                    .map(|s| s.trim().to_string())
                    .collect();
                let mut allowed_handles: BTreeSet<String> = allow_rules[0]
                    .handles
                    .iter()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .collect();

                for ar in &allow_rules[1..] {
                    let next_ids: BTreeSet<String> =
                        ar.channel_ids.iter().map(|s| s.trim().to_string()).collect();
                    allowed_ids.retain(|id| next_ids.contains(id));

                    let next_handles: BTreeSet<String> = ar
                        .handles
                        .iter()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .collect();
                    allowed_handles.retain(|h| next_handles.contains(h));
                }

                allowed_ids.retain(|id| !blocked_ids.contains(id));
                allowed_handles.retain(|h| !blocked_handles.contains(h));

                Some(YoutubeRule {
                    mode: BlockMode::Allowlist,
                    channel_ids: allowed_ids.into_iter().collect(),
                    handles: allowed_handles.into_iter().collect(),
                    block_home_feed,
                    block_shorts,
                    block_search,
                    block_embeds,
                    block_live,
                })
            } else {
                Some(YoutubeRule {
                    mode: BlockMode::Blocklist,
                    channel_ids: blocked_ids.into_iter().collect(),
                    handles: blocked_handles.into_iter().collect(),
                    block_home_feed,
                    block_shorts,
                    block_search,
                    block_embeds,
                    block_live,
                })
            }
        };

        // Websites union: intersect allowlists minus blocklist domains, or union blocklists
        let web_rules: Vec<&WebsiteRule> = active
            .iter()
            .filter_map(|b| b.rule.websites.as_ref())
            .collect();

        let websites = if web_rules.is_empty() {
            None
        } else {
            let allow_rules: Vec<&&WebsiteRule> = web_rules
                .iter()
                .filter(|w| w.mode == BlockMode::Allowlist)
                .collect();
            let block_rules: Vec<&&WebsiteRule> = web_rules
                .iter()
                .filter(|w| w.mode == BlockMode::Blocklist)
                .collect();

            let mut blocked_domains = BTreeSet::new();
            for br in block_rules {
                for d in &br.domains {
                    let norm = normalize_domain(d).unwrap_or_else(|| d.trim().to_ascii_lowercase());
                    if !norm.is_empty() {
                        blocked_domains.insert(norm);
                    }
                }
            }

            if !allow_rules.is_empty() {
                let mut allowed_domains: BTreeSet<String> = allow_rules[0]
                    .domains
                    .iter()
                    .filter_map(|d| normalize_domain(d).or_else(|| {
                        let t = d.trim().to_ascii_lowercase();
                        (!t.is_empty()).then_some(t)
                    }))
                    .collect();

                for ar in &allow_rules[1..] {
                    let next_domains: BTreeSet<String> = ar
                        .domains
                        .iter()
                        .filter_map(|d| normalize_domain(d).or_else(|| {
                            let t = d.trim().to_ascii_lowercase();
                            (!t.is_empty()).then_some(t)
                        }))
                        .collect();
                    let mut intersected = BTreeSet::new();
                    for prev_d in &allowed_domains {
                        if next_domains.iter().any(|nd| host_matches_domain(prev_d, nd)) {
                            intersected.insert(prev_d.clone());
                        }
                    }
                    for next_d in &next_domains {
                        if allowed_domains.iter().any(|pd| host_matches_domain(next_d, pd)) {
                            intersected.insert(next_d.clone());
                        }
                    }
                    allowed_domains = intersected;
                }

                allowed_domains.retain(|d| !blocked_domains.iter().any(|bd| host_matches_domain(d, bd)));
                Some(WebsiteRule {
                    mode: BlockMode::Allowlist,
                    domains: allowed_domains.into_iter().collect(),
                })
            } else {
                Some(WebsiteRule {
                    mode: BlockMode::Blocklist,
                    domains: blocked_domains.into_iter().collect(),
                })
            }
        };

        let block_pip = active.iter().any(|b| b.rule.block_pip);

        let remaining_monotonic_secs = if fail_closed_tamper {
            365 * 24 * 3600
        } else {
            active
                .iter()
                .map(|b| b.display_remaining_secs(now_utc))
                .max()
                .unwrap_or(0)
        };

        let locked_until_utc = if fail_closed_tamper {
            Some(now_utc + chrono::Duration::days(365))
        } else {
            active
                .iter()
                .filter_map(|b| match &b.lock_type {
                    LockType::UntilDate { lock_end_utc } => Some(*lock_end_utc),
                    LockType::Schedule { lock_end_utc, .. } => *lock_end_utc,
                    LockType::Timer {
                        remaining_monotonic_secs,
                    } => chrono::TimeDelta::try_seconds(
                        (*remaining_monotonic_secs).min(315_360_000) as i64,
                    )
                    .and_then(|d| now_utc.checked_add_signed(d)),
                    _ => None,
                })
                .max()
        };

        Self {
            locked: true,
            restricts_browsers,
            blocked_exes,
            blocked_window_titles,
            allowed_browsers,
            exempt_renderer_exes,
            youtube,
            websites,
            block_pip,
            remaining_monotonic_secs,
            locked_until_utc,
        }
    }
}

/// Interval between biweekly bypass token grants (14 days in seconds).
pub const BYPASS_TOKEN_INTERVAL_SECS: i64 = 1_209_600;
/// Maximum number of bypass tokens that can be held (no hoarding).
pub const BYPASS_TOKEN_CAP: u8 = 1;

fn default_bypass_tokens() -> u8 {
    BYPASS_TOKEN_CAP
}

fn is_default_bypass_tokens(v: &u8) -> bool {
    *v == BYPASS_TOKEN_CAP
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedState {
    pub rules_version: u64,
    #[serde(default)]
    pub blocks: Vec<BlockProfile>,
    pub last_checkpoint_utc: DateTime<Utc>,
    pub last_checkpoint_monotonic_ms: u64,
    pub last_sntp_verified_utc: Option<DateTime<Utc>>,
    pub wall_clock_tampered: bool,
    #[serde(default)]
    pub fail_closed_tamper: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub active_cooldowns: BTreeMap<String, DateTime<Utc>>,
    #[serde(
        default = "default_bypass_tokens",
        skip_serializing_if = "is_default_bypass_tokens"
    )]
    pub bypass_tokens: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_bypass_token_mint_utc: Option<DateTime<Utc>>,
}

impl PersistedState {
    /// Mints a bypass token (capped at `BYPASS_TOKEN_CAP`) exclusively from an SNTP-verified
    /// UTC timestamp once at least 14 days (1,209,600 s) have elapsed since the last mint anchor.
    /// Returns `true` if a new token was granted.
    pub fn try_mint_bypass_token(&mut self, verified_sntp_utc: DateTime<Utc>) -> bool {
        let Some(prev) = self.last_bypass_token_mint_utc else {
            self.last_bypass_token_mint_utc = Some(verified_sntp_utc);
            return false;
        };
        let elapsed = (verified_sntp_utc - prev).num_seconds();
        if elapsed >= BYPASS_TOKEN_INTERVAL_SECS {
            self.last_bypass_token_mint_utc = Some(verified_sntp_utc);
            if self.bypass_tokens < BYPASS_TOKEN_CAP {
                self.bypass_tokens = BYPASS_TOKEN_CAP;
                return true;
            }
        }
        false
    }

    /// Seconds remaining until the next biweekly bypass token is eligible, if currently below cap.
    pub fn next_bypass_token_in_secs(&self, now_utc: DateTime<Utc>) -> Option<u64> {
        if self.bypass_tokens >= BYPASS_TOKEN_CAP {
            return None;
        }
        let prev = self.last_bypass_token_mint_utc?;
        let elapsed = (now_utc - prev).num_seconds().max(0);
        Some((BYPASS_TOKEN_INTERVAL_SECS - elapsed).max(0) as u64)
    }

    /// Consumes one bypass token, returning `false` if none are available.
    pub fn consume_bypass_token(&mut self) -> bool {
        if self.bypass_tokens == 0 {
            return false;
        }
        self.bypass_tokens -= 1;
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StateEnvelope {
    version: u32,
    state: PersistedState,
    hmac_hex: String,
}

// Legacy v1 schema structures for seamless state.json migration without panicking
#[derive(Debug, Clone, Serialize, Deserialize)]
struct LegacyYoutubeRule {
    mode: BlockMode,
    #[serde(default)]
    channel_ids: Vec<String>,
    #[serde(default)]
    handles: Vec<String>,
    #[serde(default)]
    block_home_feed: bool,
    #[serde(default)]
    block_shorts: bool,
    #[serde(default)]
    block_search: bool,
    #[serde(default)]
    block_embeds: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LegacyLockRule {
    id: String,
    mode: BlockMode,
    locked_until_utc: DateTime<Utc>,
    remaining_monotonic_secs: u64,
    #[serde(default)]
    blocked_exes: Vec<String>,
    #[serde(default)]
    blocked_window_titles: Vec<String>,
    #[serde(default)]
    allowed_browsers: Vec<AllowedBrowser>,
    #[serde(default)]
    exempt_renderer_exes: Vec<ExemptRenderer>,
    #[serde(default)]
    youtube: Option<LegacyYoutubeRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LegacyPersistedState {
    rules_version: u64,
    active_rule: Option<LegacyLockRule>,
    last_checkpoint_utc: DateTime<Utc>,
    last_checkpoint_monotonic_ms: u64,
    last_sntp_verified_utc: Option<DateTime<Utc>>,
    wall_clock_tampered: bool,
    #[serde(default)]
    fail_closed_tamper: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LegacyStateEnvelope {
    version: u32,
    state: LegacyPersistedState,
    hmac_hex: String,
}

#[derive(Debug, Error)]
pub enum TransitionError {
    #[error("cannot change block id while block is locked")]
    IdChanged,
    #[error("cannot change lock_type while block is locked")]
    LockTypeChanged,
    #[error("cannot weaken unlock_method while block is locked")]
    WeakenedUnlockMethod,
    #[error("cannot shorten locked_until_utc while lock is active")]
    ShortenedUtcExpiry,
    #[error("cannot decrease remaining_monotonic_secs while lock is active")]
    ShortenedMonotonicSecs,
    #[error("cannot relax schedule windows while schedule lock is active")]
    RelaxedScheduleWindows,
    #[error("cannot increase allowance daily_budget_secs or decrease used_today_secs while locked")]
    RelaxedAllowance,
    #[error("cannot relax routine work/cycle duration while routine lock is active")]
    RelaxedRoutine,
    #[error("cannot relax block mode from allowlist to blocklist while lock is active")]
    RelaxedBlockMode,
    #[error("cannot remove blocked executable '{0}' while lock is active")]
    RemovedBlockedExe(String),
    #[error("cannot remove blocked window title '{0}' while lock is active")]
    RemovedBlockedWindowTitle(String),
    #[error("cannot add allowed browser '{0}' while lock is active")]
    AddedAllowedBrowser(String),
    #[error("cannot expand allowed_user_data_dirs for '{0}' while lock is active")]
    ExpandedUserDataDirs(String),
    #[error("cannot add exempt_renderer_exes '{0}' while lock is active")]
    AddedExemptRenderer(String),
    #[error("cannot disable youtube enforcement while lock is active")]
    RemovedYoutubeRule,
    #[error("cannot relax youtube mode from allowlist to blocklist while lock is active")]
    RelaxedYoutubeMode,
    #[error("cannot disable youtube restriction '{0}' while lock is active")]
    RelaxedYoutubeFlag(&'static str),
    #[error("cannot add allowed youtube channel '{0}' in allowlist mode while lock is active")]
    AddedYoutubeAllowlistEntry(String),
    #[error("cannot remove blocked youtube channel '{0}' in blocklist mode while lock is active")]
    RemovedYoutubeBlocklistEntry(String),
    #[error("cannot disable website blocking while lock is active")]
    RemovedWebsiteRule,
    #[error("cannot relax website mode from allowlist to blocklist while lock is active")]
    RelaxedWebsiteMode,
    #[error("cannot add allowed website '{0}' in allowlist mode while lock is active")]
    AddedWebsiteAllowlistEntry(String),
    #[error("cannot remove blocked website '{0}' in blocklist mode while lock is active")]
    RemovedWebsiteBlocklistEntry(String),
    #[error("cannot disable picture-in-picture blocking while lock is active")]
    RelaxedBlockPip,
    #[error("cannot delete, pause, or disable an active lock")]
    AttemptedDeleteOrDisable,
}

fn lower_set<'a>(items: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    items.map(|s| s.trim().to_ascii_lowercase()).collect()
}

fn validate_unlock_method_transition(
    curr: &UnlockMethod,
    incoming: &UnlockMethod,
) -> Result<(), TransitionError> {
    if matches!(incoming, UnlockMethod::Unbreakable) {
        return Ok(());
    }
    match (curr, incoming) {
        (UnlockMethod::Unbreakable, _) => Err(TransitionError::WeakenedUnlockMethod),
        (
            UnlockMethod::RandomText { char_count: old_c },
            UnlockMethod::RandomText { char_count: new_c },
        ) => {
            if new_c < old_c {
                Err(TransitionError::WeakenedUnlockMethod)
            } else {
                Ok(())
            }
        }
        (
            UnlockMethod::Cooldown { wait_secs: old_w },
            UnlockMethod::Cooldown { wait_secs: new_w },
        ) => {
            if new_w < old_w {
                Err(TransitionError::WeakenedUnlockMethod)
            } else {
                Ok(())
            }
        }
        (
            UnlockMethod::Passcode {
                salt_hex: old_s,
                hash_hex: old_h,
            },
            UnlockMethod::Passcode {
                salt_hex: new_s,
                hash_hex: new_h,
            },
        ) => {
            if old_s == new_s && old_h == new_h {
                Ok(())
            } else {
                Err(TransitionError::WeakenedUnlockMethod)
            }
        }
        _ => Err(TransitionError::WeakenedUnlockMethod),
    }
}

fn validate_lock_type_transition(
    curr: &LockType,
    incoming: &LockType,
) -> Result<(), TransitionError> {
    match (curr, incoming) {
        (
            LockType::Timer {
                remaining_monotonic_secs: old_rem,
            },
            LockType::Timer {
                remaining_monotonic_secs: new_rem,
            },
        ) => {
            if *new_rem == 0 {
                return Err(TransitionError::AttemptedDeleteOrDisable);
            }
            if *new_rem < *old_rem {
                return Err(TransitionError::ShortenedMonotonicSecs);
            }
            Ok(())
        }
        (
            LockType::UntilDate {
                lock_end_utc: old_end,
            },
            LockType::UntilDate {
                lock_end_utc: new_end,
            },
        ) => {
            if *new_end < *old_end {
                return Err(TransitionError::ShortenedUtcExpiry);
            }
            Ok(())
        }
        (
            LockType::Schedule {
                windows: old_w,
                lock_end_utc: old_end,
            },
            LockType::Schedule {
                windows: new_w,
                lock_end_utc: new_end,
            },
        ) => {
            match (*old_end, *new_end) {
                (None, Some(_)) => return Err(TransitionError::ShortenedUtcExpiry),
                (Some(old_t), Some(new_t)) if new_t < old_t => {
                    return Err(TransitionError::ShortenedUtcExpiry);
                }
                _ => {}
            }
            let old_cov = schedule_coverage_bitset(old_w);
            let new_cov = schedule_coverage_bitset(new_w);
            if old_cov.iter().zip(new_cov.iter()).any(|(&o, &n)| o && !n) {
                return Err(TransitionError::RelaxedScheduleWindows);
            }
            Ok(())
        }
        (
            LockType::Allowance {
                daily_budget_secs: old_budget,
                used_today_secs: old_used,
                last_reset_day: old_reset_day,
            },
            LockType::Allowance {
                daily_budget_secs: new_budget,
                used_today_secs: new_used,
                last_reset_day: new_reset_day,
            },
        ) => {
            if *new_budget > *old_budget
                || *new_used < *old_used
                || new_reset_day != old_reset_day
            {
                return Err(TransitionError::RelaxedAllowance);
            }
            Ok(())
        }
        (
            LockType::Routine {
                work_secs: old_work,
                break_secs: old_break,
                remaining_cycles: old_cycles,
                in_break: old_in_break,
                phase_remaining_secs: old_phase,
            },
            LockType::Routine {
                work_secs: new_work,
                break_secs: new_break,
                remaining_cycles: new_cycles,
                in_break: new_in_break,
                phase_remaining_secs: new_phase,
            },
        ) => {
            if *new_work < *old_work
                || *new_break > *old_break
                || *new_cycles < *old_cycles
                || *new_in_break != *old_in_break
                || (!*old_in_break && *new_phase < *old_phase)
                || (*old_in_break && *new_phase > *old_phase)
            {
                return Err(TransitionError::RelaxedRoutine);
            }
            Ok(())
        }
        _ => Err(TransitionError::LockTypeChanged),
    }
}

pub fn validate_block_rule_transition(
    curr: &BlockRule,
    incoming: &BlockRule,
) -> Result<(), TransitionError> {
    if curr.mode == BlockMode::Allowlist && incoming.mode == BlockMode::Blocklist {
        return Err(TransitionError::RelaxedBlockMode);
    }

    let new_exes = lower_set(incoming.blocked_exes.iter().map(String::as_str));
    for old in &curr.blocked_exes {
        if !new_exes.contains(&old.trim().to_ascii_lowercase()) {
            return Err(TransitionError::RemovedBlockedExe(old.clone()));
        }
    }

    let new_titles = lower_set(incoming.blocked_window_titles.iter().map(String::as_str));
    for old in &curr.blocked_window_titles {
        if !new_titles.contains(&old.trim().to_ascii_lowercase()) {
            return Err(TransitionError::RemovedBlockedWindowTitle(old.clone()));
        }
    }

    if curr.mode == BlockMode::Blocklist
        && !curr.allowed_browsers.is_empty()
        && incoming.allowed_browsers.is_empty()
    {
        return Err(TransitionError::RelaxedBlockMode);
    }

    for new_b in &incoming.allowed_browsers {
        let old_b = curr
            .allowed_browsers
            .iter()
            .find(|b| b.exe.eq_ignore_ascii_case(&new_b.exe) && b.engine == new_b.engine);
        let Some(old_b) = old_b else {
            return Err(TransitionError::AddedAllowedBrowser(new_b.exe.clone()));
        };
        let old_dirs = lower_set(old_b.allowed_user_data_dirs.iter().map(String::as_str));
        for dir in &new_b.allowed_user_data_dirs {
            if !old_dirs.contains(&dir.trim().to_ascii_lowercase()) {
                return Err(TransitionError::ExpandedUserDataDirs(new_b.exe.clone()));
            }
        }
    }

    for new_e in &incoming.exempt_renderer_exes {
        let Some(old_e) = curr
            .exempt_renderer_exes
            .iter()
            .find(|e| e.exe.trim().eq_ignore_ascii_case(new_e.exe.trim()))
        else {
            return Err(TransitionError::AddedExemptRenderer(new_e.exe.clone()));
        };
        if old_e.original_filename.is_some()
            && new_e.original_filename.as_deref().map(|s| s.trim().to_ascii_lowercase())
                != old_e.original_filename.as_deref().map(|s| s.trim().to_ascii_lowercase())
        {
            return Err(TransitionError::AddedExemptRenderer(new_e.exe.clone()));
        }
        if old_e.path_contains.is_some()
            && new_e.path_contains.as_deref().map(|s| s.trim().to_ascii_lowercase())
                != old_e.path_contains.as_deref().map(|s| s.trim().to_ascii_lowercase())
        {
            return Err(TransitionError::AddedExemptRenderer(new_e.exe.clone()));
        }
    }

    match (&curr.youtube, &incoming.youtube) {
        (Some(_), None) => return Err(TransitionError::RemovedYoutubeRule),
        (Some(old_yt), Some(new_yt)) => {
            if old_yt.mode != new_yt.mode {
                return Err(TransitionError::RelaxedYoutubeMode);
            }
            if old_yt.block_home_feed && !new_yt.block_home_feed {
                return Err(TransitionError::RelaxedYoutubeFlag("block_home_feed"));
            }
            if old_yt.block_shorts && !new_yt.block_shorts {
                return Err(TransitionError::RelaxedYoutubeFlag("block_shorts"));
            }
            if old_yt.block_search && !new_yt.block_search {
                return Err(TransitionError::RelaxedYoutubeFlag("block_search"));
            }
            if old_yt.block_embeds && !new_yt.block_embeds {
                return Err(TransitionError::RelaxedYoutubeFlag("block_embeds"));
            }
            if old_yt.block_live && !new_yt.block_live {
                return Err(TransitionError::RelaxedYoutubeFlag("block_live"));
            }

            if old_yt.mode == BlockMode::Allowlist {
                let old_ids = lower_set(old_yt.channel_ids.iter().map(String::as_str));
                for id in &new_yt.channel_ids {
                    if !old_ids.contains(&id.trim().to_ascii_lowercase()) {
                        return Err(TransitionError::AddedYoutubeAllowlistEntry(id.clone()));
                    }
                }
                let old_handles = lower_set(old_yt.handles.iter().map(String::as_str));
                for h in &new_yt.handles {
                    if !old_handles.contains(&h.trim().to_ascii_lowercase()) {
                        return Err(TransitionError::AddedYoutubeAllowlistEntry(h.clone()));
                    }
                }
            } else {
                let new_ids = lower_set(new_yt.channel_ids.iter().map(String::as_str));
                for id in &old_yt.channel_ids {
                    if !new_ids.contains(&id.trim().to_ascii_lowercase()) {
                        return Err(TransitionError::RemovedYoutubeBlocklistEntry(id.clone()));
                    }
                }
                let new_handles = lower_set(new_yt.handles.iter().map(String::as_str));
                for h in &old_yt.handles {
                    if !new_handles.contains(&h.trim().to_ascii_lowercase()) {
                        return Err(TransitionError::RemovedYoutubeBlocklistEntry(h.clone()));
                    }
                }
            }
        }
        _ => {}
    }

    if curr.block_pip && !incoming.block_pip {
        return Err(TransitionError::RelaxedBlockPip);
    }

    match (&curr.websites, &incoming.websites) {
        (Some(_), None) => return Err(TransitionError::RemovedWebsiteRule),
        (Some(old_w), Some(new_w)) => {
            if old_w.mode != new_w.mode {
                return Err(TransitionError::RelaxedWebsiteMode);
            }
            if old_w.mode == BlockMode::Allowlist {
                let old_domains = lower_set(old_w.domains.iter().map(String::as_str));
                for d in &new_w.domains {
                    let norm = d.trim().to_ascii_lowercase();
                    if !old_domains.contains(&norm) {
                        return Err(TransitionError::AddedWebsiteAllowlistEntry(d.clone()));
                    }
                }
            } else {
                let new_domains = lower_set(new_w.domains.iter().map(String::as_str));
                for d in &old_w.domains {
                    let norm = d.trim().to_ascii_lowercase();
                    if !new_domains.contains(&norm) {
                        return Err(TransitionError::RemovedWebsiteBlocklistEntry(d.clone()));
                    }
                }
            }
        }
        _ => {}
    }

    Ok(())
}

/// Validates that `incoming` is permitted given `current` block state.
/// While a block is locked, it cannot be weakened, disabled, deleted, or have its `UnlockMethod`
/// made easier; only extending duration or adding stricter targets is allowed.
pub fn validate_rule_transition(
    current: Option<&BlockProfile>,
    incoming: &BlockProfile,
    now_utc: DateTime<Utc>,
) -> Result<(), TransitionError> {
    let Some(curr) = current else {
        return Ok(());
    };
    if !curr.is_locked_at(now_utc) {
        return Ok(());
    }
    if !incoming.enabled {
        return Err(TransitionError::AttemptedDeleteOrDisable);
    }
    if curr.id != incoming.id {
        return Err(TransitionError::IdChanged);
    }

    validate_unlock_method_transition(&curr.unlock_method, &incoming.unlock_method)?;
    validate_lock_type_transition(&curr.lock_type, &incoming.lock_type)?;
    validate_block_rule_transition(&curr.rule, &incoming.rule)?;
    Ok(())
}

#[derive(Debug)]
pub enum StateLoadOutcome {
    NotInitialized,
    Loaded(PersistedState),
    Tampered(String),
}

/// Persists `PersistedState` atomically with an HMAC-SHA256 keyed by a DPAPI-protected secret.
pub struct StateStore<P: DataProtector> {
    state_path: PathBuf,
    key_path: PathBuf,
    protector: P,
}

impl<P: DataProtector> StateStore<P> {
    pub fn new(state_path: impl Into<PathBuf>, key_path: impl Into<PathBuf>, protector: P) -> Self {
        Self {
            state_path: state_path.into(),
            key_path: key_path.into(),
            protector,
        }
    }

    fn load_or_create_key(&self) -> io::Result<Vec<u8>> {
        if self.key_path.exists() {
            let sealed = fs::read(&self.key_path)?;
            return self.protector.unprotect(&sealed);
        }
        if let Some(parent) = self.key_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut key = vec![0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut key);
        let sealed = self.protector.protect(&key)?;
        atomic_write_bytes(&self.key_path, &sealed)?;
        Ok(key)
    }

    pub fn load(&self) -> StateLoadOutcome {
        if !self.state_path.exists() {
            if self.key_path.exists() {
                return StateLoadOutcome::Tampered(
                    "DPAPI key file exists but state.json is missing".to_string(),
                );
            }
            return StateLoadOutcome::NotInitialized;
        }
        if !self.key_path.exists() {
            return StateLoadOutcome::Tampered(
                "state.json exists but DPAPI key file is missing".to_string(),
            );
        }
        let sealed_key = match fs::read(&self.key_path) {
            Ok(b) => b,
            Err(e) => return StateLoadOutcome::Tampered(format!("failed reading key file: {e}")),
        };
        let key = match self.protector.unprotect(&sealed_key) {
            Ok(k) => k,
            Err(e) => return StateLoadOutcome::Tampered(format!("DPAPI unprotect failed: {e}")),
        };
        let raw = match fs::read(&self.state_path) {
            Ok(b) => b,
            Err(e) => return StateLoadOutcome::Tampered(format!("failed reading state.json: {e}")),
        };

        #[derive(Deserialize)]
        struct VersionPeek {
            version: u32,
        }
        let peek: VersionPeek = match serde_json::from_slice(&raw) {
            Ok(p) => p,
            Err(e) => return StateLoadOutcome::Tampered(format!("corrupt state.json: {e}")),
        };

        if peek.version == 1 {
            let legacy: LegacyStateEnvelope = match serde_json::from_slice(&raw) {
                Ok(env) => env,
                Err(e) => return StateLoadOutcome::Tampered(format!("corrupt v1 state.json: {e}")),
            };
            let canonical = match serde_json::to_vec(&legacy.state) {
                Ok(b) => b,
                Err(e) => return StateLoadOutcome::Tampered(format!("serialize error: {e}")),
            };
            if !verify_state_hmac(&key, &canonical, &legacy.hmac_hex) {
                return StateLoadOutcome::Tampered(
                    "state.json HMAC verification failed (possible tampering)".to_string(),
                );
            }
            let blocks = legacy
                .state
                .active_rule
                .map(|r| {
                    vec![BlockProfile {
                        id: r.id.clone(),
                        name: r.id,
                        enabled: r.remaining_monotonic_secs > 0,
                        rule: BlockRule {
                            mode: r.mode,
                            blocked_exes: r.blocked_exes,
                            blocked_window_titles: r.blocked_window_titles,
                            allowed_browsers: r.allowed_browsers,
                            exempt_renderer_exes: r.exempt_renderer_exes,
                            youtube: r.youtube.map(|yt| YoutubeRule {
                                mode: yt.mode,
                                channel_ids: yt.channel_ids,
                                handles: yt.handles,
                                block_home_feed: yt.block_home_feed,
                                block_shorts: yt.block_shorts,
                                block_search: yt.block_search,
                                block_embeds: yt.block_embeds,
                                block_live: false,
                            }),
                            websites: None,
                            block_pip: false,
                        },
                        lock_type: LockType::Timer {
                            remaining_monotonic_secs: r.remaining_monotonic_secs,
                        },
                        unlock_method: UnlockMethod::Unbreakable,
                    }]
                })
                .unwrap_or_default();

            return StateLoadOutcome::Loaded(PersistedState {
                rules_version: legacy.state.rules_version,
                blocks,
                last_checkpoint_utc: legacy.state.last_checkpoint_utc,
                last_checkpoint_monotonic_ms: legacy.state.last_checkpoint_monotonic_ms,
                last_sntp_verified_utc: legacy.state.last_sntp_verified_utc,
                wall_clock_tampered: legacy.state.wall_clock_tampered,
                fail_closed_tamper: legacy.state.fail_closed_tamper,
                active_cooldowns: BTreeMap::new(),
                bypass_tokens: BYPASS_TOKEN_CAP,
                last_bypass_token_mint_utc: None,
            });
        }

        let envelope: StateEnvelope = match serde_json::from_slice(&raw) {
            Ok(env) => env,
            Err(e) => return StateLoadOutcome::Tampered(format!("corrupt state.json: {e}")),
        };
        let canonical_state = match serde_json::to_vec(&envelope.state) {
            Ok(b) => b,
            Err(e) => return StateLoadOutcome::Tampered(format!("serialize error: {e}")),
        };
        if !verify_state_hmac(&key, &canonical_state, &envelope.hmac_hex) {
            return StateLoadOutcome::Tampered(
                "state.json HMAC verification failed (possible tampering)".to_string(),
            );
        }
        StateLoadOutcome::Loaded(envelope.state)
    }

    pub fn save(&self, state: &PersistedState) -> io::Result<()> {
        if let Some(parent) = self.state_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let key = self.load_or_create_key()?;
        let canonical_state = serde_json::to_vec(state)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let hmac_hex = compute_state_hmac(&key, &canonical_state);
        let envelope = StateEnvelope {
            version: 2,
            state: state.clone(),
            hmac_hex,
        };
        let bytes = serde_json::to_vec_pretty(&envelope)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        atomic_write_bytes(&self.state_path, &bytes)
    }
}

fn atomic_write_bytes(target: &Path, data: &[u8]) -> io::Result<()> {
    let tmp_name = format!(
        "{}.tmp",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("state")
    );
    let tmp_path = target.with_file_name(tmp_name);
    {
        let mut f = fs::File::create(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp_path, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    struct MockProtector;
    impl DataProtector for MockProtector {
        fn protect(&self, plaintext: &[u8]) -> io::Result<Vec<u8>> {
            Ok(plaintext.iter().map(|b| b ^ 0xA5).collect())
        }
        fn unprotect(&self, ciphertext: &[u8]) -> io::Result<Vec<u8>> {
            Ok(ciphertext.iter().map(|b| b ^ 0xA5).collect())
        }
    }

    fn sample_block() -> BlockProfile {
        BlockProfile {
            id: "study-lock".into(),
            name: "Study Lock".into(),
            enabled: true,
            rule: BlockRule {
                mode: BlockMode::Allowlist,
                blocked_exes: vec!["valorant.exe".into(), "taskmgr.exe".into()],
                blocked_window_titles: vec!["Registry Editor".into()],
                allowed_browsers: vec![AllowedBrowser {
                    exe: "zen.exe".into(),
                    engine: BrowserEngine::Gecko,
                    allowed_user_data_dirs: vec![],
                }],
                exempt_renderer_exes: vec![ExemptRenderer {
                    exe: "obsidian.exe".into(),
                    original_filename: None,
                    path_contains: None,
                }],
                youtube: Some(YoutubeRule {
                    mode: BlockMode::Allowlist,
                    channel_ids: vec!["UCxxxxxxxxxxxxxxxxxxxxxx".into()],
                    handles: vec!["@examplechannel".into()],
                    block_home_feed: true,
                    block_shorts: true,
                    block_search: true,
                    block_embeds: true,
                    block_live: false,
                }),
                websites: None,
                block_pip: false,
            },
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 7200,
            },
            unlock_method: UnlockMethod::RandomText { char_count: 24 },
        }
    }

    #[test]
    fn lock_immutability_rejects_shorten_delete_and_relaxation() {
        let now = Utc::now();
        let base = sample_block();

        // Shortening duration fails
        let mut shortened = base.clone();
        shortened.lock_type = LockType::Timer {
            remaining_monotonic_secs: 3600,
        };
        assert!(matches!(
            validate_rule_transition(Some(&base), &shortened, now),
            Err(TransitionError::ShortenedMonotonicSecs)
        ));

        // Disabling fails
        let mut disabled = base.clone();
        disabled.enabled = false;
        assert!(matches!(
            validate_rule_transition(Some(&base), &disabled, now),
            Err(TransitionError::AttemptedDeleteOrDisable)
        ));

        // Weakening unlock method fails (shorter random text or switching to cooldown)
        let mut easier = base.clone();
        easier.unlock_method = UnlockMethod::RandomText { char_count: 8 };
        assert!(matches!(
            validate_rule_transition(Some(&base), &easier, now),
            Err(TransitionError::WeakenedUnlockMethod)
        ));
        let mut cooldown = base.clone();
        cooldown.unlock_method = UnlockMethod::Cooldown { wait_secs: 60 };
        assert!(matches!(
            validate_rule_transition(Some(&base), &cooldown, now),
            Err(TransitionError::WeakenedUnlockMethod)
        ));

        // Upgrading unlock method to Unbreakable succeeds
        let mut harder = base.clone();
        harder.unlock_method = UnlockMethod::Unbreakable;
        assert!(validate_rule_transition(Some(&base), &harder, now).is_ok());

        // Removing blocked exe fails
        let mut removed_exe = base.clone();
        removed_exe.rule.blocked_exes.pop();
        assert!(matches!(
            validate_rule_transition(Some(&base), &removed_exe, now),
            Err(TransitionError::RemovedBlockedExe(_))
        ));

        // Adding channel to allowlist fails
        let mut relaxed_yt = base.clone();
        relaxed_yt
            .rule
            .youtube
            .as_mut()
            .unwrap()
            .channel_ids
            .push("UCnewchannel".into());
        assert!(matches!(
            validate_rule_transition(Some(&base), &relaxed_yt, now),
            Err(TransitionError::AddedYoutubeAllowlistEntry(_))
        ));

        // Extending duration and adding blocked exe succeeds
        let mut extended = base.clone();
        extended.lock_type = LockType::Timer {
            remaining_monotonic_secs: 10_800,
        };
        extended.rule.blocked_exes.push("steam.exe".into());
        assert!(validate_rule_transition(Some(&base), &extended, now).is_ok());
    }

    #[test]
    fn multi_block_union_merges_unbreakable_shorts_and_allowlist_study_block() {
        let now = Utc::now();
        let shorts_block = BlockProfile {
            id: "no-shorts".into(),
            name: "No Shorts".into(),
            enabled: true,
            rule: BlockRule {
                mode: BlockMode::Blocklist,
                blocked_exes: vec!["tiktok.exe".into()],
                blocked_window_titles: vec![],
                allowed_browsers: vec![],
                exempt_renderer_exes: vec![],
                youtube: Some(YoutubeRule {
                    mode: BlockMode::Blocklist,
                    channel_ids: vec!["UCblocked1234567890".into()],
                    handles: vec![],
                    block_home_feed: false,
                    block_shorts: true,
                    block_search: false,
                    block_embeds: false,
                    block_live: true,
                }),
                websites: None,
                block_pip: false,
            },
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 3600,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };

        let mut study_block = sample_block();
        study_block.rule.youtube.as_mut().unwrap().block_shorts = false;
        study_block
            .rule
            .youtube
            .as_mut()
            .unwrap()
            .channel_ids
            .push("UCblocked1234567890".into());

        let eff = EffectiveRule::compute_union(&[shorts_block.clone(), study_block], now, false);
        assert!(eff.locked);
        assert!(eff.restricts_browsers);
        assert_eq!(eff.allowed_browsers.len(), 1);
        assert_eq!(eff.allowed_browsers[0].exe, "zen.exe");
        assert!(eff.blocked_exes.iter().any(|e| e == "tiktok.exe"));
        assert!(eff.blocked_exes.iter().any(|e| e == "valorant.exe"));

        let yt = eff.youtube.expect("effective youtube rule");
        assert_eq!(yt.mode, BlockMode::Allowlist);
        assert!(yt.block_shorts);
        assert!(yt.block_home_feed);
        assert!(yt.block_live);
        // Blocked channel subtracted from allowlist
        assert_eq!(yt.channel_ids, vec!["UCxxxxxxxxxxxxxxxxxxxxxx"]);

        // If study block is unlocked/disabled, Unbreakable shorts block stays active without killing zen.exe
        let eff_after = EffectiveRule::compute_union(&[shorts_block], now, false);
        assert!(eff_after.locked);
        assert!(!eff_after.restricts_browsers);
        assert!(eff_after.youtube.as_ref().unwrap().block_shorts);
        assert!(eff_after.youtube.as_ref().unwrap().block_live);
    }

    #[test]
    fn schedule_window_evaluates_weekday_and_overnight_windows() {
        let win = ScheduleWindow {
            days: vec![Weekday::Mon, Weekday::Wed],
            start_hhmm: "09:00".into(),
            end_hhmm: "17:00".into(),
            utc_offset_mins: 0,
        };
        // 2026-12-07 is a Monday
        let mon_10am = Utc.with_ymd_and_hms(2026, 12, 7, 10, 0, 0).unwrap();
        let mon_18pm = Utc.with_ymd_and_hms(2026, 12, 7, 18, 0, 0).unwrap();
        let tue_10am = Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap();
        assert!(win.matches(mon_10am));
        assert!(!win.matches(mon_18pm));
        assert!(!win.matches(tue_10am));

        // Local timezone offset (+05:30 = +330m): 03:30 UTC is 09:00 local
        let ist_win = ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "09:00".into(),
            end_hhmm: "17:00".into(),
            utc_offset_mins: 330,
        };
        let mon_0330_utc = Utc.with_ymd_and_hms(2026, 12, 7, 3, 30, 0).unwrap();
        let mon_0329_utc = Utc.with_ymd_and_hms(2026, 12, 7, 3, 29, 0).unwrap();
        assert!(ist_win.matches(mon_0330_utc));
        assert!(!ist_win.matches(mon_0329_utc));

        let overnight = ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "22:00".into(),
            end_hhmm: "06:00".into(),
            utc_offset_mins: 0,
        };
        let mon_23pm = Utc.with_ymd_and_hms(2026, 12, 7, 23, 0, 0).unwrap();
        let tue_05am = Utc.with_ymd_and_hms(2026, 12, 8, 5, 0, 0).unwrap();
        let tue_07am = Utc.with_ymd_and_hms(2026, 12, 8, 7, 0, 0).unwrap();
        assert!(overnight.matches(mon_23pm));
        assert!(overnight.matches(tue_05am));
        assert!(!overnight.matches(tue_07am));

        let block = BlockProfile {
            id: "work-sched".into(),
            name: "Work Schedule".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::Schedule {
                windows: vec![win],
                lock_end_utc: Some(Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap()),
            },
            unlock_method: UnlockMethod::Unbreakable,
        };
        assert!(block.is_locked_at(mon_18pm));
        assert!(block.is_actively_blocking(mon_10am));
        assert!(!block.is_actively_blocking(mon_18pm));
    }

    #[test]
    fn state_store_detects_tampering_and_migrates_v1_state() {
        let dir = std::env::temp_dir().join(format!("deadbolt_test_{}", rand::random::<u64>()));
        let store = StateStore::new(dir.join("state.json"), dir.join("state.key.dpapi"), MockProtector);
        let state = PersistedState {
            rules_version: 1,
            blocks: vec![sample_block()],
            last_checkpoint_utc: Utc::now(),
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: BYPASS_TOKEN_CAP,
            last_bypass_token_mint_utc: None,
        };
        store.save(&state).unwrap();
        assert!(matches!(store.load(), StateLoadOutcome::Loaded(_)));

        // Tamper with state.json
        let raw = fs::read_to_string(dir.join("state.json")).unwrap();
        let tampered = raw.replace("7200", "1");
        fs::write(dir.join("state.json"), tampered).unwrap();
        assert!(matches!(store.load(), StateLoadOutcome::Tampered(_)));

        // Verify v1 legacy envelope loads and migrates cleanly without panicking
        let key = MockProtector
            .unprotect(&fs::read(dir.join("state.key.dpapi")).unwrap())
            .unwrap();
        let v1_state = LegacyPersistedState {
            rules_version: 2,
            active_rule: Some(LegacyLockRule {
                id: "legacy-study".into(),
                mode: BlockMode::Allowlist,
                locked_until_utc: Utc::now() + Duration::hours(1),
                remaining_monotonic_secs: 3600,
                blocked_exes: vec!["steam.exe".into()],
                blocked_window_titles: vec![],
                allowed_browsers: vec![],
                exempt_renderer_exes: vec![],
                youtube: None,
            }),
            last_checkpoint_utc: Utc::now(),
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
        };
        let v1_bytes = serde_json::to_vec(&v1_state).unwrap();
        let v1_env = LegacyStateEnvelope {
            version: 1,
            state: v1_state,
            hmac_hex: compute_state_hmac(&key, &v1_bytes),
        };
        fs::write(
            dir.join("state.json"),
            serde_json::to_vec_pretty(&v1_env).unwrap(),
        )
        .unwrap();
        match store.load() {
            StateLoadOutcome::Loaded(migrated) => {
                assert_eq!(migrated.blocks.len(), 1);
                assert_eq!(migrated.blocks[0].id, "legacy-study");
                assert!(migrated.blocks[0].is_locked_at(Utc::now()));
            }
            other => panic!("expected migrated v1 state, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn website_rules_and_pip_immutability_and_union() {
        assert_eq!(
            normalize_domain("https://www.Reddit.com/r/rust?sort=top"),
            Some("reddit.com".to_string())
        );
        assert_eq!(normalize_domain("*.x.com:443"), Some("x.com".to_string()));
        assert_eq!(normalize_domain("not a domain"), None);
        assert!(host_matches_domain("old.reddit.com", "reddit.com"));
        assert!(host_matches_domain("reddit.com", "reddit.com"));
        assert!(!host_matches_domain("notreddit.com", "reddit.com"));

        let now = Utc::now();
        let mut base = sample_block();
        base.rule.block_pip = true;
        base.rule.websites = Some(WebsiteRule {
            mode: BlockMode::Blocklist,
            domains: vec!["reddit.com".into()],
        });

        let mut no_pip = base.clone();
        no_pip.rule.block_pip = false;
        assert!(matches!(
            validate_rule_transition(Some(&base), &no_pip, now),
            Err(TransitionError::RelaxedBlockPip)
        ));

        let mut removed_web = base.clone();
        removed_web.rule.websites = None;
        assert!(matches!(
            validate_rule_transition(Some(&base), &removed_web, now),
            Err(TransitionError::RemovedWebsiteRule)
        ));

        let mut removed_domain = base.clone();
        removed_domain.rule.websites.as_mut().unwrap().domains.clear();
        assert!(matches!(
            validate_rule_transition(Some(&base), &removed_domain, now),
            Err(TransitionError::RemovedWebsiteBlocklistEntry(_))
        ));

        let mut added_domain = base.clone();
        added_domain
            .rule
            .websites
            .as_mut()
            .unwrap()
            .domains
            .push("x.com".into());
        assert!(validate_rule_transition(Some(&base), &added_domain, now).is_ok());

        // Union across allowlist + blocklist websites and block_pip
        let mut allow_block = sample_block();
        allow_block.id = "allow-sites".into();
        allow_block.rule.block_pip = false;
        allow_block.rule.websites = Some(WebsiteRule {
            mode: BlockMode::Allowlist,
            domains: vec!["wikipedia.org".into(), "reddit.com".into()],
        });
        let eff = EffectiveRule::compute_union(&[base, allow_block], now, false);
        assert!(eff.block_pip);
        assert!(eff.has_browser_or_youtube_block());
        let web = eff.websites.expect("effective websites");
        assert_eq!(web.mode, BlockMode::Allowlist);
        assert_eq!(web.domains, vec!["wikipedia.org"]);
    }

    #[test]
    fn state_store_loads_pre_update_v2_json_without_tamper_false_positive() {
        let dir = std::env::temp_dir().join(format!("deadbolt_v2_compat_{}", rand::random::<u64>()));
        let store = StateStore::new(dir.join("state.json"), dir.join("state.key.dpapi"), MockProtector);
        let key = store.load_or_create_key().unwrap();

        // Canonical compact v2 PersistedState JSON serialized before `websites` / `block_pip` existed
        let legacy_v2_state_json = r#"{"rules_version":3,"blocks":[{"id":"study","name":"Study","enabled":true,"rule":{"mode":"blocklist","blocked_exes":["taskmgr.exe"],"blocked_window_titles":[],"allowed_browsers":[],"exempt_renderer_exes":[],"youtube":null},"lock_type":{"type":"timer","remaining_monotonic_secs":1800},"unlock_method":{"type":"unbreakable"}}],"last_checkpoint_utc":"2026-12-08T10:00:00Z","last_checkpoint_monotonic_ms":5000,"last_sntp_verified_utc":null,"wall_clock_tampered":false,"fail_closed_tamper":false}"#;
        let hmac_hex = compute_state_hmac(&key, legacy_v2_state_json.as_bytes());
        let env_json = format!(
            "{{\n  \"version\": 2,\n  \"state\": {legacy_v2_state_json},\n  \"hmac_hex\": \"{hmac_hex}\"\n}}"
        );
        fs::write(dir.join("state.json"), env_json).unwrap();

        match store.load() {
            StateLoadOutcome::Loaded(loaded) => {
                assert_eq!(loaded.rules_version, 3);
                assert_eq!(loaded.blocks.len(), 1);
                assert_eq!(loaded.blocks[0].id, "study");
                assert!(!loaded.blocks[0].rule.block_pip);
                assert!(loaded.blocks[0].rule.websites.is_none());
            }
            other => panic!("expected pre-update v2 state.json to load cleanly, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn until_date_locks_blocks_and_prevents_shortening() {
        let now = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        let mut block = sample_block();
        block.lock_type = LockType::UntilDate { lock_end_utc: end };

        assert!(block.is_locked_at(now));
        assert!(block.is_actively_blocking(now));
        assert_eq!(block.display_remaining_secs(now), 4 * 86_400);
        assert!(!block.is_locked_at(end));
        assert!(!block.is_actively_blocking(end));
        assert_eq!(block.display_remaining_secs(end + Duration::seconds(10)), 0);

        let eff = EffectiveRule::compute_union(&[block.clone()], now, false);
        assert!(eff.locked);
        assert_eq!(eff.locked_until_utc, Some(end));
        assert_eq!(eff.remaining_monotonic_secs, 4 * 86_400);

        // Shortening lock_end_utc is rejected
        let mut earlier = block.clone();
        earlier.lock_type = LockType::UntilDate {
            lock_end_utc: end - Duration::hours(1),
        };
        assert!(matches!(
            validate_rule_transition(Some(&block), &earlier, now),
            Err(TransitionError::ShortenedUtcExpiry)
        ));

        // Extending lock_end_utc is allowed
        let mut later = block.clone();
        later.lock_type = LockType::UntilDate {
            lock_end_utc: end + Duration::days(1),
        };
        assert!(validate_rule_transition(Some(&block), &later, now).is_ok());

        // Disabling while locked is rejected
        let mut disabled = block.clone();
        disabled.enabled = false;
        assert!(matches!(
            validate_rule_transition(Some(&block), &disabled, now),
            Err(TransitionError::AttemptedDeleteOrDisable)
        ));

        block.mark_unlocked();
        assert!(!block.enabled);
        assert!(!block.is_locked_at(now));
    }

    #[test]
    fn ongoing_schedule_and_legacy_schedule_deserialization() {
        let mon_10am = Utc.with_ymd_and_hms(2026, 12, 7, 10, 0, 0).unwrap();
        let mon_18pm = Utc.with_ymd_and_hms(2026, 12, 7, 18, 0, 0).unwrap();
        let far_future = Utc.with_ymd_and_hms(2036, 12, 7, 10, 0, 0).unwrap();

        let win = ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "09:00".into(),
            end_hhmm: "17:00".into(),
            utc_offset_mins: 0,
        };
        let mut ongoing = BlockProfile {
            id: "ongoing-sched".into(),
            name: "Ongoing Schedule".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::Schedule {
                windows: vec![win.clone()],
                lock_end_utc: None,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };

        assert!(ongoing.is_locked_at(mon_10am));
        assert!(ongoing.is_locked_at(mon_18pm));
        assert!(ongoing.is_locked_at(far_future));
        assert!(ongoing.is_actively_blocking(mon_10am));
        assert!(!ongoing.is_actively_blocking(mon_18pm));
        assert_eq!(ongoing.display_remaining_secs(mon_10am), 0);

        let eff = EffectiveRule::compute_union(&[ongoing.clone()], mon_10am, false);
        assert!(eff.locked);
        assert_eq!(eff.locked_until_utc, None);

        // Legacy schedule JSON with lock_end_utc deserializes into Some(...)
        let legacy_json = r#"{"type":"schedule","windows":[{"days":["Mon"],"start_hhmm":"09:00","end_hhmm":"17:00"}],"lock_end_utc":"2026-12-20T00:00:00Z"}"#;
        let parsed_legacy: LockType = serde_json::from_str(legacy_json).unwrap();
        let expected_end = Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap();
        assert_eq!(
            parsed_legacy,
            LockType::Schedule {
                windows: vec![win.clone()],
                lock_end_utc: Some(expected_end),
            }
        );

        // Ongoing schedule omits lock_end_utc on serialization and deserializes back to None
        let ongoing_json = serde_json::to_string(&ongoing.lock_type).unwrap();
        assert!(!ongoing_json.contains("lock_end_utc"));
        let parsed_ongoing: LockType = serde_json::from_str(&ongoing_json).unwrap();
        assert_eq!(parsed_ongoing, ongoing.lock_type);

        // None -> Some rejected when locked; Some -> None allowed
        let mut bounded = ongoing.clone();
        bounded.lock_type = LockType::Schedule {
            windows: vec![win],
            lock_end_utc: Some(expected_end),
        };
        assert!(matches!(
            validate_rule_transition(Some(&ongoing), &bounded, mon_10am),
            Err(TransitionError::ShortenedUtcExpiry)
        ));
        assert!(validate_rule_transition(Some(&bounded), &ongoing, mon_10am).is_ok());

        ongoing.mark_unlocked();
        assert!(!ongoing.is_locked_at(mon_10am));
    }

    #[test]
    fn schedule_24_00_and_semantic_coverage_immutability() {
        assert_eq!(parse_schedule_hhmm("00:00"), Some(0));
        assert_eq!(parse_schedule_hhmm("09:30"), Some(570));
        assert_eq!(parse_schedule_hhmm("23:59"), Some(1439));
        assert_eq!(parse_schedule_hhmm("24:00"), Some(1440));
        assert_eq!(parse_schedule_hhmm(" 24:00 "), Some(1440));
        assert_eq!(parse_schedule_hhmm("24:01"), None);
        assert_eq!(parse_schedule_hhmm("invalid"), None);

        let late = ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "22:00".into(),
            end_hhmm: "24:00".into(),
            utc_offset_mins: 0,
        };
        let mon_2159 = Utc.with_ymd_and_hms(2026, 12, 7, 21, 59, 0).unwrap();
        let mon_2330 = Utc.with_ymd_and_hms(2026, 12, 7, 23, 30, 0).unwrap();
        let mon_2359 = Utc.with_ymd_and_hms(2026, 12, 7, 23, 59, 59).unwrap();
        let tue_0005 = Utc.with_ymd_and_hms(2026, 12, 8, 0, 5, 0).unwrap();
        assert!(!late.matches(mon_2159));
        assert!(late.matches(mon_2330));
        assert!(late.matches(mon_2359));
        assert!(!late.matches(tue_0005));

        let now = Utc.with_ymd_and_hms(2026, 12, 7, 10, 0, 0).unwrap();
        let make_sched = |windows: Vec<ScheduleWindow>| BlockProfile {
            id: "sched".into(),
            name: "Sched".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::Schedule {
                windows,
                lock_end_utc: None,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };

        // Merging adjacent windows 09:00-12:00 + 12:00-15:00 into 09:00-15:00 passes
        let split = make_sched(vec![
            ScheduleWindow {
                days: vec![Weekday::Mon],
                start_hhmm: "09:00".into(),
                end_hhmm: "12:00".into(),
                utc_offset_mins: 0,
            },
            ScheduleWindow {
                days: vec![Weekday::Mon],
                start_hhmm: "12:00".into(),
                end_hhmm: "15:00".into(),
                utc_offset_mins: 0,
            },
        ]);
        let merged = make_sched(vec![ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "09:00".into(),
            end_hhmm: "15:00".into(),
            utc_offset_mins: 0,
        }]);
        assert!(validate_rule_transition(Some(&split), &merged, now).is_ok());

        // Expanding [Mon] to [Mon, Tue] passes
        let expanded = make_sched(vec![ScheduleWindow {
            days: vec![Weekday::Mon, Weekday::Tue],
            start_hhmm: "09:00".into(),
            end_hhmm: "15:00".into(),
            utc_offset_mins: 0,
        }]);
        assert!(validate_rule_transition(Some(&merged), &expanded, now).is_ok());

        // Shrinking 09:00-15:00 to 09:00-14:00 fails
        let shrunk = make_sched(vec![ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "09:00".into(),
            end_hhmm: "14:00".into(),
            utc_offset_mins: 0,
        }]);
        assert!(matches!(
            validate_rule_transition(Some(&merged), &shrunk, now),
            Err(TransitionError::RelaxedScheduleWindows)
        ));

        // Always-on (empty windows) cannot shrink to partial schedule, but can rewrite to full 7x24h
        let always_on = make_sched(vec![]);
        assert!(matches!(
            validate_rule_transition(Some(&always_on), &expanded, now),
            Err(TransitionError::RelaxedScheduleWindows)
        ));
        let explicit_full = make_sched(vec![ScheduleWindow {
            days: vec![],
            start_hhmm: "00:00".into(),
            end_hhmm: "24:00".into(),
            utc_offset_mins: 0,
        }]);
        assert!(validate_rule_transition(Some(&always_on), &explicit_full, now).is_ok());

        // Equivalent overnight split (Mon 22:00-06:00 == Mon 22:00-24:00 + Tue 00:00-06:00)
        let overnight = make_sched(vec![ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "22:00".into(),
            end_hhmm: "06:00".into(),
            utc_offset_mins: 0,
        }]);
        let overnight_split = make_sched(vec![
            ScheduleWindow {
                days: vec![Weekday::Mon],
                start_hhmm: "22:00".into(),
                end_hhmm: "24:00".into(),
                utc_offset_mins: 0,
            },
            ScheduleWindow {
                days: vec![Weekday::Tue],
                start_hhmm: "00:00".into(),
                end_hhmm: "06:00".into(),
                utc_offset_mins: 0,
            },
        ]);
        assert!(validate_rule_transition(Some(&overnight), &overnight_split, now).is_ok());
        assert!(validate_rule_transition(Some(&overnight_split), &overnight, now).is_ok());

        // Timezone-offset equivalence across Sun/Mon boundary (+05:30 Mon 01:00-02:00 == UTC Sun 19:30-20:30)
        let ist_early_mon = make_sched(vec![ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "01:00".into(),
            end_hhmm: "02:00".into(),
            utc_offset_mins: 330,
        }]);
        let utc_late_sun = make_sched(vec![ScheduleWindow {
            days: vec![Weekday::Sun],
            start_hhmm: "19:30".into(),
            end_hhmm: "20:30".into(),
            utc_offset_mins: 0,
        }]);
        assert!(validate_rule_transition(Some(&ist_early_mon), &utc_late_sun, now).is_ok());
        assert!(validate_rule_transition(Some(&utc_late_sun), &ist_early_mon, now).is_ok());

        // Verify bitset matches ScheduleWindow::matches across all 10,080 minutes of a week
        let complex_windows = vec![
            ScheduleWindow {
                days: vec![Weekday::Mon],
                start_hhmm: "01:00".into(),
                end_hhmm: "02:00".into(),
                utc_offset_mins: 330,
            },
            ScheduleWindow {
                days: vec![Weekday::Fri],
                start_hhmm: "22:00".into(),
                end_hhmm: "24:00".into(),
                utc_offset_mins: -300,
            },
        ];
        let cov = schedule_coverage_bitset(&complex_windows);
        let mon_0000_utc = Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap();
        for (m, &cov_m) in cov.iter().enumerate() {
            let ts = mon_0000_utc + Duration::minutes(m as i64);
            let matched = complex_windows.iter().any(|w| w.matches(ts));
            assert_eq!(cov_m, matched, "mismatch at week minute {m} ({ts})");
        }
    }

    #[test]
    fn persisted_state_active_cooldowns_hmac_roundtrip_is_deterministic() {
        let dir = std::env::temp_dir().join(format!("deadbolt_cooldown_hmac_{}", rand::random::<u64>()));
        let store = StateStore::new(dir.join("state.json"), dir.join("state.key.dpapi"), MockProtector);
        let t0 = Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap();
        let mut active_cooldowns = BTreeMap::new();
        active_cooldowns.insert("block-z".into(), t0 + Duration::minutes(5));
        active_cooldowns.insert("block-a".into(), t0 + Duration::minutes(10));
        active_cooldowns.insert("block-m".into(), t0 + Duration::minutes(15));

        let state = PersistedState {
            rules_version: 2,
            blocks: vec![sample_block()],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 1000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: active_cooldowns.clone(),
            bypass_tokens: BYPASS_TOKEN_CAP,
            last_bypass_token_mint_utc: None,
        };
        store.save(&state).unwrap();
        match store.load() {
            StateLoadOutcome::Loaded(loaded) => {
                assert_eq!(loaded.active_cooldowns, active_cooldowns);
            }
            other => panic!("expected Loaded, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bypass_token_sntp_minting_cap_and_backward_compat() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap();
        let mut state = PersistedState {
            rules_version: 1,
            blocks: vec![],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 0,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: BYPASS_TOKEN_CAP,
            last_bypass_token_mint_utc: None,
        };

        // First SNTP verification anchors the mint timer without exceeding cap
        assert!(!state.try_mint_bypass_token(t0));
        assert_eq!(state.bypass_tokens, 1);
        assert_eq!(state.last_bypass_token_mint_utc, Some(t0));

        // Spend the starting token
        assert!(state.consume_bypass_token());
        assert_eq!(state.bypass_tokens, 0);
        assert!(!state.consume_bypass_token());

        // 13 days later -> still not eligible
        assert!(!state.try_mint_bypass_token(t0 + Duration::days(13)));
        assert_eq!(state.bypass_tokens, 0);
        assert_eq!(
            state.next_bypass_token_in_secs(t0 + Duration::days(13)),
            Some(86_400)
        );

        // 14 days later via verified SNTP -> mints exactly 1 token
        assert!(state.try_mint_bypass_token(t0 + Duration::days(14)));
        assert_eq!(state.bypass_tokens, 1);
        assert_eq!(
            state.next_bypass_token_in_secs(t0 + Duration::days(14)),
            None
        );

        // 42 days later -> capped at 1 (no hoarding)
        assert!(!state.try_mint_bypass_token(t0 + Duration::days(42)));
        assert_eq!(state.bypass_tokens, 1);
    }
}
