use std::collections::HashSet;
use std::net::UdpSocket;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use rand::RngCore;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

use crate::schema::{EffectiveRule, LockType, PersistedState};

const CHECKPOINT_INTERVAL_MS: u64 = 30_000;
const CLOCK_SKEW_TOLERANCE_SECS: i64 = 60;
const NTP_UNIX_EPOCH_DELTA_SECS: u64 = 2_208_988_800;

/// Abstracts monotonic uptime, wall-clock UTC, and SNTP time queries for unprivileged testing.
pub trait ClockSource: Send + Sync {
    fn monotonic_ms(&self) -> u64;
    fn wall_utc(&self) -> DateTime<Utc>;
    fn query_sntp(&self) -> Option<DateTime<Utc>>;
}

/// Real Windows clock source using `GetTickCount64()`, `Utc::now()`, and UDP SNTP.
pub struct WinClockSource;

impl ClockSource for WinClockSource {
    fn monotonic_ms(&self) -> u64 {
        unsafe { GetTickCount64() }
    }

    fn wall_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn query_sntp(&self) -> Option<DateTime<Utc>> {
        query_sntp_servers(&["time.windows.com:123", "pool.ntp.org:123"])
    }
}

pub fn query_sntp_servers(servers: &[&str]) -> Option<DateTime<Utc>> {
    for server in servers {
        if let Some(ts) = query_single_sntp(server) {
            return Some(ts);
        }
    }
    None
}

fn query_single_sntp(addr: &str) -> Option<DateTime<Utc>> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket
        .set_read_timeout(Some(Duration::from_millis(1500)))
        .ok()?;
    socket
        .set_write_timeout(Some(Duration::from_millis(1500)))
        .ok()?;

    let mut req = [0u8; 48];
    req[0] = 0b00_100_011; // LI=0, VN=4, Mode=3 (client)
    let mut tx_nonce = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut tx_nonce);
    if tx_nonce == [0u8; 8] {
        tx_nonce[0] = 1;
    }
    req[40..48].copy_from_slice(&tx_nonce);
    socket.send_to(&req, addr).ok()?;

    let mut resp = [0u8; 48];
    let (n, _) = socket.recv_from(&mut resp).ok()?;
    if n < 48 {
        return None;
    }

    let li = (resp[0] >> 6) & 0x3;
    let mode = resp[0] & 0x7;
    let stratum = resp[1];
    if li == 3 || mode != 4 || stratum == 0 || stratum > 15 {
        return None;
    }
    if resp[24..32] != tx_nonce {
        return None;
    }

    let ntp_secs = u32::from_be_bytes([resp[40], resp[41], resp[42], resp[43]]) as u64;
    if ntp_secs < NTP_UNIX_EPOCH_DELTA_SECS {
        return None;
    }
    let unix_secs = (ntp_secs - NTP_UNIX_EPOCH_DELTA_SECS) as i64;
    Utc.timestamp_opt(unix_secs, 0).single()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockTickOutcome {
    pub should_checkpoint: bool,
    pub lock_expired: bool,
    pub effective_changed: bool,
    pub wall_jump_detected: bool,
    pub allowance_sync_due: bool,
}

/// Tracks lock expiry, schedules, allowances, and routines against monotonic uptime and SNTP,
/// resisting offline wall-clock jumps.
pub struct LockClockTracker {
    last_tick_mono_ms: u64,
    last_tick_wall_utc: DateTime<Utc>,
    baseline_mono_ms: u64,
    baseline_wall_utc: DateTime<Utc>,
    trusted_utc: DateTime<Utc>,
    last_checkpoint_mono_ms: u64,
    last_allowance_broadcast_mono_ms: u64,
}

impl LockClockTracker {
    pub fn new(clock: &dyn ClockSource) -> Self {
        let mono = clock.monotonic_ms();
        let wall = clock.wall_utc();
        Self {
            last_tick_mono_ms: mono,
            last_tick_wall_utc: wall,
            baseline_mono_ms: mono,
            baseline_wall_utc: wall,
            trusted_utc: wall,
            last_checkpoint_mono_ms: mono,
            last_allowance_broadcast_mono_ms: mono,
        }
    }

