use chrono::NaiveTime;
use eframe::egui;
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

/// Guards `UnlockMethod::RandomText` text entry against pasting (`Ctrl+V`, `Shift+Insert`,
/// `Event::Paste`) and any single-frame input length jump > 1 character.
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

    pub fn has_paste_attempt(events: &[egui::Event]) -> bool {
        events.iter().any(|ev| match ev {
            egui::Event::Paste(_) => true,
            egui::Event::Key {
                key: egui::Key::V,
                pressed: true,
                modifiers,
                ..
            } if modifiers.ctrl || modifiers.command || modifiers.mac_cmd => true,
            egui::Event::Key {
                key: egui::Key::Insert,
                pressed: true,
                modifiers,
                ..
            } if modifiers.shift => true,
            _ => false,
        })
    }

    /// Validates `candidate` against `self.typed` and input events.
    /// Blocks pastes (`Ctrl+V`, `Shift+Insert`, `Event::Paste`) and large multi-character jumps
    /// while allowing fast human typing (multiple `Event::Text` keystrokes in one frame).
    pub fn apply_edit(&mut self, events: &[egui::Event], candidate: &str) -> bool {
        if Self::has_paste_attempt(events) {
            self.paste_blocked = true;
            return false;
        }
        let prev_len = self.typed.chars().count();
        let next_len = candidate.chars().count();
        let text_events_chars: usize = events
            .iter()
            .filter_map(|ev| match ev {
                egui::Event::Text(s) => Some(s.chars().count()),
                _ => None,
            })
            .sum();
        let max_allowed_step = text_events_chars.max(1).min(4);
        if next_len > prev_len + max_allowed_step {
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

    pub fn can_remove_schedule_window(locked: bool) -> bool {
        !locked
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
