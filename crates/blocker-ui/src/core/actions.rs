use std::time::Instant;

use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use shared::hmac_auth::{generate_nonce_hex, hash_passcode};
use shared::protocol::ServiceStatus;
use shared::schema::{
    normalize_domain, AllowedBrowser, BlockMode, BlockProfile, BlockRule, BrowserEngine,
    ExemptRenderer, LockType, UnlockMethod, WebsiteRule, YoutubeRule,
};

use super::date_input::{
    default_until_local_dmy_hm, format_utc_to_local_dmy_hm, parse_dmy_hm_to_utc,
};
use super::guards::{validate_end_hhmm, validate_hhmm, RandomTextInputGuard};
use super::shortcuts::InstalledBrowser;

pub const MIN_COOLDOWN_SECS: u64 = 5;
pub const MAX_COOLDOWN_SECS: u64 = 2_592_000;

/// Unit selector for multi-unit cooldown inputs (`5s` up to `30d`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownUnit {
    #[default]
    Secs,
    Mins,
    Hours,
    Days,
}

impl CooldownUnit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Secs => "s",
            Self::Mins => "m",
            Self::Hours => "h",
            Self::Days => "d",
        }
    }

    pub fn multiplier_secs(self) -> u64 {
        match self {
            Self::Secs => 1,
            Self::Mins => 60,
            Self::Hours => 3600,
            Self::Days => 86_400,
        }
    }
}

/// Converts `(val, unit)` to cooldown seconds clamped to `5..=2_592_000` (5s..=30d).
pub fn cooldown_to_secs(val: u64, unit: CooldownUnit) -> u64 {
    val.saturating_mul(unit.multiplier_secs())
        .clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS)
}

/// Returns `(display_value, unit)` for a cooldown wait in seconds, keeping `preferred_unit`
/// if evenly divisible, otherwise picking the largest exact unit.
pub fn cooldown_display_parts(secs: u64, preferred_unit: CooldownUnit) -> (u64, CooldownUnit) {
    let clamped = secs.clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS);
    let mult = preferred_unit.multiplier_secs();
    if clamped % mult == 0 {
        (clamped / mult, preferred_unit)
    } else {
        secs_to_cooldown_parts(clamped)
    }
}

/// Decomposes cooldown seconds into `(value, unit)` picking the largest exact unit.
pub fn secs_to_cooldown_parts(secs: u64) -> (u64, CooldownUnit) {
    let clamped = secs.clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS);
    if clamped % 86_400 == 0 {
        (clamped / 86_400, CooldownUnit::Days)
    } else if clamped % 3600 == 0 {
        (clamped / 3600, CooldownUnit::Hours)
    } else if clamped % 60 == 0 {
        (clamped / 60, CooldownUnit::Mins)
    } else {
        (clamped, CooldownUnit::Secs)
    }
}