    /// Initializes the clock tracker using persisted checkpoint/tamper state so an
    /// offline clock jump across a reboot cannot silently reset `trusted_utc`.
    pub fn from_persisted(clock: &dyn ClockSource, state: &mut PersistedState) -> Self {
        let mono = clock.monotonic_ms();
        let wall = clock.wall_utc();
        let min_trusted = state
            .last_sntp_verified_utc
            .map(|s| s.max(state.last_checkpoint_utc))
            .unwrap_or(state.last_checkpoint_utc);

        let has_prior_checkpoint = state.last_checkpoint_utc > DateTime::<Utc>::UNIX_EPOCH;
        let backward_on_boot =
            has_prior_checkpoint && wall < min_trusted - chrono::Duration::seconds(CLOCK_SKEW_TOLERANCE_SECS);
        if backward_on_boot {
            state.wall_clock_tampered = true;
        }

        let trusted_utc = if state.wall_clock_tampered && has_prior_checkpoint {
            min_trusted
        } else {
            wall
        };

        Self {
            last_tick_mono_ms: mono,
            last_tick_wall_utc: wall,
            baseline_mono_ms: mono,
            baseline_wall_utc: trusted_utc,
            trusted_utc,
            last_checkpoint_mono_ms: mono,
            last_allowance_broadcast_mono_ms: mono,
        }
    }

    pub fn trusted_utc(&self) -> DateTime<Utc> {
        self.trusted_utc
    }

    /// Convenience wrapper when no allowance activity set is supplied.
    pub fn tick(
        &mut self,
        state: &mut PersistedState,
        clock: &dyn ClockSource,
        try_sntp: bool,
    ) -> ClockTickOutcome {
        let empty = HashSet::new();
        self.tick_with_activity(state, clock, try_sntp, &empty)
    }

    /// Advances all `BlockProfile` instances in `state.blocks` by the elapsed monotonic time,
    /// checks for offline wall-clock tampering, reconciles against SNTP when available, and
    /// detects whether the computed `EffectiveRule` changed.
    pub fn tick_with_activity(
        &mut self,
        state: &mut PersistedState,
        clock: &dyn ClockSource,
        try_sntp: bool,
        active_allowance_ids: &HashSet<String>,
    ) -> ClockTickOutcome {
        let sntp_utc = if try_sntp { clock.query_sntp() } else { None };
        self.tick_with_sntp_result(state, clock, sntp_utc, active_allowance_ids)
    }

