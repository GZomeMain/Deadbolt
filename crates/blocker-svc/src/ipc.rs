use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use chrono::{DateTime, Utc};
use shared::clock::{ClockSource, LockClockTracker};
use shared::hmac_auth::{generate_random_text_challenge, verify_passcode};
use shared::os::DataProtector;
pub use shared::pipe::{AcceptOutcome, PipeSecurityDescriptor, WinPipeStream, PIPE_DACL_SDDL};
use shared::protocol::{
    build_sync_message, read_frame, write_frame, AdminRequest, AdminResponse, HbClientMessage,
    HbServerMessage, ServiceStatus, UnlockChallengeInfo,
};
use shared::schema::{
    normalize_domain, validate_rule_transition, BlockMode, BlockProfile, BlockRule, EffectiveRule,
    LockType, PersistedState, StateStore, UnlockMethod, WebsiteRule, YoutubeRule,
};

use crate::enforcer::{
    read_recent_activity_log, ENFORCER_LOG_PATH, ENFORCER_LOG_ROTATED_PATH,
};
use crate::heartbeat::{query_pipe_client_pid, HeartbeatCoordinator, PipeClientVerifier};

const PASSCODE_FAIL_BACKOFF_MS: u64 = 3_000;

/// Manages single-use RandomText challenges, salted Passcode verification with 3s failure
/// backoff, and monotonic Cooldown timers per block ID.
#[derive(Debug, Default)]
pub struct UnlockCoordinator {
    random_text_challenges: HashMap<String, String>,
    cooldown_started_ms: HashMap<String, u64>,
    last_passcode_fail_ms: HashMap<String, u64>,
}

impl UnlockCoordinator {
    pub fn request_challenge(
        &mut self,
        block: &BlockProfile,
        now_mono_ms: u64,
    ) -> Result<UnlockChallengeInfo, String> {
        match &block.unlock_method {
            UnlockMethod::Unbreakable => {
                Err("block is Unbreakable and cannot be unlocked early".to_string())
            }
            UnlockMethod::RandomText { char_count } => {
                let prompt = generate_random_text_challenge(*char_count);
                self.random_text_challenges
                    .insert(block.id.clone(), prompt.clone());
                Ok(UnlockChallengeInfo::RandomText { prompt })
            }
            UnlockMethod::Passcode { .. } => Ok(UnlockChallengeInfo::Passcode),
            UnlockMethod::Cooldown { wait_secs } => {
                let start = *self
                    .cooldown_started_ms
                    .entry(block.id.clone())
                    .or_insert(now_mono_ms);
                let elapsed_secs = now_mono_ms.saturating_sub(start) / 1000;
                let remaining_secs = wait_secs.saturating_sub(elapsed_secs);
                Ok(UnlockChallengeInfo::Cooldown {
                    wait_secs: *wait_secs,
                    remaining_secs,
                })
            }
        }
    }

    pub fn verify_and_consume(
        &mut self,
        block: &BlockProfile,
        response: &str,
        now_mono_ms: u64,
    ) -> Result<(), String> {
        match &block.unlock_method {
            UnlockMethod::Unbreakable => {
                Err("block is Unbreakable and cannot be unlocked early".to_string())
            }
            UnlockMethod::RandomText { .. } => {
                let Some(expected) = self.random_text_challenges.remove(&block.id) else {
                    return Err(
                        "no active RandomText challenge; call RequestUnlockChallenge first"
                            .to_string(),
                    );
                };
                if response == expected {
                    Ok(())
                } else {
                    Err("RandomText challenge mismatch; request a new challenge".to_string())
                }
            }
            UnlockMethod::Passcode {
                salt_hex,
                hash_hex,
            } => {
                if let Some(&last_fail) = self.last_passcode_fail_ms.get(&block.id) {
                    let elapsed = now_mono_ms.saturating_sub(last_fail);
                    if elapsed < PASSCODE_FAIL_BACKOFF_MS {
                        let wait_rem = PASSCODE_FAIL_BACKOFF_MS - elapsed;
                        return Err(format!(
                            "passcode backoff active; wait {}ms before retrying",
                            wait_rem
                        ));
                    }
                }
                if verify_passcode(salt_hex, hash_hex, response) {
                    self.last_passcode_fail_ms.remove(&block.id);
                    Ok(())
                } else {
                    self.last_passcode_fail_ms
                        .insert(block.id.clone(), now_mono_ms);
                    Err("incorrect passcode (3s backoff started)".to_string())
                }
            }
            UnlockMethod::Cooldown { wait_secs } => {
                let Some(&start) = self.cooldown_started_ms.get(&block.id) else {
                    return Err(
                        "cooldown timer not started; call RequestUnlockChallenge first".to_string(),
                    );
                };
                let elapsed_secs = now_mono_ms.saturating_sub(start) / 1000;
                if elapsed_secs < *wait_secs {
                    return Err(format!(
                        "cooldown active: {}s remaining",
                        wait_secs - elapsed_secs
                    ));
                }
                self.cooldown_started_ms.remove(&block.id);
                Ok(())
            }
        }
    }
}

pub struct SharedServiceState<P: DataProtector> {
    pub state: PersistedState,
    pub store: StateStore<P>,
    pub heartbeat: HeartbeatCoordinator,
    pub hb_writers: HashMap<u32, (u64, mpsc::Sender<HbServerMessage>)>,
    pub unlocks: UnlockCoordinator,
}

impl<P: DataProtector> SharedServiceState<P> {
    pub fn effective_rule(&self, trusted_utc: DateTime<Utc>) -> EffectiveRule {
        EffectiveRule::compute_union(
            &self.state.blocks,
            trusted_utc,
            self.state.fail_closed_tamper,
        )
    }

    pub fn to_status(&self, now_mono_ms: u64, trusted_utc: DateTime<Utc>) -> ServiceStatus {
        let effective_rule = self.effective_rule(trusted_utc);
        let any_locked = self.state.fail_closed_tamper
            || self
                .state
                .blocks
                .iter()
                .any(|b| b.is_locked_at(trusted_utc));
        ServiceStatus {
            rules_version: self.state.rules_version,
            locked: any_locked || effective_rule.is_locked(),
            wall_clock_tampered: self.state.wall_clock_tampered,
            fail_closed_tamper: self.state.fail_closed_tamper,
            blocks: self.state.blocks.clone(),
            effective_rule,
            browser_heartbeats: self.heartbeat.heartbeat_statuses(now_mono_ms),
        }
    }

