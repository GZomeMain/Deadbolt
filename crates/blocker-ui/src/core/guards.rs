use chrono::{DateTime, NaiveTime, Utc};
use shared::schema::{BlockMode, BlockRule, LockType, UnlockMethod};

/// Validates strict `HH:MM` 24-hour time strings for `ScheduleWindow`.
pub fn validate_hhmm(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() != 5 || trimmed.as_bytes()[2] != b':' {
        return false;
    }
    if !trimmed[..2].bytes().all(|b| b.is_ascii_digit())
        || !trimmed[3..].bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    NaiveTime::parse_from_str(trimmed, "%H:%M").is_ok()
}

/// Validates strict `HH:MM` 24-hour end times for `ScheduleWindow`, also allowing `"24:00"` (end of day).
pub fn validate_end_hhmm(raw: &str) -> bool {
    raw.trim() == "24:00" || validate_hhmm(raw)
}

/// Framework-agnostic input event fed to `RandomTextInputGuard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextGuardEvent {
    PasteAttempt,
}

/// Guards `UnlockMethod::RandomText` text entry against pasting (`Ctrl+V`, `Shift+Insert`,
/// `Paste` action) and any single-frame input length jump > 1 character (unless backed by keystrokes).
#[derive(Debug, Clone, Default)]
pub struct RandomTextInputGuard {
    pub expected: String,
    pub typed: String,
    pub paste_blocked: bool,
}

impl RandomTextInputGuard {
    pub fn new(expected: String) -> Self {
        Self {
            expected,
            typed: String::new(),
            paste_blocked: false,
        }
    }

    pub fn has_paste_attempt(events: &[TextGuardEvent]) -> bool {
        events
            .iter()
            .any(|ev| matches!(ev, TextGuardEvent::PasteAttempt))
    }

    /// Validates `candidate` against `self.typed` and input events.
    /// Blocks pastes (`Ctrl+V`, `Shift+Insert`, `Paste`) and multi-character length jumps (> 1 char).
    pub fn apply_edit(&mut self, events: &[TextGuardEvent], candidate: &str) -> bool {
        if Self::has_paste_attempt(events) {
            self.paste_blocked = true;
            return false;
        }
        let prev_len = self.typed.chars().count();
        let next_len = candidate.chars().count();
        if next_len > prev_len + 1 {
            self.paste_blocked = true;
            return false;
        }
        self.typed = candidate.to_string();
        self.paste_blocked = false;
        true
    }

    pub fn is_complete_match(&self) -> bool {
        !self.expected.is_empty() && self.typed == self.expected
    }
}

/// Pure UI immutability helpers matching `crates/shared` lock enforcement per `BlockProfile`.
pub struct UiImmutabilityGuards;

impl UiImmutabilityGuards {
    pub fn can_delete_block(locked: bool) -> bool {
        !locked
    }

    pub fn can_switch_lock_type(locked: bool, curr: &LockType, next: &LockType) -> bool {
        if !locked {
            return true;
        }
        std::mem::discriminant(curr) == std::mem::discriminant(next)
    }

    pub fn can_change_unlock_method(
        locked: bool,
        curr: &UnlockMethod,
        next: &UnlockMethod,
    ) -> bool {
        if !locked || matches!(next, UnlockMethod::Unbreakable) {
            return true;
        }
        match (curr, next) {
            (UnlockMethod::Unbreakable, _) => false,
            (
                UnlockMethod::RandomText { char_count: old_c },
                UnlockMethod::RandomText { char_count: new_c },
            ) => new_c >= old_c,
            (
                UnlockMethod::Cooldown { wait_secs: old_w },
                UnlockMethod::Cooldown { wait_secs: new_w },
            ) => new_w >= old_w,
            (
                UnlockMethod::Passcode {
                    salt_hex: os,
                    hash_hex: oh,
                },
                UnlockMethod::Passcode {
                    salt_hex: ns,
                    hash_hex: nh,
                },
            ) => os == ns && oh == nh,
            _ => false,
        }
    }