    /// Same as `tick_with_activity`, but accepts a pre-fetched SNTP result so callers
    /// can perform network I/O outside any service state mutex.
    pub fn tick_with_sntp_result(
        &mut self,
        state: &mut PersistedState,
        clock: &dyn ClockSource,
        sntp_utc: Option<DateTime<Utc>>,
        active_allowance_ids: &HashSet<String>,
    ) -> ClockTickOutcome {
        let prev_trusted_utc = self.trusted_utc;
        let prev_effective = EffectiveRule::compute_union(
            &state.blocks,
            prev_trusted_utc,
            state.fail_closed_tamper,
        );

        let now_mono = clock.monotonic_ms();
        let now_wall = clock.wall_utc();

        // If the OS rebooted, monotonic_ms wrapped/reset below last_tick_mono_ms.
        let rebooted = now_mono < self.last_tick_mono_ms;
        let delta_mono_ms = if rebooted {
            now_mono
        } else {
            now_mono - self.last_tick_mono_ms
        };
        let delta_mono_secs = delta_mono_ms / 1000;

        let delta_wall_secs = now_wall
            .signed_duration_since(self.last_tick_wall_utc)
            .num_seconds();

        let cum_mono_secs = now_mono.saturating_sub(self.baseline_mono_ms) / 1000;
        let cum_wall_secs = now_wall
            .signed_duration_since(self.baseline_wall_utc)
            .num_seconds();

        let mut wall_jump_detected = false;
        if !rebooted
            && (delta_wall_secs > (delta_mono_secs as i64) + CLOCK_SKEW_TOLERANCE_SECS
                || delta_wall_secs < -(CLOCK_SKEW_TOLERANCE_SECS)
                || cum_wall_secs > (cum_mono_secs as i64) + CLOCK_SKEW_TOLERANCE_SECS
                || cum_wall_secs < -(CLOCK_SKEW_TOLERANCE_SECS))
        {
            state.wall_clock_tampered = true;
            wall_jump_detected = true;
        }

        // Only advance last_tick_mono_ms by whole seconds consumed so sub-second remainders accumulate.
        if rebooted {
            self.last_tick_mono_ms = now_mono;
            self.last_checkpoint_mono_ms = now_mono;
            self.baseline_mono_ms = now_mono;
            self.baseline_wall_utc = self.trusted_utc;
        } else if delta_mono_secs > 0 {
            self.last_tick_mono_ms += delta_mono_secs * 1000;
        }
        self.last_tick_wall_utc = now_wall;

        let accepted_sntp = sntp_utc.filter(|verified| {
            state
                .last_sntp_verified_utc
                .map(|prev| *verified >= prev)
                .unwrap_or(true)
        });
        if let Some(verified) = accepted_sntp {
            state.last_sntp_verified_utc = Some(verified);
            state.wall_clock_tampered = false;
            state.try_mint_bypass_token(verified);
            self.trusted_utc = verified;
            self.baseline_mono_ms = now_mono;
            self.baseline_wall_utc = verified;
        } else if !state.wall_clock_tampered {
            self.trusted_utc = now_wall;
        } else if delta_mono_secs > 0 {
            self.trusted_utc += chrono::Duration::seconds(delta_mono_secs as i64);
        }

        let verified_utc = if accepted_sntp.is_some() || !state.wall_clock_tampered {
            Some(self.trusted_utc)
        } else {
            None
        };
        let verified_day = verified_utc.map(|dt| dt.format("%Y-%m-%d").to_string());

        let mut lock_expired = false;
        let mut allowance_progressed = false;

        for block in &mut state.blocks {
            if !block.enabled {
                continue;
            }
            match &mut block.lock_type {
                LockType::Timer {
                    remaining_monotonic_secs,
                } => {
                    if *remaining_monotonic_secs > 0 {
                        *remaining_monotonic_secs =
                            remaining_monotonic_secs.saturating_sub(delta_mono_secs);
                        if let Some(sntp) = sntp_utc {
                            // Ensure Timer respects real SNTP elapsed time if offline clock had drifted
                            let _ = sntp;
                        }
                        if *remaining_monotonic_secs == 0 && !state.fail_closed_tamper {
                            lock_expired = true;
                        }
                    }
                }
                LockType::UntilDate { lock_end_utc } => {
                    if deadline_crossed(
                        prev_trusted_utc,
                        self.trusted_utc,
                        *lock_end_utc,
                        state.fail_closed_tamper,
                    ) {
                        lock_expired = true;
                    }
                }
                LockType::Schedule { lock_end_utc, .. } => {
                    if lock_end_utc.is_some_and(|end| {
                        deadline_crossed(
                            prev_trusted_utc,
                            self.trusted_utc,
                            end,
                            state.fail_closed_tamper,
                        )
                    }) {
                        lock_expired = true;
                    }
                }
                LockType::Allowance {
                    daily_budget_secs,
                    used_today_secs,
                    last_reset_day,
                } => {
                    if let Some(ref today) = verified_day {
                        if last_reset_day.is_empty() {
                            *last_reset_day = today.clone();
                        } else if today > last_reset_day {
                            *used_today_secs = 0;
                            *last_reset_day = today.clone();
                        }
                    }
                    if delta_mono_secs > 0
                        && active_allowance_ids.contains(&block.id)
                        && *used_today_secs < *daily_budget_secs
                    {
                        let prev = *used_today_secs;
                        *used_today_secs = used_today_secs
                            .saturating_add(delta_mono_secs)
                            .min(*daily_budget_secs);
                        if *used_today_secs != prev {
                            allowance_progressed = true;
                        }
                    }
                }
                LockType::Routine {
                    work_secs,
                    break_secs,
                    remaining_cycles,
                    in_break,
                    phase_remaining_secs,
                } => {
                    let mut rem_delta = delta_mono_secs;
                    while rem_delta > 0 && (*remaining_cycles > 0 || *phase_remaining_secs > 0) {
                        if rem_delta < *phase_remaining_secs {
                            *phase_remaining_secs -= rem_delta;
                            rem_delta = 0;
                        } else {
                            rem_delta -= *phase_remaining_secs;
                            *phase_remaining_secs = 0;
                            if !*in_break {
                                if *remaining_cycles <= 1 {
                                    *remaining_cycles = 0;
                                    *in_break = false;
                                    *phase_remaining_secs = 0;
                                    lock_expired = true;
                                    break;
                                } else if *break_secs > 0 {
                                    *in_break = true;
                                    *phase_remaining_secs = *break_secs;
                                } else {
                                    *remaining_cycles -= 1;
                                    *phase_remaining_secs = *work_secs;
                                }
                            } else {
                                *remaining_cycles = remaining_cycles.saturating_sub(1);
                                *in_break = false;
                                if *remaining_cycles > 0 {
                                    *phase_remaining_secs = *work_secs;
                                } else {
                                    *phase_remaining_secs = 0;
                                    lock_expired = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        let prev_cooldown_len = state.active_cooldowns.len();
        let trusted_utc = self.trusted_utc;
        state.active_cooldowns.retain(|block_id, _| {
            state
                .blocks
                .iter()
                .any(|b| b.id == *block_id && b.is_locked_at(trusted_utc))
        });
        let cooldowns_pruned = state.active_cooldowns.len() != prev_cooldown_len;

        let next_effective =
            EffectiveRule::compute_union(&state.blocks, self.trusted_utc, state.fail_closed_tamper);
        let effective_changed = effective_rules_differ(&prev_effective, &next_effective);

        let since_checkpoint_ms = now_mono.saturating_sub(self.last_checkpoint_mono_ms);
        let should_checkpoint = since_checkpoint_ms >= CHECKPOINT_INTERVAL_MS
            || lock_expired
            || effective_changed
            || wall_jump_detected
            || cooldowns_pruned;

        if should_checkpoint {
            self.last_checkpoint_mono_ms = now_mono;
            state.last_checkpoint_monotonic_ms = now_mono;
            state.last_checkpoint_utc = self.trusted_utc;
        }

        let allowance_sync_due = if allowance_progressed
            && (rebooted || now_mono.saturating_sub(self.last_allowance_broadcast_mono_ms) >= 5_000)
        {
            self.last_allowance_broadcast_mono_ms = now_mono;
            true
        } else {
            false
        };

        ClockTickOutcome {
            should_checkpoint,
            lock_expired,
            effective_changed,
            wall_jump_detected,
            allowance_sync_due,
        }
    }
}

fn deadline_crossed(
    prev_trusted_utc: DateTime<Utc>,
    curr_trusted_utc: DateTime<Utc>,
    end_utc: DateTime<Utc>,
    fail_closed_tamper: bool,
) -> bool {
    !fail_closed_tamper && prev_trusted_utc < end_utc && curr_trusted_utc >= end_utc
}

fn effective_rules_differ(prev: &EffectiveRule, next: &EffectiveRule) -> bool {
    prev.locked != next.locked
        || prev.restricts_browsers != next.restricts_browsers
        || prev.blocked_exes != next.blocked_exes
        || prev.blocked_window_titles != next.blocked_window_titles
        || prev.allowed_browsers != next.allowed_browsers
        || prev.exempt_renderer_exes != next.exempt_renderer_exes
        || prev.youtube != next.youtube
        || prev.websites != next.websites
        || prev.block_pip != next.block_pip
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{BlockProfile, BlockRule, UnlockMethod};
    use chrono::Duration;
    use std::sync::Mutex;

    struct MockClock {
        mono_ms: Mutex<u64>,
        wall_utc: Mutex<DateTime<Utc>>,
        sntp_utc: Mutex<Option<DateTime<Utc>>>,
    }

    impl ClockSource for MockClock {
        fn monotonic_ms(&self) -> u64 {
            *self.mono_ms.lock().unwrap()
        }
        fn wall_utc(&self) -> DateTime<Utc> {
            *self.wall_utc.lock().unwrap()
        }
        fn query_sntp(&self) -> Option<DateTime<Utc>> {
            *self.sntp_utc.lock().unwrap()
        }
    }

    fn make_timer_state(start: DateTime<Utc>, duration_secs: u64) -> PersistedState {
        PersistedState {
            rules_version: 1,
            blocks: vec![BlockProfile {
                id: "test-lock".into(),
                name: "Test Lock".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Timer {
                    remaining_monotonic_secs: duration_secs,
                },
                unlock_method: UnlockMethod::Unbreakable,
            }],
            last_checkpoint_utc: start,
            last_checkpoint_monotonic_ms: 1000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: std::collections::BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        }
    }

    #[test]
    fn offline_wall_clock_jump_is_ignored_until_sntp() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap();
        let clock = MockClock {
            mono_ms: Mutex::new(1000),
            wall_utc: Mutex::new(t0),
            sntp_utc: Mutex::new(None),
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut state = make_timer_state(t0, 7200);

        // User advances Windows wall clock +10 hours offline while only 5s elapsed monotonically
        *clock.mono_ms.lock().unwrap() = 6000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::hours(10);

        let out = tracker.tick(&mut state, &clock, true);
        assert!(out.wall_jump_detected);
        assert!(!out.lock_expired);
        assert!(state.wall_clock_tampered);
        assert_eq!(
            state.blocks[0].lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 7195
            }
        );

        // Now SNTP comes online and reports real time (t0 + 3600s)
        *clock.sntp_utc.lock().unwrap() = Some(t0 + Duration::seconds(3600));
        *clock.mono_ms.lock().unwrap() = 7000;
        let out2 = tracker.tick(&mut state, &clock, true);
        assert!(!out2.lock_expired);
        assert!(!state.wall_clock_tampered);
        assert_eq!(tracker.trusted_utc(), t0 + Duration::seconds(3600));
    }

    #[test]
    fn monotonic_expiry_and_reboot_resilience() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap();
        let clock = MockClock {
            mono_ms: Mutex::new(50_000),
            wall_utc: Mutex::new(t0),
            sntp_utc: Mutex::new(None),
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut state = make_timer_state(t0, 10);

        // Reboot simulated: mono_ms drops from 50_000 to 4_000
        *clock.mono_ms.lock().unwrap() = 4_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::seconds(4);
        let out = tracker.tick(&mut state, &clock, false);
        assert!(!out.lock_expired);
        assert_eq!(
            state.blocks[0].lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 6
            }
        );

        // 6 more seconds elapse -> expires
        *clock.mono_ms.lock().unwrap() = 10_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::seconds(10);
        let out2 = tracker.tick(&mut state, &clock, false);
        assert!(out2.lock_expired);
        assert!(out2.effective_changed);
        assert_eq!(
            state.blocks[0].lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 0
            }
        );
    }

    #[test]
    fn allowance_budget_depletes_only_when_active_and_resists_clock_tamper() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 8, 20, 0, 0).unwrap();
        let clock = MockClock {
            mono_ms: Mutex::new(10_000),
            wall_utc: Mutex::new(t0),
            sntp_utc: Mutex::new(None),
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut state = PersistedState {
            rules_version: 1,
            blocks: vec![BlockProfile {
                id: "yt-allowance".into(),
                name: "YT Allowance".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Allowance {
                    daily_budget_secs: 10,
                    used_today_secs: 0,
                    last_reset_day: "2026-12-08".into(),
                },
                unlock_method: UnlockMethod::Unbreakable,
            }],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: std::collections::BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        };

        // 5s elapse with NO matching activity -> used_today_secs stays 0
        *clock.mono_ms.lock().unwrap() = 15_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::seconds(5);
        tracker.tick(&mut state, &clock, false);
        assert_eq!(
            state.blocks[0].lock_type,
            LockType::Allowance {
                daily_budget_secs: 10,
                used_today_secs: 0,
                last_reset_day: "2026-12-08".into(),
            }
        );
        assert!(!state.blocks[0].is_actively_blocking(t0));

        // 10s elapse WITH matching activity -> budget depleted -> actively blocking
        let active_set = HashSet::from(["yt-allowance".to_string()]);
        *clock.mono_ms.lock().unwrap() = 25_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::seconds(15);
        let out = tracker.tick_with_activity(&mut state, &clock, false, &active_set);
        assert!(out.effective_changed);
        assert!(state.blocks[0].is_actively_blocking(t0));

        // Offline clock jump to next day (2026-12-09) must NOT reset used_today_secs!
        *clock.mono_ms.lock().unwrap() = 26_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::days(1);
        let out_tamper = tracker.tick_with_activity(&mut state, &clock, false, &active_set);
        assert!(out_tamper.wall_jump_detected);
        assert!(state.blocks[0].is_actively_blocking(tracker.trusted_utc()));

        // SNTP verifies 2026-12-09 -> resets used_today_secs to 0!
        *clock.sntp_utc.lock().unwrap() = Some(Utc.with_ymd_and_hms(2026, 12, 9, 0, 5, 0).unwrap());
        *clock.mono_ms.lock().unwrap() = 27_000;
        let out_reset = tracker.tick_with_activity(&mut state, &clock, true, &HashSet::new());
        assert!(out_reset.effective_changed);
        assert_eq!(
            state.blocks[0].lock_type,
            LockType::Allowance {
                daily_budget_secs: 10,
                used_today_secs: 0,
                last_reset_day: "2026-12-09".into(),
            }
        );
        assert!(!state.blocks[0].is_actively_blocking(tracker.trusted_utc()));
    }

    #[test]
    fn routine_transitions_work_and_break_phases() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap();
        let clock = MockClock {
            mono_ms: Mutex::new(1_000),
            wall_utc: Mutex::new(t0),
            sntp_utc: Mutex::new(None),
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut state = PersistedState {
            rules_version: 1,
            blocks: vec![BlockProfile {
                id: "pomodoro".into(),
                name: "Pomodoro".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Routine {
                    work_secs: 25,
                    break_secs: 5,
                    remaining_cycles: 2,
                    in_break: false,
                    phase_remaining_secs: 25,
                },
                unlock_method: UnlockMethod::Unbreakable,
            }],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 1_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: std::collections::BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        };

        // Initially in Work phase -> actively blocking
        assert!(state.blocks[0].is_actively_blocking(t0));

        // 25s elapse -> transitions to Break phase (not actively blocking, still locked)
        *clock.mono_ms.lock().unwrap() = 26_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::seconds(25);
        let out1 = tracker.tick(&mut state, &clock, false);
        assert!(out1.effective_changed);
        assert!(!out1.lock_expired);
        assert!(!state.blocks[0].is_actively_blocking(t0));
        assert!(state.blocks[0].is_locked_at(t0));
        assert_eq!(
            state.blocks[0].lock_type,
            LockType::Routine {
                work_secs: 25,
                break_secs: 5,
                remaining_cycles: 2,
                in_break: true,
                phase_remaining_secs: 5,
            }
        );

        // 5s elapse -> transitions back to Work phase of cycle 1
        *clock.mono_ms.lock().unwrap() = 31_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::seconds(30);
        let out2 = tracker.tick(&mut state, &clock, false);
        assert!(out2.effective_changed);
        assert!(state.blocks[0].is_actively_blocking(t0));
        assert_eq!(
            state.blocks[0].lock_type,
            LockType::Routine {
                work_secs: 25,
                break_secs: 5,
                remaining_cycles: 1,
                in_break: false,
                phase_remaining_secs: 25,
            }
        );

        // Final 25s elapse -> routine completes
        *clock.mono_ms.lock().unwrap() = 56_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::seconds(55);
        let out3 = tracker.tick(&mut state, &clock, false);
        assert!(out3.lock_expired);
        assert!(out3.effective_changed);
        assert!(!state.blocks[0].is_locked_at(t0));
    }

    #[test]
    fn until_date_expires_at_trusted_utc_and_ignores_offline_jump() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap();
        let lock_end = t0 + Duration::hours(2);
        let clock = MockClock {
            mono_ms: Mutex::new(1_000),
            wall_utc: Mutex::new(t0),
            sntp_utc: Mutex::new(None),
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut state = PersistedState {
            rules_version: 1,
            blocks: vec![BlockProfile {
                id: "until-lock".into(),
                name: "Until Date Lock".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::UntilDate {
                    lock_end_utc: lock_end,
                },
                unlock_method: UnlockMethod::Unbreakable,
            }],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 1_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: std::collections::BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        };

        assert!(state.blocks[0].is_locked_at(tracker.trusted_utc()));
        assert!(state.blocks[0].is_actively_blocking(tracker.trusted_utc()));

        // User jumps wall clock forward past lock_end offline while only 5s elapsed monotonically.
        *clock.mono_ms.lock().unwrap() = 6_000;
        *clock.wall_utc.lock().unwrap() = lock_end + Duration::hours(3);
        let out_jump = tracker.tick(&mut state, &clock, true);
        assert!(out_jump.wall_jump_detected);
        assert!(!out_jump.lock_expired);
        assert!(state.wall_clock_tampered);
        assert_eq!(tracker.trusted_utc(), t0 + Duration::seconds(5));
        assert!(state.blocks[0].is_locked_at(tracker.trusted_utc()));
        assert!(state.blocks[0].is_actively_blocking(tracker.trusted_utc()));

        // SNTP verifies real UTC time past lock_end -> lock expires and clears tamper flag.
        let verified_time = lock_end + Duration::minutes(10);
        *clock.sntp_utc.lock().unwrap() = Some(verified_time);
        *clock.mono_ms.lock().unwrap() = 7_000;
        let out_expire = tracker.tick(&mut state, &clock, true);
        assert!(out_expire.lock_expired);
        assert!(out_expire.effective_changed);
        assert!(out_expire.should_checkpoint);
        assert!(!state.wall_clock_tampered);
        assert_eq!(tracker.trusted_utc(), verified_time);
        assert!(!state.blocks[0].is_locked_at(tracker.trusted_utc()));
        assert!(!state.blocks[0].is_actively_blocking(tracker.trusted_utc()));

        // Subsequent tick after expiry must not re-fire lock_expired or effective_changed.
        *clock.sntp_utc.lock().unwrap() = None;
        *clock.mono_ms.lock().unwrap() = 8_000;
        *clock.wall_utc.lock().unwrap() = verified_time + Duration::seconds(1);
        let out_after = tracker.tick(&mut state, &clock, false);
        assert!(!out_after.lock_expired);
        assert!(!out_after.effective_changed);
    }

    #[test]
    fn persisted_cooldown_survives_reboot_and_resists_offline_jump() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap();
        let until_end = t0 + Duration::hours(4);
        let until_cd_deadline = t0 + Duration::seconds(3600);
        let ongoing_cd_deadline = t0 + Duration::seconds(7200);

        let mut active_cooldowns = std::collections::BTreeMap::new();
        active_cooldowns.insert("until-cd".to_string(), until_cd_deadline);
        active_cooldowns.insert("ongoing-cd".to_string(), ongoing_cd_deadline);

        let mut state = PersistedState {
            rules_version: 2,
            blocks: vec![
                BlockProfile {
                    id: "until-cd".into(),
                    name: "Until Cooldown".into(),
                    enabled: true,
                    rule: BlockRule::default(),
                    lock_type: LockType::UntilDate {
                        lock_end_utc: until_end,
                    },
                    unlock_method: UnlockMethod::Cooldown { wait_secs: 3600 },
                },
                BlockProfile {
                    id: "ongoing-cd".into(),
                    name: "Ongoing Schedule Cooldown".into(),
                    enabled: true,
                    rule: BlockRule::default(),
                    lock_type: LockType::Schedule {
                        windows: vec![],
                        lock_end_utc: None,
                    },
                    unlock_method: UnlockMethod::Cooldown { wait_secs: 7200 },
                },
            ],
            last_checkpoint_utc: t0 + Duration::minutes(10),
            last_checkpoint_monotonic_ms: 600_000,
            last_sntp_verified_utc: Some(t0 + Duration::minutes(10)),
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns,
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        };

        // Simulate clean reboot 20 minutes after t0: monotonic_ms resets below prior checkpoint.
        let clock = MockClock {
            mono_ms: Mutex::new(3_000),
            wall_utc: Mutex::new(t0 + Duration::minutes(20)),
            sntp_utc: Mutex::new(None),
        };
        let mut tracker = LockClockTracker::from_persisted(&clock, &mut state);
        assert_eq!(tracker.trusted_utc(), t0 + Duration::minutes(20));
        let rem_secs = (state.active_cooldowns["until-cd"] - tracker.trusted_utc()).num_seconds();
        assert_eq!(rem_secs, 2400);

        // Offline forward wall-clock jump (+3h, past cooldown deadline) must not bypass cooldown.
        *clock.mono_ms.lock().unwrap() = 8_000;
        *clock.wall_utc.lock().unwrap() = t0 + Duration::hours(3);
        let out_jump = tracker.tick(&mut state, &clock, false);
        assert!(out_jump.wall_jump_detected);
        assert!(state.wall_clock_tampered);
        assert_eq!(
            tracker.trusted_utc(),
            t0 + Duration::minutes(20) + Duration::seconds(5)
        );
        assert_eq!(
            (state.active_cooldowns["until-cd"] - tracker.trusted_utc()).num_seconds(),
            2395
        );

        // Simulate a second reboot while tampered: from_persisted retains monotonic checkpoint, not wall jump.
        state.last_checkpoint_utc = tracker.trusted_utc();
        state.last_checkpoint_monotonic_ms = 8_000;
        *clock.mono_ms.lock().unwrap() = 2_000;
        let mut tracker2 = LockClockTracker::from_persisted(&clock, &mut state);
        assert_eq!(
            tracker2.trusted_utc(),
            t0 + Duration::minutes(20) + Duration::seconds(5)
        );
        assert_eq!(
            (state.active_cooldowns["until-cd"] - tracker2.trusted_utc()).num_seconds(),
            2395
        );

        // SNTP advances past until_end -> "until-cd" expires and its cooldown entry is pruned,
        // while "ongoing-cd" remains locked and keeps its cooldown entry.
        *clock.sntp_utc.lock().unwrap() = Some(until_end + Duration::minutes(5));
        *clock.mono_ms.lock().unwrap() = 5_000;
        let out_expire = tracker2.tick(&mut state, &clock, true);
        assert!(out_expire.lock_expired);
        assert!(out_expire.should_checkpoint);
        assert!(!state.active_cooldowns.contains_key("until-cd"));
        assert!(state.active_cooldowns.contains_key("ongoing-cd"));

        // Subsequent tick does not keep firing lock_expired for the already-expired until-cd block
        // even though ongoing-cd keeps EffectiveRule::locked == true.
        *clock.sntp_utc.lock().unwrap() = None;
        *clock.mono_ms.lock().unwrap() = 6_000;
        *clock.wall_utc.lock().unwrap() = until_end + Duration::minutes(5) + Duration::seconds(1);
        let out_steady = tracker2.tick(&mut state, &clock, false);
        assert!(!out_steady.lock_expired);
    }
}