    pub fn broadcast_sync(&self, trusted_utc: DateTime<Utc>) {
        let msg = build_sync_message(
            self.state.rules_version,
            Some(self.effective_rule(trusted_utc)),
            &self.state.blocks,
            trusted_utc,
            None,
        );
        for (_conn_id, tx) in self.hb_writers.values() {
            let _ = tx.send(msg.clone());
        }
    }

    fn persist_or_rollback(
        &mut self,
        prev_state: PersistedState,
        trusted_utc: DateTime<Utc>,
        now_mono: u64,
        context: &str,
    ) -> Result<(), String> {
        self.state.rules_version += 1;
        self.state.last_checkpoint_utc = trusted_utc;
        self.state.last_checkpoint_monotonic_ms = now_mono;
        if let Err(e) = self.store.save(&self.state) {
            self.state = prev_state;
            return Err(format!("{context}: {e}"));
        }
        Ok(())
    }

    pub fn apply_clock_tick(
        &mut self,
        clock: &dyn ClockSource,
        tracker: &mut LockClockTracker,
        try_sntp: bool,
        active_allowance_ids: &HashSet<String>,
    ) {
        let sntp_utc = if try_sntp { clock.query_sntp() } else { None };
        self.apply_clock_tick_with_sntp(clock, tracker, sntp_utc, active_allowance_ids);
    }

    pub fn apply_clock_tick_with_sntp(
        &mut self,
        clock: &dyn ClockSource,
        tracker: &mut LockClockTracker,
        sntp_utc: Option<DateTime<Utc>>,
        active_allowance_ids: &HashSet<String>,
    ) {
        let tick_out = tracker.tick_with_sntp_result(
            &mut self.state,
            clock,
            sntp_utc,
            active_allowance_ids,
        );
        let rules_changed = tick_out.lock_expired || tick_out.effective_changed;
        if rules_changed {
            self.state.rules_version += 1;
        }
        if tick_out.should_checkpoint {
            let _ = self.store.save(&self.state);
        }
        if rules_changed || tick_out.allowance_sync_due {
            self.broadcast_sync(tracker.trusted_utc());
        }
    }