    pub fn can_set_until_date(
        locked: bool,
        curr_end: Option<DateTime<Utc>>,
        next_end: DateTime<Utc>,
    ) -> bool {
        !locked || curr_end.is_none_or(|curr| next_end >= curr)
    }

    pub fn can_set_schedule_end(
        locked: bool,
        curr_end: Option<DateTime<Utc>>,
        next_end: Option<DateTime<Utc>>,
    ) -> bool {
        if !locked {
            return true;
        }
        match (curr_end, next_end) {
            (None, Some(_)) => false,
            (Some(old_t), Some(new_t)) => new_t >= old_t,
            (_, None) => true,
        }
    }

    pub fn can_relax_allowance(locked: bool, curr_budget: u64, next_budget: u64) -> bool {
        !locked || next_budget <= curr_budget
    }

    pub fn can_remove_blocked_exe(locked: bool, active: Option<&BlockRule>, exe: &str) -> bool {
        if !locked {
            return true;
        }
        let Some(rule) = active else { return true };
        !rule
            .blocked_exes
            .iter()
            .any(|e| e.eq_ignore_ascii_case(exe))
    }

    pub fn can_remove_window_title(locked: bool, active: Option<&BlockRule>, title: &str) -> bool {
        if !locked {
            return true;
        }
        let Some(rule) = active else { return true };
        !rule
            .blocked_window_titles
            .iter()
            .any(|t| t.eq_ignore_ascii_case(title))
    }

    pub fn can_add_allowed_browser(locked: bool, active: Option<&BlockRule>, exe: &str) -> bool {
        if !locked {
            return true;
        }
        let Some(rule) = active else { return true };
        rule.allowed_browsers
            .iter()
            .any(|b| b.exe.eq_ignore_ascii_case(exe))
    }

    pub fn can_add_exempt_renderer(locked: bool, active: Option<&BlockRule>, exe: &str) -> bool {
        if !locked {
            return true;
        }
        let Some(rule) = active else { return true };
        rule.exempt_renderer_exes
            .iter()
            .any(|e| e.exe.eq_ignore_ascii_case(exe))
    }

    pub fn can_change_yt_mode(
        locked: bool,
        active: Option<&BlockRule>,
        target_mode: BlockMode,
    ) -> bool {
        if !locked {
            return true;
        }
        let Some(yt) = active.and_then(|r| r.youtube.as_ref()) else {
            return true;
        };
        !(yt.mode == BlockMode::Allowlist && target_mode == BlockMode::Blocklist)
    }

    pub fn can_add_yt_channel(locked: bool, active: Option<&BlockRule>) -> bool {
        if !locked {
            return true;
        }
        match active.and_then(|r| r.youtube.as_ref()) {
            Some(yt) => yt.mode == BlockMode::Blocklist,
            None => true,
        }
    }

    pub fn can_remove_yt_channel(
        locked: bool,
        active: Option<&BlockRule>,
        channel_id: &str,
    ) -> bool {
        if !locked {
            return true;
        }
        let Some(yt) = active.and_then(|r| r.youtube.as_ref()) else {
            return true;
        };
        if yt.mode == BlockMode::Allowlist {
            true
        } else {
            !yt.channel_ids.iter().any(|c| c == channel_id)
        }
    }

    pub fn can_remove_yt_handle(
        locked: bool,
        active: Option<&BlockRule>,
        handle: &str,
    ) -> bool {
        if !locked {
            return true;
        }
        let Some(yt) = active.and_then(|r| r.youtube.as_ref()) else {
            return true;
        };
        if yt.mode == BlockMode::Allowlist {
            true
        } else {
            !yt.handles.iter().any(|h| h.eq_ignore_ascii_case(handle))
        }
    }

    pub fn can_toggle_yt_flag(locked: bool, was_enabled: bool, next_val: bool) -> bool {
        if !locked {
            return true;
        }
        !(was_enabled && !next_val)
    }