/// Formats a duration in seconds as compact human-readable parts (e.g. `"2d 4h 15m"`, `"6h"`, `"30s"`).
pub fn format_duration_human(secs: u64) -> String {
    if secs == 0 {
        return "0s".into();
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if mins > 0 {
        parts.push(format!("{mins}m"));
    }
    if rem > 0 {
        parts.push(format!("{rem}s"));
    }
    parts.join(" ")
}

#[derive(Debug, Clone)]
pub enum UnlockModalState {
    Loading {
        block_name: String,
    },
    RandomText {
        block_id: String,
        block_name: String,
        guard: RandomTextInputGuard,
        error: Option<String>,
        submitting: bool,
    },
    Passcode {
        block_id: String,
        block_name: String,
        input: String,
        error: Option<String>,
        backoff_until: Option<Instant>,
        submitting: bool,
    },
    Cooldown {
        block_id: String,
        block_name: String,
        wait_secs: u64,
        remaining_secs: u64,
        last_poll: Instant,
        error: Option<String>,
        submitting: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavView {
    Home,
    Blocks,
    Activity,
    Browsers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorSubTab {
    Apps,
    Websites,
    YouTube,
    ScheduleAndTimer,
    Unlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticTone {
    Muted,
    Secondary,
    Sage,
    Ochre,
    Vermilion,
    Crimson,
}

#[derive(Debug, Clone)]
pub struct BlockEditorState {
    pub is_new: bool,
    pub profile: BlockProfile,
    pub live_baseline: Option<BlockProfile>,
    pub sub_tab: EditorSubTab,
    pub timer_hours: u64,
    pub timer_mins: u64,
    pub until_date_str: String,
    pub until_time_str: String,
    pub allowance_mins: u64,
    pub routine_work_mins: u64,
    pub routine_break_mins: u64,
    pub routine_cycles: u32,
    pub passcode_new: String,
    pub passcode_confirm: String,
    pub cooldown_val: u64,
    pub cooldown_unit: CooldownUnit,
}

impl BlockEditorState {
    pub fn from_profile(profile: BlockProfile, is_new: bool, now: DateTime<Utc>) -> Self {
        let (timer_hours, timer_mins) = match &profile.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => {
                let total_m = (*remaining_monotonic_secs / 60).max(1);
                (total_m / 60, total_m % 60)
            }
            _ => (1, 0),
        };

        let (until_date_str, until_time_str) = match &profile.lock_type {
            LockType::UntilDate { lock_end_utc }
            | LockType::Schedule {
                lock_end_utc: Some(lock_end_utc),
                ..
            } => format_utc_to_local_dmy_hm(*lock_end_utc),
            _ => default_until_local_dmy_hm(now),
        };

        let allowance_mins = match &profile.lock_type {
            LockType::Allowance {
                daily_budget_secs, ..
            } => (*daily_budget_secs / 60).max(1),
            _ => 30,
        };

        let (routine_work_mins, routine_break_mins, routine_cycles) = match &profile.lock_type {
            LockType::Routine {
                work_secs,
                break_secs,
                remaining_cycles,
                ..
            } => (
                (*work_secs / 60).max(1),
                *break_secs / 60,
                (*remaining_cycles).max(1),
            ),
            _ => (25, 5, 4),
        };

        let (cooldown_val, cooldown_unit) = match &profile.unlock_method {
            UnlockMethod::Cooldown { wait_secs } => secs_to_cooldown_parts(*wait_secs),
            _ => (5, CooldownUnit::Mins),
        };

        let live_baseline = (!is_new).then(|| profile.clone());

        Self {
            is_new,
            profile,
            live_baseline,
            sub_tab: EditorSubTab::Apps,
            timer_hours,
            timer_mins,
            until_date_str,
            until_time_str,
            allowance_mins,
            routine_work_mins,
            routine_break_mins,
            routine_cycles,
            passcode_new: String::new(),
            passcode_confirm: String::new(),
            cooldown_val,
            cooldown_unit,
        }
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.is_new
            || self
                .live_baseline
                .as_ref()
                .map(|b| b != &self.profile)
                .unwrap_or(false)
            || !self.passcode_new.is_empty()
            || !self.passcode_confirm.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct QuickLockConfig {
    pub name: String,
    pub mins: u64,
    pub until_utc: Option<DateTime<Utc>>,
    pub block_shorts: bool,
    pub block_home: bool,
    pub block_taskmgr: bool,
    pub block_pip: bool,
    pub blocked_sites_text: String,
    pub unlock_kind: usize,
    pub random_chars: usize,
    pub cooldown_secs: u64,
}

pub fn build_quick_lock_profile(cfg: &QuickLockConfig) -> BlockProfile {
    let unlock_method = match cfg.unlock_kind {
        0 => UnlockMethod::RandomText {
            char_count: cfg.random_chars,
        },
        1 => UnlockMethod::Cooldown {
            wait_secs: cfg.cooldown_secs,
        },
        _ => UnlockMethod::Unbreakable,
    };
    let mut exes = Vec::new();
    if cfg.block_taskmgr {
        exes.push("taskmgr.exe".into());
        exes.push("regedit.exe".into());
    }
    let mut quick_domains = Vec::new();
    for token in cfg
        .blocked_sites_text
        .split(|c: char| c == ',' || c.is_whitespace())
    {
        if let Some(norm) = normalize_domain(token) {
            if !quick_domains.contains(&norm) {
                quick_domains.push(norm);
            }
        }
    }
    let websites = (!quick_domains.is_empty()).then_some(WebsiteRule {
        mode: BlockMode::Blocklist,
        domains: quick_domains,
    });
    BlockProfile {
        id: "quick-lock".into(),
        name: if cfg.name.trim().is_empty() {
            "Quick Lock".into()
        } else {
            cfg.name.trim().to_string()
        },
        enabled: true,
        rule: BlockRule {
            mode: BlockMode::Blocklist,
            blocked_exes: exes,
            blocked_window_titles: vec![],
            allowed_browsers: vec![],
            exempt_renderer_exes: vec![],
            youtube: (cfg.block_shorts || cfg.block_home).then(|| YoutubeRule {
                mode: BlockMode::Blocklist,
                channel_ids: vec![],
                handles: vec![],
                block_home_feed: cfg.block_home,
                block_shorts: cfg.block_shorts,
                block_search: false,
                block_embeds: false,
                block_live: false,
            }),
            websites,
            block_pip: cfg.block_pip,
        },
        lock_type: match cfg.until_utc {
            Some(lock_end_utc) => LockType::UntilDate { lock_end_utc },
            None => LockType::Timer {
                remaining_monotonic_secs: cfg.mins.max(1) * 60,
            },
        },
        unlock_method,
    }
}

pub fn prepare_editor_profile_for_save(
    ed: &mut BlockEditorState,
    arm_lock: bool,
    now: DateTime<Utc>,
) -> Result<BlockProfile, String> {
    let id = ed.profile.id.trim().to_string();
    if id.is_empty() {
        return Err("Profile name cannot be empty.".into());
    }
    ed.profile.id = id.clone();
    if ed.profile.name.trim().is_empty() {
        ed.profile.name = id;
    }
    ed.profile.enabled = arm_lock;

    match &mut ed.profile.lock_type {
        LockType::Timer {
            remaining_monotonic_secs,
        } => {
            if arm_lock && *remaining_monotonic_secs == 0 {
                *remaining_monotonic_secs =
                    (ed.timer_hours * 3600 + ed.timer_mins * 60).max(60);
            }
        }
        LockType::UntilDate { lock_end_utc } => {
            let formatted = format_utc_to_local_dmy_hm(*lock_end_utc);
            if ed.until_date_str.trim() != formatted.0 || ed.until_time_str.trim() != formatted.1 {
                *lock_end_utc = parse_dmy_hm_to_utc(&ed.until_date_str, &ed.until_time_str)?;
            }
            if arm_lock && *lock_end_utc <= now {
                return Err("Target unlock date/time must be in the future.".into());
            }
        }
        LockType::Schedule { lock_end_utc, .. } => {
            if let Some(end) = lock_end_utc {
                let formatted = format_utc_to_local_dmy_hm(*end);
                if ed.until_date_str.trim() != formatted.0
                    || ed.until_time_str.trim() != formatted.1
                {
                    *end = parse_dmy_hm_to_utc(&ed.until_date_str, &ed.until_time_str)?;
                }
                if arm_lock && *end <= now {
                    return Err("Schedule end date/time must be in the future.".into());
                }
            }
        }
        LockType::Routine {
            work_secs,
            break_secs,
            remaining_cycles,
            phase_remaining_secs,
            in_break,
        } => {
            if arm_lock && *remaining_cycles == 0 {
                *work_secs = ed.routine_work_mins.max(1) * 60;
                *break_secs = ed.routine_break_mins * 60;
                *remaining_cycles = ed.routine_cycles.max(1);
                *in_break = false;
                *phase_remaining_secs = *work_secs;
            }
        }
        LockType::Allowance { .. } => {}
    }

    if let LockType::Schedule { windows, .. } = &ed.profile.lock_type {
        for w in windows {
            if !validate_hhmm(&w.start_hhmm) || !validate_end_hhmm(&w.end_hhmm) {
                return Err(format!(
                    "Invalid schedule window '{}-{}'; expected 24h HH:MM (up to 24:00 end).",
                    w.start_hhmm, w.end_hhmm
                ));
            }
        }
    }

    if let UnlockMethod::Cooldown { wait_secs } = &ed.profile.unlock_method {
        if !(MIN_COOLDOWN_SECS..=MAX_COOLDOWN_SECS).contains(wait_secs) {
            return Err("Cooldown wait must be between 5 seconds and 30 days.".into());
        }
    }

    if matches!(ed.profile.unlock_method, UnlockMethod::Passcode { .. }) {
        let need_hash = !ed.passcode_new.is_empty() || !ed.passcode_confirm.is_empty();
        let existing_empty = matches!(
            &ed.profile.unlock_method,
            UnlockMethod::Passcode { hash_hex, .. } if hash_hex.is_empty()
        );
        if need_hash || existing_empty {
            if ed.passcode_new.len() < 4 {
                return Err("Passcode must be at least 4 characters.".into());
            }
            if ed.passcode_new != ed.passcode_confirm {
                return Err("Passcode and confirmation do not match.".into());
            }
            let salt_hex = generate_nonce_hex();
            let Some(hash_hex) = hash_passcode(&salt_hex, &ed.passcode_new) else {
                return Err("Failed to hash passcode.".into());
            };
            ed.profile.unlock_method = UnlockMethod::Passcode { salt_hex, hash_hex };
        }
    }

    Ok(ed.profile.clone())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockTransitionAlert {
    pub title: String,
    pub body: String,
}

pub fn detect_lock_transitions(
    prev: &ServiceStatus,
    next: &ServiceStatus,
    now: DateTime<Utc>,
) -> Vec<LockTransitionAlert> {
    let mut alerts = Vec::new();
    for next_b in &next.blocks {
        if let Some(prev_b) = prev.blocks.iter().find(|b| b.id == next_b.id) {
            if prev_b.is_locked_at(now) && !next_b.is_locked_at(now) {
                alerts.push(LockTransitionAlert {
                    title: "Deadbolt Lock Completed".to_string(),
                    body: format!("'{}' lock finished.", next_b.name),
                });
            } else if let (
                LockType::Routine {
                    in_break: was_break,
                    ..
                },
                LockType::Routine {
                    in_break: now_break,
                    remaining_cycles,
                    ..
                },
            ) = (&prev_b.lock_type, &next_b.lock_type)
            {
                if next_b.is_locked_at(now) && was_break != now_break {
                    let (title, body) = if *now_break {
                        (
                            "Deadbolt — Break Started",
                            format!(
                                "'{}' entered break phase ({remaining_cycles} cycles left).",
                                next_b.name
                            ),
                        )
                    } else {
                        (
                            "Deadbolt — Work Phase",
                            format!(
                                "'{}' resumed focus work ({remaining_cycles} cycles left).",
                                next_b.name
                            ),
                        )
                    };
                    alerts.push(LockTransitionAlert {
                        title: title.to_string(),
                        body,
                    });
                }
            }
        }
    }
    alerts
}

pub fn sync_editor_selection(
    blocks: &[BlockProfile],
    selected_block_id: &mut Option<String>,
    editor: &mut Option<BlockEditorState>,
    now: DateTime<Utc>,
) {
    if let Some(ed) = editor.as_mut() {
        if ed.is_new {
            return;
        }
        if let Some(live) = blocks.iter().find(|b| b.id == ed.profile.id) {
            let prev_baseline = ed.live_baseline.replace(live.clone());
            ed.profile.enabled = live.enabled;

            if live.is_locked_at(now) {
                match (&mut ed.profile.lock_type, &live.lock_type) {
                    (
                        LockType::Timer {
                            remaining_monotonic_secs: ed_rem,
                        },
                        LockType::Timer {
                            remaining_monotonic_secs: live_rem,
                        },
                    ) => {
                        let base_rem = prev_baseline
                            .as_ref()
                            .and_then(|p| match p.lock_type {
                                LockType::Timer {
                                    remaining_monotonic_secs,
                                } => Some(remaining_monotonic_secs),
                                _ => None,
                            })
                            .unwrap_or(*ed_rem);
                        if *ed_rem == base_rem {
                            *ed_rem = *live_rem;
                            let total_m = (*live_rem / 60).max(1);
                            ed.timer_hours = total_m / 60;
                            ed.timer_mins = total_m % 60;
                        }
                    }
                    (
                        LockType::UntilDate {
                            lock_end_utc: ed_end,
                        },
                        LockType::UntilDate {
                            lock_end_utc: live_end,
                        },
                    ) => {
                        let base_end = prev_baseline
                            .as_ref()
                            .and_then(|p| match p.lock_type {
                                LockType::UntilDate { lock_end_utc } => Some(lock_end_utc),
                                _ => None,
                            })
                            .unwrap_or(*ed_end);
                        if *ed_end == base_end {
                            let old_fmt = format_utc_to_local_dmy_hm(base_end);
                            let untouched_inputs = ed.until_date_str.trim() == old_fmt.0
                                && ed.until_time_str.trim() == old_fmt.1;
                            *ed_end = *live_end;
                            if untouched_inputs {
                                let (d, t) = format_utc_to_local_dmy_hm(*live_end);
                                ed.until_date_str = d;
                                ed.until_time_str = t;
                            }
                        }
                    }
                    (
                        LockType::Schedule {
                            windows: ed_w,
                            lock_end_utc: ed_end,
                        },
                        LockType::Schedule {
                            windows: live_w,
                            lock_end_utc: live_end,
                        },
                    ) => {
                        let (base_w, base_end) = prev_baseline
                            .as_ref()
                            .and_then(|p| match &p.lock_type {
                                LockType::Schedule {
                                    windows,
                                    lock_end_utc,
                                } => Some((windows.as_slice(), *lock_end_utc)),
                                _ => None,
                            })
                            .unwrap_or((ed_w.as_slice(), *ed_end));
                        if ed_w.as_slice() == base_w {
                            *ed_w = live_w.clone();
                        }
                        if *ed_end == base_end {
                            let untouched_inputs = base_end.is_some_and(|be| {
                                let old_fmt = format_utc_to_local_dmy_hm(be);
                                ed.until_date_str.trim() == old_fmt.0
                                    && ed.until_time_str.trim() == old_fmt.1
                            });
                            *ed_end = *live_end;
                            if let Some(new_end) = live_end {
                                if untouched_inputs {
                                    let (d, t) = format_utc_to_local_dmy_hm(*new_end);
                                    ed.until_date_str = d;
                                    ed.until_time_str = t;
                                }
                            }
                        }
                    }
                    (
                        LockType::Allowance {
                            used_today_secs: ed_used,
                            last_reset_day: ed_day,
                            ..
                        },
                        LockType::Allowance {
                            used_today_secs: live_used,
                            last_reset_day: live_day,
                            ..
                        },
                    ) => {
                        *ed_used = *live_used;
                        *ed_day = live_day.clone();
                    }
                    (
                        LockType::Routine {
                            remaining_cycles: ed_cycles,
                            in_break: ed_brk,
                            phase_remaining_secs: ed_rem,
                            ..
                        },
                        LockType::Routine {
                            remaining_cycles: live_cycles,
                            in_break: live_brk,
                            phase_remaining_secs: live_rem,
                            ..
                        },
                    ) => {
                        *ed_cycles = *live_cycles;
                        *ed_brk = *live_brk;
                        *ed_rem = *live_rem;
                    }
                    _ => {}
                }
            }
            return;
        }
        *editor = None;
    }

    if let Some(sel_id) = selected_block_id.as_deref() {
        if let Some(b) = blocks.iter().find(|b| b.id == sel_id).cloned() {
            *editor = Some(BlockEditorState::from_profile(b, false, now));
            return;
        }
    }

    if let Some(first) = blocks.first().cloned() {
        *selected_block_id = Some(first.id.clone());
        *editor = Some(BlockEditorState::from_profile(first, false, now));
    } else {
        *selected_block_id = None;
    }
}

pub fn slugify_block_id(name: &str, existing_ids: &[String]) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug = "block".to_string();
    }
    if !existing_ids.iter().any(|id| id == &slug) {
        return slug;
    }
    for n in 2..=9999 {
        let candidate = format!("{slug}-{n}");
        if !existing_ids.iter().any(|id| id == &candidate) {
            return candidate;
        }
    }
    format!("{slug}-{}", Utc::now().timestamp() % 100_000)
}

pub fn default_yt_rule() -> YoutubeRule {
    YoutubeRule {
        mode: BlockMode::Allowlist,
        channel_ids: vec![],
        handles: vec![],
        block_home_feed: true,
        block_shorts: true,
        block_search: true,
        block_embeds: true,
        block_live: false,
    }
}

pub fn format_hms(secs: u64) -> String {
    let days = secs / 86_400;
    let h = (secs % 86_400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if days > 0 {
        format!("{days}d {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

pub fn lock_accent_tone(block: &BlockProfile, now: DateTime<Utc>) -> SemanticTone {
    if !block.enabled || !block.is_locked_at(now) {
        return SemanticTone::Muted;
    }
    if matches!(block.unlock_method, UnlockMethod::Unbreakable) {
        return SemanticTone::Crimson;
    }
    match &block.lock_type {
        LockType::Routine { in_break: true, .. } => SemanticTone::Sage,
        LockType::Allowance { .. } | LockType::Schedule { .. } => SemanticTone::Ochre,
        LockType::Timer { .. } | LockType::UntilDate { .. } | LockType::Routine { .. } => {
            SemanticTone::Vermilion
        }
    }
}

pub fn lock_type_badge_info(lt: &LockType, now: DateTime<Utc>) -> (String, SemanticTone) {
    match lt {
        LockType::Timer {
            remaining_monotonic_secs,
        } => (
            format!("TIMER {}", format_hms(*remaining_monotonic_secs)),
            SemanticTone::Vermilion,
        ),
        LockType::UntilDate { lock_end_utc } => {
            let local = lock_end_utc.with_timezone(&Local);
            (
                format!("UNTIL {}", local.format("%d %b %H:%M")),
                SemanticTone::Vermilion,
            )
        }
        LockType::Schedule {
            windows,
            lock_end_utc,
        } => match lock_end_utc {
            Some(end) => {
                let rem = (*end - now).num_seconds().max(0) as u64;
                (
                    format!("SCHEDULE ({}w) · {}", windows.len(), format_hms(rem)),
                    SemanticTone::Ochre,
                )
            }
            None => {
                let label = if windows.is_empty() {
                    "SCHEDULE (24/7) · ONGOING".to_string()
                } else {
                    format!("SCHEDULE ({}w) · ONGOING", windows.len())
                };
                (label, SemanticTone::Ochre)
            }
        },
        LockType::Allowance {
            daily_budget_secs,
            used_today_secs,
            ..
        } => (
            format!(
                "DAILY CAP {}m/{}m",
                used_today_secs / 60,
                (daily_budget_secs / 60).max(1)
            ),
            SemanticTone::Ochre,
        ),
        LockType::Routine {
            remaining_cycles,
            in_break,
            phase_remaining_secs,
            ..
        } => {
            let phase = if *in_break { "BREAK" } else { "WORK" };
            let tone = if *in_break {
                SemanticTone::Sage
            } else {
                SemanticTone::Vermilion
            };
            (
                format!(
                    "ROUTINE {phase} {} ({remaining_cycles}c)",
                    format_hms(*phase_remaining_secs)
                ),
                tone,
            )
        }
    }
}

pub fn unlock_method_badge_info(um: &UnlockMethod) -> (String, SemanticTone) {
    match um {
        UnlockMethod::Unbreakable => ("UNBREAKABLE".into(), SemanticTone::Crimson),
        UnlockMethod::RandomText { char_count } => {
            (format!("RANDOM {char_count}CH"), SemanticTone::Secondary)
        }
        UnlockMethod::Passcode { .. } => ("PASSCODE".into(), SemanticTone::Ochre),
        UnlockMethod::Cooldown { wait_secs } => (
            format!(
                "COOLDOWN {}",
                format_duration_human(*wait_secs).to_ascii_uppercase()
            ),
            SemanticTone::Ochre,
        ),
    }
}

pub fn default_duration_label(lt: &LockType) -> String {
    match lt {
        LockType::Timer {
            remaining_monotonic_secs,
        } => {
            let secs = if *remaining_monotonic_secs == 0 {
                1800
            } else {
                *remaining_monotonic_secs
            };
            if secs >= 86_400 && secs % 86_400 == 0 {
                format!("Saved ({}d)", secs / 86_400)
            } else if secs >= 3600 && secs % 3600 == 0 {
                format!("Saved ({}h)", secs / 3600)
            } else {
                format!("Saved ({}m)", (secs / 60).max(1))
            }
        }
        LockType::UntilDate { lock_end_utc } => {
            let local = lock_end_utc.with_timezone(&Local);
            format!("Until {}", local.format("%d %b %H:%M"))
        }
        LockType::Schedule { lock_end_utc, .. } => match lock_end_utc {
            Some(end) => format!("Until {}", end.with_timezone(&Local).format("%d %b")),
            None => "Ongoing Schedule".to_string(),
        },
        LockType::Routine {
            work_secs,
            phase_remaining_secs,
            ..
        } => {
            let secs = if *phase_remaining_secs > 0 {
                *phase_remaining_secs
            } else if *work_secs > 0 {
                *work_secs
            } else {
                1500
            };
            format!("Saved ({}m)", (secs / 60).max(1))
        }
        LockType::Allowance { .. } => "Daily Cap".to_string(),
    }
}

pub fn starter_template_no_shorts() -> BlockProfile {
    BlockProfile {
        id: "hard-no-shorts".into(),
        name: "Hard No-Shorts".into(),
        enabled: false,
        rule: BlockRule {
            mode: BlockMode::Blocklist,
            blocked_exes: vec![],
            blocked_window_titles: vec![],
            allowed_browsers: vec![],
            exempt_renderer_exes: vec![],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Blocklist,
                channel_ids: vec![],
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
            remaining_monotonic_secs: 4 * 3600,
        },
        unlock_method: UnlockMethod::Unbreakable,
    }
}

pub fn starter_template_study(browsers: &[InstalledBrowser]) -> BlockProfile {
    let allowed: Vec<AllowedBrowser> = browsers
        .iter()
        .take(1)
        .map(|b| AllowedBrowser {
            exe: b.exe.clone(),
            engine: b.engine,
            allowed_user_data_dirs: vec![],
        })
        .collect();
    BlockProfile {
        id: "deep-study-allowlist".into(),
        name: "Deep Study Allowlist".into(),
        enabled: false,
        rule: BlockRule {
            mode: BlockMode::Allowlist,
            blocked_exes: vec!["taskmgr.exe".into(), "regedit.exe".into()],
            blocked_window_titles: vec![
                "Registry Editor".into(),
                "Date & time".into(),
                "Installed apps".into(),
            ],
            allowed_browsers: allowed,
            exempt_renderer_exes: vec![
                ExemptRenderer {
                    exe: "Obsidian.exe".into(),
                    original_filename: None,
                    path_contains: None,
                },
                ExemptRenderer {
                    exe: "Code.exe".into(),
                    original_filename: None,
                    path_contains: None,
                },
            ],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Allowlist,
                channel_ids: vec![],
                handles: vec![],
                block_home_feed: true,
                block_shorts: true,
                block_search: true,
                block_embeds: true,
                block_live: true,
            }),
            websites: None,
            block_pip: false,
        },
        lock_type: LockType::Timer {
            remaining_monotonic_secs: 3600,
        },
        unlock_method: UnlockMethod::RandomText { char_count: 40 },
    }
}

pub fn starter_template_allowance() -> BlockProfile {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    BlockProfile {
        id: "daily-youtube-cap".into(),
        name: "Daily YouTube Cap".into(),
        enabled: false,
        rule: BlockRule {
            mode: BlockMode::Blocklist,
            blocked_exes: vec![],
            blocked_window_titles: vec![],
            allowed_browsers: vec![],
            exempt_renderer_exes: vec![],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Allowlist,
                channel_ids: vec![],
                handles: vec![],
                block_home_feed: true,
                block_shorts: true,
                block_search: true,
                block_embeds: true,
                block_live: true,
            }),
            websites: None,
            block_pip: false,
        },
        lock_type: LockType::Allowance {
            daily_budget_secs: 30 * 60,
            used_today_secs: 0,
            last_reset_day: today,
        },
        unlock_method: UnlockMethod::Cooldown { wait_secs: 300 },
    }
}

pub fn all_supported_browsers() -> Vec<InstalledBrowser> {
    vec![
        InstalledBrowser {
            display_name: "Zen Browser".into(),
            exe: "zen.exe".into(),
            engine: BrowserEngine::Gecko,
        },
        InstalledBrowser {
            display_name: "Chrome".into(),
            exe: "chrome.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Edge".into(),
            exe: "msedge.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Brave".into(),
            exe: "brave.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Vivaldi".into(),
            exe: "vivaldi.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Opera".into(),
            exe: "opera.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Firefox".into(),
            exe: "firefox.exe".into(),
            engine: BrowserEngine::Gecko,
        },
        InstalledBrowser {
            display_name: "LibreWolf".into(),
            exe: "librewolf.exe".into(),
            engine: BrowserEngine::Gecko,
        },
        InstalledBrowser {
            display_name: "Floorp".into(),
            exe: "floorp.exe".into(),
            engine: BrowserEngine::Gecko,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_default_duration_labels_cleanly() {
        assert_eq!(
            default_duration_label(&LockType::Timer {
                remaining_monotonic_secs: 0
            }),
            "Saved (30m)"
        );
        assert_eq!(
            default_duration_label(&LockType::Timer {
                remaining_monotonic_secs: 7200
            }),
            "Saved (2h)"
        );
        assert_eq!(
            default_duration_label(&LockType::Routine {
                work_secs: 1500,
                break_secs: 300,
                remaining_cycles: 4,
                in_break: false,
                phase_remaining_secs: 0,
            }),
            "Saved (25m)"
        );
    }

    #[test]
    fn slugify_generates_unique_kebab_ids() {
        assert_eq!(slugify_block_id("Deep Study!", &[]), "deep-study");
        assert_eq!(
            slugify_block_id("Deep Study!", &["deep-study".into()]),
            "deep-study-2"
        );
        assert_eq!(slugify_block_id("   ", &[]), "block");
    }

    #[test]
    fn sync_editor_selection_preserves_new_draft_across_status_polls() {
        let now = Utc::now();
        let existing = starter_template_no_shorts();
        let blocks = vec![existing.clone()];

        let mut selected_block_id = None;
        let mut editor = None;

        sync_editor_selection(&blocks, &mut selected_block_id, &mut editor, now);
        assert_eq!(selected_block_id.as_deref(), Some(existing.id.as_str()));
        assert_eq!(
            editor.as_ref().map(|e| e.profile.id.as_str()),
            Some(existing.id.as_str())
        );

        let mut draft = starter_template_allowance();
        draft.id = "custom-focus-block".into();
        selected_block_id = Some(draft.id.clone());
        editor = Some(BlockEditorState::from_profile(draft, true, now));

        for _ in 0..5 {
            sync_editor_selection(&blocks, &mut selected_block_id, &mut editor, now);
            assert_eq!(selected_block_id.as_deref(), Some("custom-focus-block"));
            assert!(editor.as_ref().is_some_and(|e| e.is_new));
            assert_eq!(
                editor.as_ref().map(|e| e.profile.id.as_str()),
                Some("custom-focus-block")
            );
        }

        editor = Some(BlockEditorState::from_profile(existing, false, now));
        sync_editor_selection(&[], &mut selected_block_id, &mut editor, now);
        assert!(editor.is_none());
        assert!(selected_block_id.is_none());
    }

    #[test]
    fn format_duration_human_formats_days_hours_mins() {
        assert_eq!(format_duration_human(0), "0s");
        assert_eq!(format_duration_human(30), "30s");
        assert_eq!(format_duration_human(300), "5m");
        assert_eq!(format_duration_human(5400), "1h 30m");
        assert_eq!(format_duration_human(2 * 86_400 + 4 * 3600 + 15 * 60), "2d 4h 15m");
    }

    #[test]
    fn cooldown_unit_conversion_and_bounds() {
        assert_eq!(cooldown_to_secs(0, CooldownUnit::Secs), 5);
        assert_eq!(cooldown_to_secs(30, CooldownUnit::Secs), 30);
        assert_eq!(cooldown_to_secs(15, CooldownUnit::Mins), 900);
        assert_eq!(cooldown_to_secs(6, CooldownUnit::Hours), 21_600);
        assert_eq!(cooldown_to_secs(3, CooldownUnit::Days), 259_200);
        assert_eq!(cooldown_to_secs(40, CooldownUnit::Days), 2_592_000);

        assert_eq!(secs_to_cooldown_parts(30), (30, CooldownUnit::Secs));
        assert_eq!(secs_to_cooldown_parts(120), (2, CooldownUnit::Mins));
        assert_eq!(secs_to_cooldown_parts(21_600), (6, CooldownUnit::Hours));
        assert_eq!(secs_to_cooldown_parts(259_200), (3, CooldownUnit::Days));
        assert_eq!(CooldownUnit::Secs.label(), "s");
        assert_eq!(CooldownUnit::Mins.label(), "m");
        assert_eq!(CooldownUnit::Hours.label(), "h");
        assert_eq!(CooldownUnit::Days.label(), "d");
        assert_eq!(secs_to_cooldown_parts(90), (90, CooldownUnit::Secs));
    }

    #[test]
    fn until_date_and_ongoing_schedule_editor_save_badges_and_sync() {
        let now = Utc::now();
        let future = now + chrono::Duration::days(3) + chrono::Duration::seconds(35);
        let mut profile = starter_template_no_shorts();
        profile.lock_type = LockType::UntilDate {
            lock_end_utc: future,
        };
        profile.unlock_method = UnlockMethod::Cooldown { wait_secs: 21_600 };

        let mut ed = BlockEditorState::from_profile(profile.clone(), false, now);
        assert_eq!(ed.cooldown_val, 6);
        assert_eq!(ed.cooldown_unit, CooldownUnit::Hours);

        // Untouched date/time inputs preserve sub-minute seconds on save
        let saved = prepare_editor_profile_for_save(&mut ed, true, now).unwrap();
        assert_eq!(
            saved.lock_type,
            LockType::UntilDate {
                lock_end_utc: future
            }
        );

        // Past date rejected when arming
        ed.until_date_str = "01/01/2020".into();
        ed.until_time_str = "09:00".into();
        assert!(prepare_editor_profile_for_save(&mut ed, true, now).is_err());

        // Ongoing schedule with 24:00 end window passes save without inventing end date
        let mut sched = starter_template_no_shorts();
        sched.lock_type = LockType::Schedule {
            windows: vec![shared::schema::ScheduleWindow {
                days: vec![chrono::Weekday::Mon],
                start_hhmm: "22:00".into(),
                end_hhmm: "24:00".into(),
                utc_offset_mins: 0,
            }],
            lock_end_utc: None,
        };
        let mut sched_ed = BlockEditorState::from_profile(sched.clone(), false, now);
        let saved_sched = prepare_editor_profile_for_save(&mut sched_ed, true, now).unwrap();
        assert!(matches!(
            saved_sched.lock_type,
            LockType::Schedule {
                lock_end_utc: None,
                ..
            }
        ));

        // Badges & formatting
        assert_eq!(
            format_hms(2 * 86_400 + 4 * 3600 + 15 * 60),
            "2d 04:15:00"
        );
        let (um_lbl, _) = unlock_method_badge_info(&profile.unlock_method);
        assert_eq!(um_lbl, "COOLDOWN 6H");
        let (lt_lbl, lt_tone) = lock_type_badge_info(&profile.lock_type, now);
        assert!(lt_lbl.starts_with("UNTIL "));
        assert_eq!(lt_tone, SemanticTone::Vermilion);
        let (sched_lbl, _) = lock_type_badge_info(&sched.lock_type, now);
        assert_eq!(sched_lbl, "SCHEDULE (1w) · ONGOING");
        assert_eq!(default_duration_label(&sched.lock_type), "Ongoing Schedule");

        // sync_editor_selection updates UntilDate when extended externally while untouched
        let mut live = profile.clone();
        live.enabled = true;
        let extended = future + chrono::Duration::hours(5);
        live.lock_type = LockType::UntilDate {
            lock_end_utc: extended,
        };
        let mut sel = Some(profile.id.clone());
        let mut ed_opt = Some(BlockEditorState::from_profile(profile, false, now));
        sync_editor_selection(&[live], &mut sel, &mut ed_opt, now);
        assert_eq!(
            ed_opt.as_ref().map(|e| &e.profile.lock_type),
            Some(&LockType::UntilDate {
                lock_end_utc: extended
            })
        );
    }

    #[test]
    fn quick_lock_profile_supports_until_date_and_multiday_cooldown() {
        let target = Utc::now() + chrono::Duration::days(5);
        let profile = build_quick_lock_profile(&QuickLockConfig {
            name: "Exam Week".into(),
            mins: 30,
            until_utc: Some(target),
            block_shorts: true,
            block_home: true,
            block_taskmgr: true,
            block_pip: false,
            blocked_sites_text: "reddit.com, x.com".into(),
            unlock_kind: 1,
            random_chars: 32,
            cooldown_secs: 604_800,
        });
        assert_eq!(
            profile.lock_type,
            LockType::UntilDate {
                lock_end_utc: target
            }
        );
        assert_eq!(
            profile.unlock_method,
            UnlockMethod::Cooldown { wait_secs: 604_800 }
        );
        assert_eq!(
            cooldown_display_parts(3600, CooldownUnit::Mins),
            (60, CooldownUnit::Mins)
        );
        assert_eq!(
            cooldown_display_parts(3600, CooldownUnit::Days),
            (1, CooldownUnit::Hours)
        );
    }
}