    pub fn handle_admin_request(
        &mut self,
        req: AdminRequest,
        clock: &dyn ClockSource,
        tracker: &mut LockClockTracker,
    ) -> AdminResponse {
        // Always tick clock before evaluating or returning status
        let empty = HashSet::new();
        self.apply_clock_tick(clock, tracker, false, &empty);
        let now_mono = clock.monotonic_ms();
        let trusted_utc = tracker.trusted_utc();

        match req {
            AdminRequest::GetStatus => AdminResponse::Status {
                status: self.to_status(now_mono, trusted_utc),
            },
            AdminRequest::CheckpointState => {
                self.state.last_checkpoint_utc = trusted_utc;
                self.state.last_checkpoint_monotonic_ms = now_mono;
                if let Err(e) = self.store.save(&self.state) {
                    return AdminResponse::Error {
                        message: format!("failed to checkpoint state: {e}"),
                    };
                }
                AdminResponse::Ok {
                    message: "state checkpointed".to_string(),
                    status: self.to_status(now_mono, trusted_utc),
                }
            }
            AdminRequest::GetActivityLog { limit } => {
                let capped = if limit == 0 { 100 } else { limit.min(500) };
                let entries = read_recent_activity_log(
                    Path::new(ENFORCER_LOG_PATH),
                    Path::new(ENFORCER_LOG_ROTATED_PATH),
                    capped,
                );
                AdminResponse::ActivityLog { entries }
            }
            AdminRequest::UpsertBlock { block } => {
                if self.state.fail_closed_tamper {
                    return AdminResponse::Error {
                        message: "service is in fail-closed tamper state".to_string(),
                    };
                }
                if block.id.trim().is_empty() {
                    return AdminResponse::Error {
                        message: "block.id must not be empty".to_string(),
                    };
                }
                let existing_idx = self.state.blocks.iter().position(|b| b.id == block.id);
                let existing = existing_idx.map(|i| &self.state.blocks[i]);
                if let Err(e) = validate_rule_transition(existing, &block, trusted_utc) {
                    return AdminResponse::Error {
                        message: e.to_string(),
                    };
                }
                let prev_state = self.state.clone();
                if let Some(idx) = existing_idx {
                    self.state.blocks[idx] = block;
                } else {
                    self.state.blocks.push(block);
                }
                if let Err(message) = self.persist_or_rollback(
                    prev_state,
                    trusted_utc,
                    now_mono,
                    "failed to persist state",
                ) {
                    return AdminResponse::Error { message };
                }
                self.broadcast_sync(trusted_utc);
                AdminResponse::Ok {
                    message: "block applied".to_string(),
                    status: self.to_status(now_mono, trusted_utc),
                }
            }
            AdminRequest::DeleteBlock { block_id } => {
                if self.state.fail_closed_tamper {
                    return AdminResponse::Error {
                        message: "service is in fail-closed tamper state".to_string(),
                    };
                }
                let Some(idx) = self.state.blocks.iter().position(|b| b.id == block_id) else {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' not found"),
                    };
                };
                if self.state.blocks[idx].is_locked_at(trusted_utc) {
                    return AdminResponse::Error {
                        message: format!(
                            "cannot delete locked block '{block_id}'; unlock it first"
                        ),
                    };
                }
                let prev_state = self.state.clone();
                self.state.blocks.remove(idx);
                if let Err(message) = self.persist_or_rollback(
                    prev_state,
                    trusted_utc,
                    now_mono,
                    "failed to persist state",
                ) {
                    return AdminResponse::Error { message };
                }
                self.broadcast_sync(trusted_utc);
                AdminResponse::Ok {
                    message: format!("deleted block '{block_id}'"),
                    status: self.to_status(now_mono, trusted_utc),
                }
            }
            AdminRequest::ExtendBlock {
                block_id,
                add_seconds,
            } => {
                if add_seconds == 0 {
                    return AdminResponse::Error {
                        message: "add_seconds must be > 0".to_string(),
                    };
                }
                let prev_state = self.state.clone();
                let Some(block) = self.state.blocks.iter_mut().find(|b| b.id == block_id) else {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' not found"),
                    };
                };
                if !block.is_locked_at(trusted_utc) {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' is not currently locked"),
                    };
                }
                match &mut block.lock_type {
                    LockType::Timer { .. }
                    | LockType::Schedule { .. }
                    | LockType::Routine { .. } => {
                        if let Err(message) = extend_lock_duration(block, add_seconds) {
                            self.state = prev_state;
                            return AdminResponse::Error { message };
                        }
                    }
                    LockType::Allowance { .. } => {
                        self.state = prev_state;
                        return AdminResponse::Error {
                            message: "allowance blocks cannot be extended by seconds".to_string(),
                        };
                    }
                }
                if let Err(message) = self.persist_or_rollback(
                    prev_state,
                    trusted_utc,
                    now_mono,
                    "failed to persist extended lock",
                ) {
                    return AdminResponse::Error { message };
                }
                self.broadcast_sync(trusted_utc);
                AdminResponse::Ok {
                    message: format!("extended block '{block_id}' by {add_seconds}s"),
                    status: self.to_status(now_mono, trusted_utc),
                }
            }
            AdminRequest::RequestUnlockChallenge { block_id } => {
                let Some(block) = self.state.blocks.iter().find(|b| b.id == block_id) else {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' not found"),
                    };
                };
                if !block.is_locked_at(trusted_utc) {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' is not currently locked"),
                    };
                }
                match self.unlocks.request_challenge(block, now_mono) {
                    Ok(challenge) => AdminResponse::UnlockChallenge {
                        block_id,
                        challenge,
                    },
                    Err(message) => AdminResponse::Error { message },
                }
            }
            AdminRequest::SubmitUnlockChallenge { block_id, response } => {
                let Some(idx) = self.state.blocks.iter().position(|b| b.id == block_id) else {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' not found"),
                    };
                };
                if !self.state.blocks[idx].is_locked_at(trusted_utc) {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' is not currently locked"),
                    };
                }
                if let Err(message) =
                    self.unlocks
                        .verify_and_consume(&self.state.blocks[idx], &response, now_mono)
                {
                    return AdminResponse::Error { message };
                }
                let prev_state = self.state.clone();
                self.state.blocks[idx].mark_unlocked();
                if let Err(message) = self.persist_or_rollback(
                    prev_state,
                    trusted_utc,
                    now_mono,
                    "failed to persist unlock state",
                ) {
                    return AdminResponse::Error { message };
                }
                self.broadcast_sync(trusted_utc);
                AdminResponse::Ok {
                    message: format!("unlocked block '{block_id}'"),
                    status: self.to_status(now_mono, trusted_utc),
                }
            }
            AdminRequest::StartBlock {
                block_id,
                duration_secs,
            } => {
                if self.state.fail_closed_tamper {
                    return AdminResponse::Error {
                        message: "service is in fail-closed tamper state".to_string(),
                    };
                }
                if duration_secs == Some(0) {
                    return AdminResponse::Error {
                        message: "duration_secs must be > 0".to_string(),
                    };
                }
                let prev_state = self.state.clone();
                let Some(block) = self.state.blocks.iter_mut().find(|b| b.id == block_id) else {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' not found"),
                    };
                };

                let action_msg = if block.is_locked_at(trusted_utc) {
                    // Security invariant: never weaken/disable an active lock; only extend if duration_secs > 0.
                    let Some(add_seconds) = duration_secs else {
                        return AdminResponse::Error {
                            message: format!("block '{block_id}' is already locked"),
                        };
                    };
                    if let Err(message) = extend_lock_duration(block, add_seconds) {
                        return AdminResponse::Error { message };
                    }
                    format!("extended block '{block_id}' by {add_seconds}s")
                } else {
                    if matches!(block.lock_type, LockType::Allowance { .. })
                        && duration_secs.is_some()
                    {
                        return AdminResponse::Error {
                            message: "allowance blocks do not accept duration_secs override"
                                .to_string(),
                        };
                    }
                    block.enabled = true;
                    match &mut block.lock_type {
                        LockType::Timer {
                            remaining_monotonic_secs,
                        } => {
                            if let Some(secs) = duration_secs {
                                *remaining_monotonic_secs = secs;
                            } else if *remaining_monotonic_secs == 0 {
                                *remaining_monotonic_secs = 1800;
                            }
                        }
                        LockType::Schedule { lock_end_utc, .. } => {
                            if let Some(secs) = duration_secs {
                                let clamped = secs.min(315_360_000);
                                if let Some(delta) = i64::try_from(clamped)
                                    .ok()
                                    .and_then(chrono::TimeDelta::try_seconds)
                                {
                                    *lock_end_utc = trusted_utc
                                        .checked_add_signed(delta)
                                        .unwrap_or(*lock_end_utc);
                                }
                            } else if *lock_end_utc <= trusted_utc {
                                *lock_end_utc = trusted_utc + chrono::Duration::hours(24);
                            }
                        }
                        LockType::Allowance { .. } => {}
                        LockType::Routine {
                            work_secs,
                            remaining_cycles,
                            in_break,
                            phase_remaining_secs,
                            ..
                        } => {
                            if *work_secs == 0 {
                                *work_secs = 25 * 60;
                            }
                            if *remaining_cycles == 0 {
                                *remaining_cycles = 1;
                            }
                            *in_break = false;
                            *phase_remaining_secs = duration_secs.unwrap_or_else(|| {
                                if *phase_remaining_secs > 0 {
                                    *phase_remaining_secs
                                } else {
                                    *work_secs
                                }
                            });
                        }
                    }
                    format!("started block '{block_id}'")
                };

                if let Err(message) = self.persist_or_rollback(
                    prev_state,
                    trusted_utc,
                    now_mono,
                    "failed to persist started block",
                ) {
                    return AdminResponse::Error { message };
                }
                self.broadcast_sync(trusted_utc);
                AdminResponse::Ok {
                    message: action_msg,
                    status: self.to_status(now_mono, trusted_utc),
                }
            }
            AdminRequest::StartQuickLock {
                duration_secs,
                name,
                domains,
                block_shorts,
                block_home_feed,
                block_pip,
                unlock_method,
                block_taskmgr,
                allow_zero_extend_when_locked,
            } => {
                if self.state.fail_closed_tamper {
                    return AdminResponse::Error {
                        message: "service is in fail-closed tamper state".to_string(),
                    };
                }

                let mut clean_domains = Vec::new();
                for raw in &domains {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Some(norm) = normalize_domain(trimmed) else {
                        return AdminResponse::Error {
                            message: format!("invalid website domain '{trimmed}'"),
                        };
                    };
                    if !clean_domains.contains(&norm) {
                        clean_domains.push(norm);
                    }
                }

                let want_shorts = block_shorts.unwrap_or(clean_domains.is_empty());
                let want_home = block_home_feed.unwrap_or(clean_domains.is_empty());
                let want_taskmgr = block_taskmgr.unwrap_or(true);
                const QUICK_LOCK_ID: &str = "quick-lock";
                let prev_state = self.state.clone();
                let existing_idx = self
                    .state
                    .blocks
                    .iter()
                    .position(|b| b.id == QUICK_LOCK_ID);

                let action_msg = if let Some(idx) = existing_idx {
                    if self.state.blocks[idx].is_locked_at(trusted_utc) {
                        if duration_secs == 0 && !allow_zero_extend_when_locked {
                            return AdminResponse::Error {
                                message: "duration_secs must be > 0".to_string(),
                            };
                        }
                        // Monotonically extend and harden active quick-lock; never weaken.
                        let mut candidate = self.state.blocks[idx].clone();
                        if duration_secs > 0 {
                            if let Err(message) = extend_lock_duration(&mut candidate, duration_secs)
                            {
                                return AdminResponse::Error { message };
                            }
                        }
                        if let Some(um) = unlock_method {
                            candidate.unlock_method = um;
                        }
                        merge_quick_lock_rules(
                            &mut candidate.rule,
                            &clean_domains,
                            want_shorts,
                            want_home,
                            block_pip,
                            want_taskmgr,
                        );
                        if let Err(e) = validate_rule_transition(
                            Some(&self.state.blocks[idx]),
                            &candidate,
                            trusted_utc,
                        ) {
                            return AdminResponse::Error {
                                message: e.to_string(),
                            };
                        }
                        self.state.blocks[idx] = candidate;
                        if duration_secs > 0 {
                            format!("extended quick lock by {duration_secs}s")
                        } else {
                            "updated active quick lock rules".to_string()
                        }
                    } else {
                        if duration_secs == 0 {
                            return AdminResponse::Error {
                                message: "duration_secs must be > 0".to_string(),
                            };
                        }
                        self.state.blocks[idx] = build_quick_lock_profile(
                            QUICK_LOCK_ID,
                            name,
                            duration_secs,
                            clean_domains,
                            want_shorts,
                            want_home,
                            block_pip,
                            unlock_method,
                            want_taskmgr,
                        );
                        format!("started quick lock for {duration_secs}s")
                    }
                } else {
                    if duration_secs == 0 {
                        return AdminResponse::Error {
                            message: "duration_secs must be > 0".to_string(),
                        };
                    }
                    self.state.blocks.push(build_quick_lock_profile(
                        QUICK_LOCK_ID,
                        name,
                        duration_secs,
                        clean_domains,
                        want_shorts,
                        want_home,
                        block_pip,
                        unlock_method,
                        want_taskmgr,
                    ));
                    format!("started quick lock for {duration_secs}s")
                };

                if let Err(message) = self.persist_or_rollback(
                    prev_state,
                    trusted_utc,
                    now_mono,
                    "failed to persist quick lock",
                ) {
                    return AdminResponse::Error { message };
                }
                self.broadcast_sync(trusted_utc);
                AdminResponse::Ok {
                    message: action_msg,
                    status: self.to_status(now_mono, trusted_utc),
                }
            }
        }
    }
}