    pub fn can_toggle_block_pip(locked: bool, was_enabled: bool, next_val: bool) -> bool {
        if !locked {
            return true;
        }
        !(was_enabled && !next_val)
    }

    pub fn can_disable_websites(locked: bool, active: Option<&BlockRule>) -> bool {
        !locked || active.and_then(|r| r.websites.as_ref()).is_none()
    }

    pub fn can_change_website_mode(
        locked: bool,
        active: Option<&BlockRule>,
        target_mode: BlockMode,
    ) -> bool {
        if !locked {
            return true;
        }
        let Some(web) = active.and_then(|r| r.websites.as_ref()) else {
            return true;
        };
        !(web.mode == BlockMode::Allowlist && target_mode == BlockMode::Blocklist)
    }

    pub fn can_add_website_domain(locked: bool, active: Option<&BlockRule>) -> bool {
        if !locked {
            return true;
        }
        match active.and_then(|r| r.websites.as_ref()) {
            Some(web) => web.mode == BlockMode::Blocklist,
            None => true,
        }
    }

    pub fn can_remove_website_domain(
        locked: bool,
        active: Option<&BlockRule>,
        domain: &str,
    ) -> bool {
        if !locked {
            return true;
        }
        let Some(web) = active.and_then(|r| r.websites.as_ref()) else {
            return true;
        };
        if web.mode == BlockMode::Allowlist {
            true
        } else {
            !web.domains
                .iter()
                .any(|d| d.trim().eq_ignore_ascii_case(domain.trim()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::schema::{AllowedBrowser, BrowserEngine, ExemptRenderer, WebsiteRule, YoutubeRule};

    fn active_sample() -> BlockRule {
        BlockRule {
            mode: BlockMode::Allowlist,
            blocked_exes: vec!["taskmgr.exe".into()],
            blocked_window_titles: vec!["Registry Editor".into()],
            allowed_browsers: vec![AllowedBrowser {
                exe: "zen.exe".into(),
                engine: BrowserEngine::Gecko,
                allowed_user_data_dirs: vec![],
            }],
            exempt_renderer_exes: vec![ExemptRenderer {
                exe: "Obsidian.exe".into(),
                original_filename: None,
                path_contains: None,
            }],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Allowlist,
                channel_ids: vec!["UC2C_jShtL725hvbm1arSV9w".into()],
                handles: vec![],
                block_home_feed: true,
                block_shorts: false,
                block_search: true,
                block_embeds: true,
                block_live: false,
            }),
            websites: Some(WebsiteRule {
                mode: BlockMode::Blocklist,
                domains: vec!["reddit.com".into()],
            }),
            block_pip: true,
        }
    }

    #[test]
    fn random_text_guard_blocks_paste_and_multi_char_jumps() {
        let mut guard = RandomTextInputGuard::new("Abc123".into());

        assert!(guard.apply_edit(&[], "A"));
        assert!(!guard.paste_blocked);
        assert_eq!(guard.typed, "A");

        assert!(!guard.apply_edit(&[], "Abc123"));
        assert!(guard.paste_blocked);
        assert_eq!(guard.typed, "A");

        assert!(!guard.apply_edit(&[TextGuardEvent::PasteAttempt], "Ab"));
        assert!(guard.paste_blocked);
        assert_eq!(guard.typed, "A");

        for step in ["Ab", "Abc", "Abc1", "Abc12", "Abc123"] {
            assert!(guard.apply_edit(&[], step));
        }
        assert!(guard.is_complete_match());
    }

    #[test]
    fn schedule_window_hhmm_validation_rejects_invalid_times() {
        assert!(validate_hhmm("00:00"));
        assert!(validate_hhmm("09:30"));
        assert!(validate_hhmm("23:59"));
        assert!(!validate_hhmm("9:30"));
        assert!(!validate_hhmm("24:00"));
        assert!(!validate_hhmm("12:60"));
        assert!(!validate_hhmm("ab:cd"));
    }

    #[test]
    fn validate_end_hhmm_accepts_24_00_and_rejects_24_01() {
        assert!(validate_end_hhmm("24:00"));
        assert!(validate_end_hhmm("23:59"));
        assert!(validate_end_hhmm("00:00"));
        assert!(!validate_end_hhmm("24:01"));
        assert!(!validate_end_hhmm("25:00"));
    }

    #[test]
    fn until_date_and_schedule_end_immutability_guards() {
        let t1 = chrono::Utc::now();
        let t2 = t1 + chrono::Duration::hours(4);
        let t0 = t1 - chrono::Duration::hours(1);

        assert!(UiImmutabilityGuards::can_set_until_date(false, Some(t1), t0));
        assert!(UiImmutabilityGuards::can_set_until_date(true, Some(t1), t1));
        assert!(UiImmutabilityGuards::can_set_until_date(true, Some(t1), t2));
        assert!(!UiImmutabilityGuards::can_set_until_date(true, Some(t1), t0));

        assert!(UiImmutabilityGuards::can_set_schedule_end(false, None, Some(t1)));
        assert!(!UiImmutabilityGuards::can_set_schedule_end(true, None, Some(t1)));
        assert!(UiImmutabilityGuards::can_set_schedule_end(true, Some(t1), None));
        assert!(UiImmutabilityGuards::can_set_schedule_end(true, Some(t1), Some(t2)));
        assert!(!UiImmutabilityGuards::can_set_schedule_end(true, Some(t1), Some(t0)));
    }

    #[test]
    fn ui_immutability_guards_prevent_relaxation_when_locked() {
        let rule = active_sample();

        assert!(!UiImmutabilityGuards::can_delete_block(true));
        assert!(UiImmutabilityGuards::can_delete_block(false));

        assert!(!UiImmutabilityGuards::can_change_unlock_method(
            true,
            &UnlockMethod::Unbreakable,
            &UnlockMethod::Cooldown { wait_secs: 60 }
        ));
        assert!(!UiImmutabilityGuards::can_change_unlock_method(
            true,
            &UnlockMethod::RandomText { char_count: 40 },
            &UnlockMethod::RandomText { char_count: 20 }
        ));
        assert!(UiImmutabilityGuards::can_change_unlock_method(
            true,
            &UnlockMethod::RandomText { char_count: 40 },
            &UnlockMethod::Unbreakable
        ));

        assert!(!UiImmutabilityGuards::can_remove_blocked_exe(
            true,
            Some(&rule),
            "taskmgr.exe"
        ));
        assert!(UiImmutabilityGuards::can_remove_blocked_exe(
            true,
            Some(&rule),
            "steam.exe"
        ));
        assert!(!UiImmutabilityGuards::can_remove_window_title(
            true,
            Some(&rule),
            "Registry Editor"
        ));
        assert!(!UiImmutabilityGuards::can_add_allowed_browser(
            true,
            Some(&rule),
            "chrome.exe"
        ));
        assert!(!UiImmutabilityGuards::can_add_exempt_renderer(
            true,
            Some(&rule),
            "notepad.exe"
        ));
        assert!(!UiImmutabilityGuards::can_change_yt_mode(
            true,
            Some(&rule),
            BlockMode::Blocklist
        ));
        assert!(!UiImmutabilityGuards::can_add_yt_channel(true, Some(&rule)));
        assert!(!UiImmutabilityGuards::can_toggle_yt_flag(true, true, false));
        assert!(UiImmutabilityGuards::can_toggle_yt_flag(true, false, true));

        assert!(!UiImmutabilityGuards::can_toggle_block_pip(true, true, false));
        assert!(UiImmutabilityGuards::can_toggle_block_pip(true, false, true));
        assert!(!UiImmutabilityGuards::can_disable_websites(true, Some(&rule)));
        assert!(!UiImmutabilityGuards::can_remove_website_domain(
            true,
            Some(&rule),
            "reddit.com"
        ));
        assert!(UiImmutabilityGuards::can_add_website_domain(
            true,
            Some(&rule)
        ));
    }
}