fn extend_lock_duration(block: &mut BlockProfile, add_seconds: u64) -> Result<(), String> {
    const MAX_EXTEND_SECS: u64 = 315_360_000; // 10 years
    let capped = add_seconds.min(MAX_EXTEND_SECS);
    match &mut block.lock_type {
        LockType::Timer {
            remaining_monotonic_secs,
        } => {
            *remaining_monotonic_secs = remaining_monotonic_secs
                .saturating_add(capped)
                .min(MAX_EXTEND_SECS);
            Ok(())
        }
        LockType::Schedule { lock_end_utc, .. } => {
            let delta = i64::try_from(capped)
                .ok()
                .and_then(chrono::TimeDelta::try_seconds)
                .ok_or_else(|| "extension duration out of range".to_string())?;
            *lock_end_utc = lock_end_utc
                .checked_add_signed(delta)
                .ok_or_else(|| "schedule end timestamp overflow".to_string())?;
            Ok(())
        }
        LockType::Routine {
            phase_remaining_secs,
            ..
        } => {
            *phase_remaining_secs = phase_remaining_secs
                .saturating_add(capped)
                .min(MAX_EXTEND_SECS);
            Ok(())
        }
        LockType::Allowance { .. } => {
            Err("allowance blocks cannot be extended by seconds".to_string())
        }
    }
}

fn merge_quick_lock_rules(
    rule: &mut BlockRule,
    domains: &[String],
    want_shorts: bool,
    want_home: bool,
    block_pip: bool,
    want_taskmgr: bool,
) {
    if want_taskmgr {
        for exe in ["taskmgr.exe", "regedit.exe"] {
            if !rule.blocked_exes.iter().any(|e| e.eq_ignore_ascii_case(exe)) {
                rule.blocked_exes.push(exe.to_string());
            }
        }
    }
    if !domains.is_empty() {
        match &mut rule.websites {
            None => {
                rule.websites = Some(WebsiteRule {
                    mode: BlockMode::Blocklist,
                    domains: domains.to_vec(),
                });
            }
            Some(web) if web.mode == BlockMode::Blocklist => {
                for d in domains {
                    if !web.domains.iter().any(|existing| existing.eq_ignore_ascii_case(d)) {
                        web.domains.push(d.clone());
                    }
                }
            }
            Some(_) => {
                // Allowlist mode: never add entries while locked
            }
        }
    }
    if want_shorts || want_home {
        match &mut rule.youtube {
            None => {
                rule.youtube = Some(YoutubeRule {
                    mode: BlockMode::Blocklist,
                    channel_ids: Vec::new(),
                    handles: Vec::new(),
                    block_home_feed: want_home,
                    block_shorts: want_shorts,
                    block_search: false,
                    block_embeds: false,
                    block_live: false,
                });
            }
            Some(yt) => {
                yt.block_shorts |= want_shorts;
                yt.block_home_feed |= want_home;
            }
        }
    }
    rule.block_pip |= block_pip;
}

#[allow(clippy::too_many_arguments)]
fn build_quick_lock_profile(
    id: &str,
    name: Option<String>,
    duration_secs: u64,
    domains: Vec<String>,
    block_shorts: bool,
    block_home_feed: bool,
    block_pip: bool,
    unlock_method: Option<UnlockMethod>,
    block_taskmgr: bool,
) -> BlockProfile {
    let resolved_name = name
        .and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .unwrap_or_else(|| "Quick Lock".to_string());

    let blocked_exes = if block_taskmgr {
        vec!["taskmgr.exe".into(), "regedit.exe".into()]
    } else {
        Vec::new()
    };

    BlockProfile {
        id: id.to_string(),
        name: resolved_name,
        enabled: true,
        rule: BlockRule {
            mode: BlockMode::Blocklist,
            blocked_exes,
            blocked_window_titles: Vec::new(),
            allowed_browsers: Vec::new(),
            exempt_renderer_exes: Vec::new(),
            youtube: (block_shorts || block_home_feed).then(|| YoutubeRule {
                mode: BlockMode::Blocklist,
                channel_ids: Vec::new(),
                handles: Vec::new(),
                block_home_feed,
                block_shorts,
                block_search: false,
                block_embeds: false,
                block_live: false,
            }),
            websites: (!domains.is_empty()).then(|| WebsiteRule {
                mode: BlockMode::Blocklist,
                domains,
            }),
            block_pip,
        },
        lock_type: LockType::Timer {
            remaining_monotonic_secs: duration_secs,
        },
        unlock_method: unlock_method.unwrap_or(UnlockMethod::Unbreakable),
    }
}

/// Runs the `\\.\pipe\BlockerAdmin` server loop until `stop_flag` is set.
pub fn run_admin_pipe_server<P: DataProtector + 'static>(
    pipe_name: &str,
    shared: Arc<Mutex<(SharedServiceState<P>, LockClockTracker)>>,
    clock: Arc<dyn ClockSource>,
    stop_flag: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut first_instance = true;
    while !stop_flag.load(Ordering::Acquire) {
        let mut stream = if first_instance {
            first_instance = false;
            WinPipeStream::create_first_server(pipe_name)?
        } else {
            WinPipeStream::create_server(pipe_name)?
        };
        match stream.accept_until(&stop_flag) {
            Ok(AcceptOutcome::Connected) => {}
            Ok(AcceptOutcome::Stopped) => break,
            Err(e) => {
                eprintln!("[BlockerAdmin] ConnectNamedPipe error: {e}");
                continue;
            }
        }
        let shared_ref = Arc::clone(&shared);
        let clock_ref = Arc::clone(&clock);
        std::thread::spawn(move || {
            match read_frame::<_, AdminRequest>(&mut stream) {
                Ok(req) => {
                    let resp = if let AdminRequest::GetActivityLog { limit } = req {
                        let capped = if limit == 0 { 100 } else { limit.min(500) };
                        let entries = read_recent_activity_log(
                            Path::new(ENFORCER_LOG_PATH),
                            Path::new(ENFORCER_LOG_ROTATED_PATH),
                            capped,
                        );
                        AdminResponse::ActivityLog { entries }
                    } else {
                        let mut guard = shared_ref.lock().unwrap_or_else(|e| e.into_inner());
                        let (ref mut svc_state, ref mut tracker) = *guard;
                        svc_state.handle_admin_request(req, clock_ref.as_ref(), tracker)
                    };
                    if let Err(e) = write_frame(&mut stream, &resp) {
                        eprintln!("[BlockerAdmin] write_frame error: {e}");
                    } else {
                        stream.flush_buffers();
                    }
                }
                Err(e) => {
                    eprintln!("[BlockerAdmin] read_frame/JSON error: {e}");
                }
            }
        });
    }
    Ok(())
}

/// Runs the `\\.\pipe\BlockerHB` server loop until `stop_flag` is set, verifying pipe clients
/// (`blocker-nmh.exe`) by canonical executable path (and SHA-256 in release builds).
/// Uses a single-threaded `PeekNamedPipe` polling loop per connection so `Ping`/`Sync` writes
/// never block behind pending `ReadFile` calls.
pub fn run_heartbeat_pipe_server<P: DataProtector + 'static>(
    pipe_name: &str,
    shared: Arc<Mutex<(SharedServiceState<P>, LockClockTracker)>>,
    clock: Arc<dyn ClockSource>,
    verifier: Arc<dyn PipeClientVerifier>,
    stop_flag: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut first_hb_instance = true;
    let mut next_conn_id: u64 = 1;
    while !stop_flag.load(Ordering::Acquire) {
        let mut stream = if first_hb_instance {
            first_hb_instance = false;
            WinPipeStream::create_first_server(pipe_name)?
        } else {
            WinPipeStream::create_server(pipe_name)?
        };
        match stream.accept_until(&stop_flag) {
            Ok(AcceptOutcome::Connected) => {}
            Ok(AcceptOutcome::Stopped) => break,
            Err(e) => {
                crate::heartbeat::log_hb_debug(&format!(
                    "[BlockerHB] ConnectNamedPipe error: {e}"
                ));
                continue;
            }
        }

        let Some(client_pid) = (unsafe { query_pipe_client_pid(stream.raw_handle()) }) else {
            crate::heartbeat::log_hb_debug("[BlockerHB] GetNamedPipeClientProcessId failed");
            continue;
        };
        if let Err(reason) = verifier.verify_client_pid(client_pid) {
            crate::heartbeat::log_hb_debug(&format!(
                "[BlockerHB] rejected pipe client pid={client_pid}: {reason}"
            ));
            continue;
        }

        let shared_ref = Arc::clone(&shared);
        let clock_ref = Arc::clone(&clock);
        let conn_stop = Arc::clone(&stop_flag);
        let conn_id = next_conn_id;
        next_conn_id = next_conn_id.wrapping_add(1);
        let (tx, rx) = mpsc::channel::<HbServerMessage>();

        std::thread::spawn(move || {
            let mut bound_root_pid: Option<u32> = None;

            while !conn_stop.load(Ordering::Acquire) {
                // 1. Flush any outgoing Ping/Sync frames first (never blocked by ReadFile)
                let mut write_failed = false;
                while let Ok(msg) = rx.try_recv() {
                    if let Err(e) = write_frame(&mut stream, &msg) {
                        crate::heartbeat::log_hb_debug(&format!(
                            "[BlockerHB] write_frame error (pid={:?}): {e}",
                            bound_root_pid
                        ));
                        write_failed = true;
                        break;
                    }
                }
                if write_failed {
                    break;
                }

                // 2. Poll pipe non-blockingly via PeekNamedPipe
                match stream.peek_available() {
                    Ok(avail) if avail >= 4 => match read_frame::<_, HbClientMessage>(&mut stream) {
                        Ok(client_msg) => {
                            let now_mono = clock_ref.monotonic_ms();
                            let (root_pid, replies) = {
                                let mut guard = shared_ref.lock().unwrap_or_else(|e| e.into_inner());
                                let (ref mut svc_state, ref tracker) = *guard;
                                let trusted_utc = tracker.trusted_utc();
                                let effective_rule = svc_state.effective_rule(trusted_utc);
                                let rules_ver = svc_state.state.rules_version;
                                let (pid, replies) = svc_state
                                    .heartbeat
                                    .on_client_message_with_blocks(
                                        client_msg,
                                        now_mono,
                                        Some(&effective_rule),
                                        rules_ver,
                                        &svc_state.state.blocks,
                                        trusted_utc,
                                    );
                                if pid != 0 {
                                    svc_state.hb_writers.insert(pid, (conn_id, tx.clone()));
                                    bound_root_pid = Some(pid);
                                }
                                (pid, replies)
                            };

                            for reply in replies {
                                if let Err(e) = write_frame(&mut stream, &reply) {
                                    crate::heartbeat::log_hb_debug(&format!(
                                        "[BlockerHB] reply write_frame error (pid={root_pid}): {e}"
                                    ));
                                    write_failed = true;
                                    break;
                                }
                            }
                            if write_failed {
                                break;
                            }
                        }
                        Err(e) => {
                            crate::heartbeat::log_hb_debug(&format!(
                                "[BlockerHB] read_frame/JSON error (pid={:?}): {e}",
                                bound_root_pid
                            ));
                            break;
                        }
                    },
                    Ok(_) => {
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                    Err(e) => {
                        crate::heartbeat::log_hb_debug(&format!(
                            "[BlockerHB] PeekNamedPipe disconnected (pid={:?}): {e}",
                            bound_root_pid
                        ));
                        break;
                    }
                }
            }

            if let Some(pid) = bound_root_pid {
                let mut guard = shared_ref.lock().unwrap_or_else(|e| e.into_inner());
                let is_owner = guard
                    .0
                    .hb_writers
                    .get(&pid)
                    .map(|(cid, _)| *cid == conn_id)
                    .unwrap_or(false);
                if is_owner {
                    guard.0.hb_writers.remove(&pid);
                    guard.0.heartbeat.on_disconnect(pid);
                }
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use std::time::Duration;

    struct MockProtector;
    impl DataProtector for MockProtector {
        fn protect(&self, plaintext: &[u8]) -> io::Result<Vec<u8>> {
            Ok(plaintext.to_vec())
        }
        fn unprotect(&self, ciphertext: &[u8]) -> io::Result<Vec<u8>> {
            Ok(ciphertext.to_vec())
        }
    }

    struct FixedClock;
    impl ClockSource for FixedClock {
        fn monotonic_ms(&self) -> u64 {
            50_000
        }
        fn wall_utc(&self) -> DateTime<Utc> {
            Utc::now()
        }
        fn query_sntp(&self) -> Option<DateTime<Utc>> {
            None
        }
    }

    #[test]
    fn pipe_sddl_parses_for_localsystem_admin_and_auth_users() {
        assert!(PipeSecurityDescriptor::from_sddl(PIPE_DACL_SDDL).is_ok());
        assert!(PipeSecurityDescriptor::from_sddl("INVALID_SDDL").is_err());
    }

    #[test]
    fn admin_pipe_loopback_handles_three_sequential_requests_without_233() {
        let dir = std::env::temp_dir().join(format!("deadbolt_pipe_test_{}", std::process::id()));
        let pipe_name = format!(r"\\.\pipe\DeadboltAdminLoopbackTest_{}", std::process::id());

        let clock: Arc<dyn ClockSource> = Arc::new(FixedClock);
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);
        let state = PersistedState {
            rules_version: 7,
            blocks: vec![],
            last_checkpoint_utc: clock.wall_utc(),
            last_checkpoint_monotonic_ms: 50_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
        };
        let tracker = LockClockTracker::new(clock.as_ref());
        let shared = Arc::new(Mutex::new((
            SharedServiceState {
                state,
                store,
                heartbeat: HeartbeatCoordinator::new(),
                hb_writers: HashMap::new(),
                unlocks: UnlockCoordinator::default(),
            },
            tracker,
        )));

        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pipe_srv = pipe_name.clone();
        let srv_handle = std::thread::spawn(move || {
            run_admin_pipe_server(&pipe_srv, shared, clock, stop_srv).unwrap();
        });

        // Wait briefly for server pipe instance creation
        std::thread::sleep(Duration::from_millis(100));

        for i in 0..3 {
            let mut client = WinPipeStream::connect_client(&pipe_name)
                .unwrap_or_else(|e| panic!("attempt {i} connect failed: {e}"));
            write_frame(&mut client, &AdminRequest::GetStatus)
                .unwrap_or_else(|e| panic!("attempt {i} write failed: {e}"));
            let resp: AdminResponse = read_frame(&mut client)
                .unwrap_or_else(|e| panic!("attempt {i} read failed: {e}"));
            match resp {
                AdminResponse::Status { status } => assert_eq!(status.rules_version, 7),
                other => panic!("unexpected response: {other:?}"),
            }
        }

        stop.store(true, Ordering::SeqCst);
        srv_handle.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_expiry_increments_rules_version_and_broadcasts_sync() {
        use std::sync::atomic::AtomicU64;

        struct AdvanceClock {
            mono_ms: AtomicU64,
        }
        impl ClockSource for AdvanceClock {
            fn monotonic_ms(&self) -> u64 {
                self.mono_ms.load(Ordering::SeqCst)
            }
            fn wall_utc(&self) -> chrono::DateTime<Utc> {
                Utc::now()
            }
            fn query_sntp(&self) -> Option<chrono::DateTime<Utc>> {
                None
            }
        }

        let dir = std::env::temp_dir().join(format!("deadbolt_expiry_sync_{}", std::process::id()));
        let clock = AdvanceClock {
            mono_ms: AtomicU64::new(10_000),
        };
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);
        let block = BlockProfile {
            id: "study".into(),
            name: "Study".into(),
            enabled: true,
            rule: shared::schema::BlockRule::default(),
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 5,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };
        let state = PersistedState {
            rules_version: 3,
            blocks: vec![block],
            last_checkpoint_utc: Utc::now(),
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
        };
        let mut tracker = LockClockTracker::new(&clock);
        let (tx, rx) = mpsc::channel();
        let mut hb_writers = HashMap::new();
        hb_writers.insert(4242, (1, tx));

        let mut svc_state = SharedServiceState {
            state,
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers,
            unlocks: UnlockCoordinator::default(),
        };

        // Advance 6 seconds so remaining_monotonic_secs hits 0
        clock.mono_ms.store(16_000, Ordering::SeqCst);
        svc_state.apply_clock_tick(&clock, &mut tracker, false, &HashSet::new());

        assert_eq!(svc_state.state.rules_version, 4);
        assert_eq!(
            svc_state.state.blocks[0].lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 0
            }
        );

        let msg = rx.try_recv().expect("must broadcast sync on expiry");
        match msg {
            HbServerMessage::Sync {
                rules_version,
                rules,
                ..
            } => {
                assert_eq!(rules_version, 4);
                assert!(!rules.unwrap().is_locked());
            }
            other => panic!("expected Sync, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_side_unlock_challenges_enforce_random_text_passcode_backoff_cooldown_and_unbreakable() {
        use shared::hmac_auth::hash_passcode;
        use std::sync::atomic::AtomicU64;

        struct TestClock(AtomicU64);
        impl ClockSource for TestClock {
            fn monotonic_ms(&self) -> u64 {
                self.0.load(Ordering::SeqCst)
            }
            fn wall_utc(&self) -> DateTime<Utc> {
                Utc::now()
            }
            fn query_sntp(&self) -> Option<DateTime<Utc>> {
                None
            }
        }

        let dir = std::env::temp_dir().join(format!("deadbolt_unlock_test_{}", std::process::id()));
        let clock = TestClock(AtomicU64::new(10_000));
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);
        let salt = "0102030405060708";
        let hash = hash_passcode(salt, "secret-123").unwrap();

        let blocks = vec![
            BlockProfile {
                id: "unbreakable".into(),
                name: "Unbreakable".into(),
                enabled: true,
                rule: Default::default(),
                lock_type: LockType::Timer {
                    remaining_monotonic_secs: 3600,
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "rand".into(),
                name: "RandomText".into(),
                enabled: true,
                rule: Default::default(),
                lock_type: LockType::Timer {
                    remaining_monotonic_secs: 3600,
                },
                unlock_method: UnlockMethod::RandomText { char_count: 16 },
            },
            BlockProfile {
                id: "pass".into(),
                name: "Passcode".into(),
                enabled: true,
                rule: Default::default(),
                lock_type: LockType::Timer {
                    remaining_monotonic_secs: 3600,
                },
                unlock_method: UnlockMethod::Passcode {
                    salt_hex: salt.into(),
                    hash_hex: hash,
                },
            },
            BlockProfile {
                id: "cool".into(),
                name: "Cooldown".into(),
                enabled: true,
                rule: Default::default(),
                lock_type: LockType::Timer {
                    remaining_monotonic_secs: 3600,
                },
                unlock_method: UnlockMethod::Cooldown { wait_secs: 10 },
            },
        ];

        let mut svc_state = SharedServiceState {
            state: PersistedState {
                rules_version: 1,
                blocks,
                last_checkpoint_utc: Utc::now(),
                last_checkpoint_monotonic_ms: 10_000,
                last_sntp_verified_utc: None,
                wall_clock_tampered: false,
                fail_closed_tamper: false,
            },
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers: HashMap::new(),
            unlocks: UnlockCoordinator::default(),
        };
        let mut tracker = LockClockTracker::new(&clock);

        // 1. Unbreakable rejects all unlock attempts
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::RequestUnlockChallenge {
                    block_id: "unbreakable".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "unbreakable".into(),
                    response: "".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));

        // 2. RandomText generates single-use CSPRNG string; wrong answer consumes challenge
        let prompt = match svc_state.handle_admin_request(
            AdminRequest::RequestUnlockChallenge {
                block_id: "rand".into(),
            },
            &clock,
            &mut tracker,
        ) {
            AdminResponse::UnlockChallenge {
                challenge: UnlockChallengeInfo::RandomText { prompt },
                ..
            } => {
                assert_eq!(prompt.len(), 16);
                prompt
            }
            other => panic!("expected RandomText challenge, got {other:?}"),
        };
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "rand".into(),
                    response: "wrong".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));
        // Even the old prompt is rejected once consumed
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "rand".into(),
                    response: prompt
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));
        // New challenge + exact match unlocks
        let prompt2 = match svc_state.handle_admin_request(
            AdminRequest::RequestUnlockChallenge {
                block_id: "rand".into(),
            },
            &clock,
            &mut tracker,
        ) {
            AdminResponse::UnlockChallenge {
                challenge: UnlockChallengeInfo::RandomText { prompt },
                ..
            } => prompt,
            other => panic!("expected RandomText challenge, got {other:?}"),
        };
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "rand".into(),
                    response: prompt2
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Ok { .. }
        ));
        assert!(!svc_state.state.blocks[1].enabled);

        // 3. Passcode enforces 3-second failure backoff
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "pass".into(),
                    response: "bad-pass".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));
        // 1s later even the right passcode is rejected due to 3s backoff
        clock.0.store(11_000, Ordering::SeqCst);
        let backoff_resp = svc_state.handle_admin_request(
            AdminRequest::SubmitUnlockChallenge {
                block_id: "pass".into(),
                response: "secret-123".into(),
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(backoff_resp, AdminResponse::Error { ref message } if message.contains("backoff")));
        // 3.5s after failure -> right passcode succeeds
        clock.0.store(13_500, Ordering::SeqCst);
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "pass".into(),
                    response: "secret-123".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Ok { .. }
        ));
        assert!(!svc_state.state.blocks[2].enabled);

        // 4. Cooldown enforces wait_secs monotonically
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::RequestUnlockChallenge {
                    block_id: "cool".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::UnlockChallenge {
                challenge: UnlockChallengeInfo::Cooldown {
                    wait_secs: 10,
                    remaining_secs: 10
                },
                ..
            }
        ));
        clock.0.store(18_500, Ordering::SeqCst); // +5s
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "cool".into(),
                    response: "".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));
        clock.0.store(24_000, Ordering::SeqCst); // +10.5s total
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::SubmitUnlockChallenge {
                    block_id: "cool".into(),
                    response: "".into()
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Ok { .. }
        ));
        assert!(!svc_state.state.blocks[3].enabled);

        // Unbreakable block remains active & locked
        assert!(svc_state.state.blocks[0].enabled);
        assert!(svc_state.effective_rule(Utc::now()).is_locked());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_block_and_quick_lock_enforce_immutability_and_broadcast_enriched_sync() {
        use shared::protocol::{LockKind, RoutinePhase};

        let dir = std::env::temp_dir().join(format!("deadbolt_start_quick_{}", std::process::id()));
        let clock = FixedClock;
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);

        let saved_timer = BlockProfile {
            id: "saved-study".into(),
            name: "Saved Study".into(),
            enabled: false,
            rule: BlockRule {
                mode: BlockMode::Blocklist,
                blocked_exes: vec!["steam.exe".into()],
                ..Default::default()
            },
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 1200,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };
        let saved_allowance = BlockProfile {
            id: "yt-budget".into(),
            name: "YT Budget".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::Allowance {
                daily_budget_secs: 1800,
                used_today_secs: 600,
                last_reset_day: Utc::now().format("%Y-%m-%d").to_string(),
            },
            unlock_method: UnlockMethod::Unbreakable,
        };
        let saved_routine = BlockProfile {
            id: "pomo".into(),
            name: "Pomodoro".into(),
            enabled: false,
            rule: BlockRule::default(),
            lock_type: LockType::Routine {
                work_secs: 1500,
                break_secs: 300,
                remaining_cycles: 2,
                in_break: false,
                phase_remaining_secs: 1500,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };

        let state = PersistedState {
            rules_version: 1,
            blocks: vec![saved_timer, saved_allowance, saved_routine],
            last_checkpoint_utc: Utc::now(),
            last_checkpoint_monotonic_ms: 50_000,
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
        };
        let mut tracker = LockClockTracker::new(&clock);
        let (tx, rx) = mpsc::channel();
        let mut hb_writers = HashMap::new();
        hb_writers.insert(9001, (1, tx));

        let mut svc_state = SharedServiceState {
            state,
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers,
            unlocks: UnlockCoordinator::default(),
        };

        // 1. Start saved unlocked timer block without duration override (uses configured 1200s)
        let resp = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "saved-study".into(),
                duration_secs: None,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(resp, AdminResponse::Ok { .. }));
        assert!(svc_state.state.blocks[0].enabled);
        assert_eq!(
            svc_state.state.blocks[0].lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 1200
            }
        );

        let sync1 = rx.try_recv().expect("sync broadcast on StartBlock");
        match sync1 {
            HbServerMessage::Sync {
                profiles,
                allowance_remaining_secs,
                routine_phase,
                ..
            } => {
                assert_eq!(profiles.len(), 3);
                assert_eq!(profiles[0].id, "saved-study");
                assert!(profiles[0].locked);
                assert_eq!(profiles[0].lock_type, LockKind::Timer);
                assert_eq!(profiles[0].remaining_secs, 1200);
                assert_eq!(allowance_remaining_secs, Some(1200));
                assert_eq!(routine_phase, None);
            }
            other => panic!("expected Sync, got {other:?}"),
        }

        // 2. Calling StartBlock on already-locked block without duration fails (never restarts/weakens)
        let dup_resp = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "saved-study".into(),
                duration_secs: None,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(dup_resp, AdminResponse::Error { .. }));

        // 3. Calling StartBlock on already-locked block WITH duration_secs extends monotonically
        let ext_resp = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "saved-study".into(),
                duration_secs: Some(300),
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ext_resp, AdminResponse::Ok { .. }));
        assert_eq!(
            svc_state.state.blocks[0].lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 1500
            }
        );
        let _ = rx.try_recv();

        // 4. Start Routine block -> enriched Sync includes routine_phase = Work
        let pomo_resp = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "pomo".into(),
                duration_secs: None,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(pomo_resp, AdminResponse::Ok { .. }));
        let sync2 = rx.try_recv().expect("sync broadcast on routine StartBlock");
        match sync2 {
            HbServerMessage::Sync {
                routine_phase,
                routine_phase_remaining_secs,
                routine_remaining_cycles,
                ..
            } => {
                assert_eq!(routine_phase, Some(RoutinePhase::Work));
                assert_eq!(routine_phase_remaining_secs, Some(1500));
                assert_eq!(routine_remaining_cycles, Some(2));
            }
            other => panic!("expected Sync, got {other:?}"),
        }

        // 5. StartQuickLock creates Unbreakable timer lock; calling again extends + merges domains
        let ql1 = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 900,
                name: None,
                domains: vec!["reddit.com".into()],
                block_shorts: Some(true),
                block_home_feed: None,
                block_pip: false,
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ql1, AdminResponse::Ok { .. }));
        let _ = rx.try_recv();

        let ql2 = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 600,
                name: None,
                domains: vec!["https://news.ycombinator.com/".into()],
                block_shorts: Some(false), // must NOT weaken existing block_shorts=true
                block_home_feed: Some(true),
                block_pip: true,
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ql2, AdminResponse::Ok { .. }));
        let ql_block = svc_state
            .state
            .blocks
            .iter()
            .find(|b| b.id == "quick-lock")
            .expect("quick-lock block exists");
        assert_eq!(
            ql_block.lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 1500
            }
        );
        assert_eq!(ql_block.unlock_method, UnlockMethod::Unbreakable);
        let yt = ql_block.rule.youtube.as_ref().unwrap();
        assert!(yt.block_shorts);
        assert!(yt.block_home_feed);
        assert!(ql_block.rule.block_pip);
        let web = ql_block.rule.websites.as_ref().unwrap();
        assert_eq!(web.domains, vec!["reddit.com", "news.ycombinator.com"]);

        // Zero-duration BlockSite hardening adds domain without changing duration when allow_zero_extend_when_locked = true
        let harden_ql = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                name: None,
                domains: vec!["x.com".into()],
                block_shorts: Some(false),
                block_home_feed: Some(false),
                block_pip: false,
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: true,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(harden_ql, AdminResponse::Ok { .. }));
        let ql_after = svc_state
            .state
            .blocks
            .iter()
            .find(|b| b.id == "quick-lock")
            .unwrap();
        assert_eq!(
            ql_after.lock_type,
            LockType::Timer {
                remaining_monotonic_secs: 1500
            }
        );
        assert_eq!(
            ql_after.rule.websites.as_ref().unwrap().domains,
            vec!["reddit.com", "news.ycombinator.com", "x.com"]
        );

        // Zero duration rejected when not allow_zero_extend_when_locked
        let zero_ql = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                name: None,
                domains: vec![],
                block_shorts: None,
                block_home_feed: None,
                block_pip: false,
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(zero_ql, AdminResponse::Error { .. }));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
