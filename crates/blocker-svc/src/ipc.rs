use std::collections::{BTreeMap, HashMap, HashSet};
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
const MIN_COOLDOWN_SECS: u64 = 5;
const MAX_COOLDOWN_SECS: u64 = 2_592_000; // 30 days

fn validate_unlock_method_bounds(um: &UnlockMethod) -> Result<(), String> {
    if let UnlockMethod::Cooldown { wait_secs } = um {
        if *wait_secs < MIN_COOLDOWN_SECS || *wait_secs > MAX_COOLDOWN_SECS {
            return Err(format!(
                "cooldown wait_secs must be between {MIN_COOLDOWN_SECS} and {MAX_COOLDOWN_SECS} seconds (30 days)"
            ));
        }
    }
    Ok(())
}

/// Reconciles `active_cooldowns` when an existing block is updated via `UpsertBlock` or `StartQuickLock`:
/// extends the deadline if `Cooldown { wait_secs }` increased while locked, or clears it on upgrade/unlock.
fn reconcile_cooldown_on_update(
    active_cooldowns: &mut BTreeMap<String, DateTime<Utc>>,
    block_id: &str,
    existing: Option<&BlockProfile>,
    updated: &BlockProfile,
    trusted_utc: DateTime<Utc>,
) {
    let Some(curr) = existing else {
        active_cooldowns.remove(block_id);
        return;
    };
    if !curr.is_locked_at(trusted_utc) || !updated.is_locked_at(trusted_utc) {
        active_cooldowns.remove(block_id);
        return;
    }
    match (&curr.unlock_method, &updated.unlock_method) {
        (
            UnlockMethod::Cooldown { wait_secs: old_w },
            UnlockMethod::Cooldown { wait_secs: new_w },
        ) => {
            if *new_w > *old_w {
                if let Some(deadline) = active_cooldowns.get_mut(block_id) {
                    let extra = ((*new_w - *old_w).min(MAX_COOLDOWN_SECS)) as i64;
                    *deadline += chrono::Duration::seconds(extra);
                }
            }
        }
        _ => {
            active_cooldowns.remove(block_id);
        }
    }
}

fn parse_yt_channels(raw_channels: &[String]) -> Result<(Vec<String>, Vec<String>), String> {
    let mut channel_ids = Vec::new();
    let mut handles = Vec::new();
    for raw in raw_channels {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("UC")
            && trimmed.len() >= 10
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            if !channel_ids.iter().any(|c| c == trimmed) {
                channel_ids.push(trimmed.to_string());
            }
        } else if trimmed.starts_with('@')
            && trimmed.len() >= 2
            && !trimmed.chars().any(char::is_whitespace)
            && !trimmed.contains('/')
        {
            let norm = trimmed.to_ascii_lowercase();
            if !handles.iter().any(|h: &String| h == &norm) {
                handles.push(norm);
            }
        } else {
            return Err(format!(
                "invalid YouTube channel '{trimmed}' (expected 'UC...' ID or '@handle')"
            ));
        }
    }
    Ok((channel_ids, handles))
}

/// Manages single-use RandomText challenges, salted Passcode verification with 3s failure
/// backoff, and trusted-UTC Cooldown validation per block ID.
#[derive(Debug, Default)]
pub struct UnlockCoordinator {
    random_text_challenges: HashMap<String, String>,
    last_passcode_fail_ms: HashMap<String, u64>,
}

impl UnlockCoordinator {
    pub fn request_challenge(
        &mut self,
        block: &BlockProfile,
        trusted_utc: DateTime<Utc>,
        active_cooldowns: &mut BTreeMap<String, DateTime<Utc>>,
    ) -> Result<(UnlockChallengeInfo, bool), String> {
        match &block.unlock_method {
            UnlockMethod::Unbreakable => {
                Err("block is Unbreakable and cannot be unlocked early".to_string())
            }
            UnlockMethod::RandomText { char_count } => {
                let prompt = generate_random_text_challenge(*char_count);
                self.random_text_challenges
                    .insert(block.id.clone(), prompt.clone());
                Ok((UnlockChallengeInfo::RandomText { prompt }, false))
            }
            UnlockMethod::Passcode { .. } => Ok((UnlockChallengeInfo::Passcode, false)),
            UnlockMethod::Cooldown { wait_secs } => {
                let mut started_now = false;
                let unlock_at = match active_cooldowns.get(&block.id).copied() {
                    Some(existing) => existing,
                    None => {
                        let secs = i64::try_from((*wait_secs).min(315_360_000))
                            .unwrap_or(315_360_000);
                        let deadline = trusted_utc + chrono::Duration::seconds(secs);
                        active_cooldowns.insert(block.id.clone(), deadline);
                        started_now = true;
                        deadline
                    }
                };
                let remaining_secs = if trusted_utc < unlock_at {
                    (unlock_at - trusted_utc).num_seconds().max(1) as u64
                } else {
                    0
                };
                Ok((
                    UnlockChallengeInfo::Cooldown {
                        wait_secs: *wait_secs,
                        remaining_secs,
                    },
                    started_now,
                ))
            }
        }
    }

    pub fn verify_and_consume(
        &mut self,
        block: &BlockProfile,
        response: &str,
        now_mono_ms: u64,
        trusted_utc: DateTime<Utc>,
        active_cooldowns: &mut BTreeMap<String, DateTime<Utc>>,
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
            UnlockMethod::Cooldown { .. } => {
                let Some(&unlock_at) = active_cooldowns.get(&block.id) else {
                    return Err(
                        "cooldown timer not started; call RequestUnlockChallenge first".to_string(),
                    );
                };
                if trusted_utc < unlock_at {
                    let rem = (unlock_at - trusted_utc).num_seconds().max(1);
                    return Err(format!("cooldown active: {rem}s remaining"));
                }
                active_cooldowns.remove(&block.id);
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
            bypass_tokens: self.state.bypass_tokens,
            next_bypass_token_in_secs: self.state.next_bypass_token_in_secs(trusted_utc),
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
                if let Err(message) = validate_unlock_method_bounds(&block.unlock_method) {
                    return AdminResponse::Error { message };
                }
                let existing_idx = self.state.blocks.iter().position(|b| b.id == block.id);
                let existing = existing_idx.map(|i| &self.state.blocks[i]);
                if let Err(e) = validate_rule_transition(existing, &block, trusted_utc) {
                    return AdminResponse::Error {
                        message: e.to_string(),
                    };
                }
                let prev_state = self.state.clone();
                let block_id = block.id.clone();
                reconcile_cooldown_on_update(
                    &mut self.state.active_cooldowns,
                    &block_id,
                    existing_idx.map(|i| &self.state.blocks[i]),
                    &block,
                    trusted_utc,
                );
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
                self.state.active_cooldowns.remove(&block_id);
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
                if let Err(message) = extend_lock_duration(block, add_seconds) {
                    self.state = prev_state;
                    return AdminResponse::Error { message };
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
                let block_snapshot = self.state.blocks[idx].clone();
                let prev_state = self.state.clone();
                match self.unlocks.request_challenge(
                    &block_snapshot,
                    trusted_utc,
                    &mut self.state.active_cooldowns,
                ) {
                    Ok((challenge, started_now)) => {
                        if started_now {
                            self.state.last_checkpoint_utc = trusted_utc;
                            self.state.last_checkpoint_monotonic_ms = now_mono;
                            if let Err(e) = self.store.save(&self.state) {
                                self.state = prev_state;
                                return AdminResponse::Error {
                                    message: format!("failed to persist cooldown state: {e}"),
                                };
                            }
                        }
                        AdminResponse::UnlockChallenge {
                            block_id,
                            challenge,
                        }
                    }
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
                let prev_state = self.state.clone();
                let block_snapshot = self.state.blocks[idx].clone();
                if let Err(message) = self.unlocks.verify_and_consume(
                    &block_snapshot,
                    &response,
                    now_mono,
                    trusted_utc,
                    &mut self.state.active_cooldowns,
                ) {
                    return AdminResponse::Error { message };
                }
                self.state.active_cooldowns.remove(&block_id);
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
            AdminRequest::UseBypassToken { block_id } => {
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
                if !self.state.blocks[idx].is_locked_at(trusted_utc) {
                    return AdminResponse::Error {
                        message: format!("block '{block_id}' is not currently locked"),
                    };
                }
                if self.state.bypass_tokens == 0 {
                    let msg = match self.state.next_bypass_token_in_secs(trusted_utc) {
                        Some(secs) => format!(
                            "no bypass token available (next token eligible in {secs}s via verified SNTP)"
                        ),
                        None => "no bypass token available (mints every 14 days via verified SNTP)"
                            .to_string(),
                    };
                    return AdminResponse::Error { message: msg };
                }

                // Invariant: persist token consumption atomically to state.json BEFORE releasing the lock.
                let prev_state = self.state.clone();
                if !self.state.consume_bypass_token() {
                    return AdminResponse::Error {
                        message: "no bypass token available".to_string(),
                    };
                }
                if self.state.last_bypass_token_mint_utc.is_none() {
                    self.state.last_bypass_token_mint_utc =
                        Some(self.state.last_sntp_verified_utc.unwrap_or(trusted_utc));
                }
                if let Err(message) = self.persist_or_rollback(
                    prev_state,
                    trusted_utc,
                    now_mono,
                    "failed to persist bypass token consumption",
                ) {
                    return AdminResponse::Error { message };
                }

                let consumed_state = self.state.clone();
                self.state.active_cooldowns.remove(&block_id);
                self.state.blocks[idx].mark_unlocked();
                if let Err(message) = self.persist_or_rollback(
                    consumed_state,
                    trusted_utc,
                    now_mono,
                    "token consumed, but failed to persist unlocked block state",
                ) {
                    return AdminResponse::Error { message };
                }
                self.broadcast_sync(trusted_utc);
                AdminResponse::Ok {
                    message: format!("used bypass token to unlock block '{block_id}'"),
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
                        self.state = prev_state;
                        return AdminResponse::Error { message };
                    }
                    format!("extended block '{block_id}' by {add_seconds}s")
                } else {
                    if duration_secs.is_some() {
                        match &block.lock_type {
                            LockType::Allowance { .. } => {
                                return AdminResponse::Error {
                                    message: "allowance blocks do not accept duration_secs override"
                                        .to_string(),
                                };
                            }
                            LockType::UntilDate { .. } => {
                                return AdminResponse::Error {
                                    message:
                                        "until_date blocks do not accept duration_secs override"
                                            .to_string(),
                                };
                            }
                            LockType::Schedule {
                                lock_end_utc: None, ..
                            } => {
                                return AdminResponse::Error {
                                    message: "ongoing schedule blocks do not accept duration_secs override"
                                        .to_string(),
                                };
                            }
                            _ => {}
                        }
                    }
                    if let LockType::UntilDate { lock_end_utc } = &block.lock_type {
                        if *lock_end_utc <= trusted_utc {
                            return AdminResponse::Error {
                                message:
                                    "target date is in the past; pick a future date before starting"
                                        .to_string(),
                            };
                        }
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
                        LockType::UntilDate { .. } => {}
                        LockType::Schedule { lock_end_utc, .. } => {
                            if let Some(secs) = duration_secs {
                                let clamped = secs.min(315_360_000);
                                if let Some(delta) = i64::try_from(clamped)
                                    .ok()
                                    .and_then(chrono::TimeDelta::try_seconds)
                                {
                                    *lock_end_utc = Some(
                                        trusted_utc
                                            .checked_add_signed(delta)
                                            .unwrap_or(trusted_utc),
                                    );
                                }
                            } else if let Some(end) = lock_end_utc {
                                if *end <= trusted_utc {
                                    *lock_end_utc = Some(trusted_utc + chrono::Duration::hours(24));
                                }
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
                    self.state.active_cooldowns.remove(&block_id);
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
                until_utc,
                name,
                domains,
                block_shorts,
                block_home_feed,
                block_search,
                block_live,
                block_pip,
                yt_channels,
                unlock_method,
                block_taskmgr,
                allow_zero_extend_when_locked,
            } => {
                if self.state.fail_closed_tamper {
                    return AdminResponse::Error {
                        message: "service is in fail-closed tamper state".to_string(),
                    };
                }
                if let Some(ref um) = unlock_method {
                    if let Err(message) = validate_unlock_method_bounds(um) {
                        return AdminResponse::Error { message };
                    }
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

                let (clean_yt_ids, clean_yt_handles) = match parse_yt_channels(&yt_channels) {
                    Ok(parsed) => parsed,
                    Err(message) => return AdminResponse::Error { message },
                };

                let want_search = block_search.unwrap_or(false);
                let want_live = block_live.unwrap_or(false);
                let has_explicit_targets = !clean_domains.is_empty()
                    || !clean_yt_ids.is_empty()
                    || !clean_yt_handles.is_empty()
                    || want_search
                    || want_live;
                let want_shorts = block_shorts.unwrap_or(!has_explicit_targets);
                let want_home = block_home_feed.unwrap_or(!has_explicit_targets);
                let want_taskmgr = block_taskmgr.unwrap_or(true);
                const QUICK_LOCK_ID: &str = "quick-lock";
                let prev_state = self.state.clone();
                let existing_idx = self
                    .state
                    .blocks
                    .iter()
                    .position(|b| b.id == QUICK_LOCK_ID);

                let is_active = existing_idx
                    .is_some_and(|idx| self.state.blocks[idx].is_locked_at(trusted_utc));

                let action_msg = if is_active {
                    let idx = existing_idx.unwrap();
                    let mut candidate = self.state.blocks[idx].clone();
                    let msg = if let Some(new_dt) = until_utc {
                        candidate.lock_type = LockType::UntilDate {
                            lock_end_utc: new_dt,
                        };
                        format!("extended quick lock until {}", new_dt.to_rfc3339())
                    } else {
                        if duration_secs == 0 && !allow_zero_extend_when_locked {
                            return AdminResponse::Error {
                                message: "duration_secs must be > 0".to_string(),
                            };
                        }
                        if duration_secs > 0 {
                            if let Err(message) =
                                extend_lock_duration(&mut candidate, duration_secs)
                            {
                                return AdminResponse::Error { message };
                            }
                            format!("extended quick lock by {duration_secs}s")
                        } else {
                            "updated active quick lock rules".to_string()
                        }
                    };
                    if let Some(um) = unlock_method {
                        candidate.unlock_method = um;
                    }
                    merge_quick_lock_rules(
                        &mut candidate.rule,
                        &clean_domains,
                        want_shorts,
                        want_home,
                        want_search,
                        want_live,
                        &clean_yt_ids,
                        &clean_yt_handles,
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
                    reconcile_cooldown_on_update(
                        &mut self.state.active_cooldowns,
                        QUICK_LOCK_ID,
                        Some(&self.state.blocks[idx]),
                        &candidate,
                        trusted_utc,
                    );
                    self.state.blocks[idx] = candidate;
                    msg
                } else {
                    let (lock_type, msg) = if let Some(dt) = until_utc {
                        if dt <= trusted_utc {
                            return AdminResponse::Error {
                                message: "until_utc must be in the future".to_string(),
                            };
                        }
                        (
                            LockType::UntilDate { lock_end_utc: dt },
                            format!("started quick lock until {}", dt.to_rfc3339()),
                        )
                    } else {
                        if duration_secs == 0 {
                            return AdminResponse::Error {
                                message: "duration_secs must be > 0".to_string(),
                            };
                        }
                        (
                            LockType::Timer {
                                remaining_monotonic_secs: duration_secs,
                            },
                            format!("started quick lock for {duration_secs}s"),
                        )
                    };
                    let profile = build_quick_lock_profile(
                        QUICK_LOCK_ID,
                        name,
                        lock_type,
                        clean_domains,
                        want_shorts,
                        want_home,
                        want_search,
                        want_live,
                        clean_yt_ids,
                        clean_yt_handles,
                        block_pip,
                        unlock_method,
                        want_taskmgr,
                    );
                    self.state.active_cooldowns.remove(QUICK_LOCK_ID);
                    if let Some(idx) = existing_idx {
                        self.state.blocks[idx] = profile;
                    } else {
                        self.state.blocks.push(profile);
                    }
                    msg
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
        LockType::UntilDate { lock_end_utc } => {
            let delta = i64::try_from(capped)
                .ok()
                .and_then(chrono::TimeDelta::try_seconds)
                .ok_or_else(|| "extension duration out of range".to_string())?;
            *lock_end_utc = lock_end_utc
                .checked_add_signed(delta)
                .ok_or_else(|| "until_date end timestamp overflow".to_string())?;
            Ok(())
        }
        LockType::Schedule { lock_end_utc, .. } => {
            let Some(end) = lock_end_utc else {
                return Err("ongoing schedule has no end date to extend".to_string());
            };
            let delta = i64::try_from(capped)
                .ok()
                .and_then(chrono::TimeDelta::try_seconds)
                .ok_or_else(|| "extension duration out of range".to_string())?;
            *end = end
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

#[allow(clippy::too_many_arguments)]
fn merge_quick_lock_rules(
    rule: &mut BlockRule,
    domains: &[String],
    want_shorts: bool,
    want_home: bool,
    want_search: bool,
    want_live: bool,
    yt_channel_ids: &[String],
    yt_handles: &[String],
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
    let wants_yt = want_shorts
        || want_home
        || want_search
        || want_live
        || !yt_channel_ids.is_empty()
        || !yt_handles.is_empty();
    if wants_yt {
        match &mut rule.youtube {
            None => {
                rule.youtube = Some(YoutubeRule {
                    mode: BlockMode::Blocklist,
                    channel_ids: yt_channel_ids.to_vec(),
                    handles: yt_handles.to_vec(),
                    block_home_feed: want_home,
                    block_shorts: want_shorts,
                    block_search: want_search,
                    block_embeds: false,
                    block_live: want_live,
                });
            }
            Some(yt) => {
                yt.block_shorts |= want_shorts;
                yt.block_home_feed |= want_home;
                yt.block_search |= want_search;
                yt.block_live |= want_live;
                if yt.mode == BlockMode::Blocklist {
                    for id in yt_channel_ids {
                        if !yt.channel_ids.iter().any(|existing| existing == id) {
                            yt.channel_ids.push(id.clone());
                        }
                    }
                    for h in yt_handles {
                        if !yt.handles.iter().any(|existing| existing.eq_ignore_ascii_case(h)) {
                            yt.handles.push(h.clone());
                        }
                    }
                }
            }
        }
    }
    rule.block_pip |= block_pip;
}

#[allow(clippy::too_many_arguments)]
fn build_quick_lock_profile(
    id: &str,
    name: Option<String>,
    lock_type: LockType,
    domains: Vec<String>,
    block_shorts: bool,
    block_home_feed: bool,
    block_search: bool,
    block_live: bool,
    yt_channel_ids: Vec<String>,
    yt_handles: Vec<String>,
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

    let has_yt = block_shorts
        || block_home_feed
        || block_search
        || block_live
        || !yt_channel_ids.is_empty()
        || !yt_handles.is_empty();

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
            youtube: has_yt.then_some(YoutubeRule {
                mode: BlockMode::Blocklist,
                channel_ids: yt_channel_ids,
                handles: yt_handles,
                block_home_feed,
                block_shorts,
                block_search,
                block_embeds: false,
                block_live,
            }),
            websites: (!domains.is_empty()).then_some(WebsiteRule {
                mode: BlockMode::Blocklist,
                domains,
            }),
            block_pip,
        },
        lock_type,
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
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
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
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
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

        struct TestClock {
            base_utc: DateTime<Utc>,
            mono_ms: AtomicU64,
        }
        impl ClockSource for TestClock {
            fn monotonic_ms(&self) -> u64 {
                self.mono_ms.load(Ordering::SeqCst)
            }
            fn wall_utc(&self) -> DateTime<Utc> {
                self.base_utc + chrono::Duration::milliseconds(self.monotonic_ms() as i64)
            }
            fn query_sntp(&self) -> Option<DateTime<Utc>> {
                None
            }
        }

        let dir = std::env::temp_dir().join(format!("deadbolt_unlock_test_{}", std::process::id()));
        let clock = TestClock {
            base_utc: Utc::now(),
            mono_ms: AtomicU64::new(10_000),
        };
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
                last_checkpoint_utc: clock.wall_utc(),
                last_checkpoint_monotonic_ms: 10_000,
                last_sntp_verified_utc: None,
                wall_clock_tampered: false,
                fail_closed_tamper: false,
                active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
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
        clock.mono_ms.store(11_000, Ordering::SeqCst);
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
        clock.mono_ms.store(13_500, Ordering::SeqCst);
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
        clock.mono_ms.store(18_500, Ordering::SeqCst); // +5s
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
        clock.mono_ms.store(24_000, Ordering::SeqCst); // +10.5s total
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
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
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
                until_utc: None,
                name: None,
                domains: vec!["reddit.com".into()],
                block_shorts: Some(true),
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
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
                until_utc: None,
                name: None,
                domains: vec!["https://news.ycombinator.com/".into()],
                block_shorts: Some(false), // must NOT weaken existing block_shorts=true
                block_home_feed: Some(true),
                block_search: None,
                block_live: None,
                block_pip: true,
                yt_channels: vec![],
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
                until_utc: None,
                name: None,
                domains: vec!["x.com".into()],
                block_shorts: Some(false),
                block_home_feed: Some(false),
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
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
                until_utc: None,
                name: None,
                domains: vec![],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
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

    #[test]
    fn persisted_cooldown_survives_restart_and_extends_on_hardening() {
        use chrono::TimeZone;
        use std::collections::BTreeMap;

        struct MutableClock {
            mono_ms: Mutex<u64>,
            wall_utc: Mutex<DateTime<Utc>>,
            sntp_utc: Mutex<Option<DateTime<Utc>>>,
        }
        impl ClockSource for MutableClock {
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

        let dir = std::env::temp_dir().join(format!("deadbolt_cd_persist_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let t0 = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 16, 10, 0, 0).unwrap();
        let clock = MutableClock {
            mono_ms: Mutex::new(10_000),
            wall_utc: Mutex::new(t0),
            sntp_utc: Mutex::new(None),
        };
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);
        let block = BlockProfile {
            id: "cd-block".into(),
            name: "Cooldown Until Date".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::UntilDate {
                lock_end_utc: t0 + chrono::Duration::days(7),
            },
            unlock_method: UnlockMethod::Cooldown { wait_secs: 3600 },
        };
        let state = PersistedState {
            rules_version: 1,
            blocks: vec![block],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: Some(t0),
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut svc_state = SharedServiceState {
            state,
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers: HashMap::new(),
            unlocks: UnlockCoordinator::default(),
        };

        // 1. Out-of-bounds Cooldown wait_secs rejected on UpsertBlock and StartQuickLock
        let bad_low = BlockProfile {
            id: "bad-low".into(),
            name: "Bad Low".into(),
            enabled: false,
            rule: BlockRule::default(),
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 60,
            },
            unlock_method: UnlockMethod::Cooldown { wait_secs: 4 },
        };
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::UpsertBlock { block: bad_low },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));
        let bad_high = BlockProfile {
            id: "bad-high".into(),
            name: "Bad High".into(),
            enabled: false,
            rule: BlockRule::default(),
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 60,
            },
            unlock_method: UnlockMethod::Cooldown {
                wait_secs: 2_592_001,
            },
        };
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::UpsertBlock { block: bad_high },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));
        assert!(matches!(
            svc_state.handle_admin_request(
                AdminRequest::StartQuickLock {
                    duration_secs: 600,
                    until_utc: None,
                    name: None,
                    domains: vec![],
                    block_shorts: None,
                    block_home_feed: None,
                    block_search: None,
                    block_live: None,
                    block_pip: false,
                    yt_channels: vec![],
                    unlock_method: Some(UnlockMethod::Cooldown { wait_secs: 2 }),
                    block_taskmgr: None,
                    allow_zero_extend_when_locked: false,
                },
                &clock,
                &mut tracker
            ),
            AdminResponse::Error { .. }
        ));

        // 2. Start cooldown (3600s) and verify active_cooldowns persisted immediately
        let chal1 = svc_state.handle_admin_request(
            AdminRequest::RequestUnlockChallenge {
                block_id: "cd-block".into(),
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(
            chal1,
            AdminResponse::UnlockChallenge {
                challenge: UnlockChallengeInfo::Cooldown {
                    wait_secs: 3600,
                    remaining_secs: 3600
                },
                ..
            }
        ));
        assert_eq!(
            svc_state.state.active_cooldowns.get("cd-block"),
            Some(&(t0 + chrono::Duration::seconds(3600)))
        );

        // 3. Simulate restart 20 minutes later using a fresh SharedServiceState + UnlockCoordinator
        let store2 = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);
        let mut loaded = match store2.load() {
            shared::schema::StateLoadOutcome::Loaded(s) => s,
            other => panic!("expected loaded state, got {other:?}"),
        };
        assert_eq!(
            loaded.active_cooldowns.get("cd-block"),
            Some(&(t0 + chrono::Duration::seconds(3600)))
        );
        *clock.mono_ms.lock().unwrap() = 3_000; // rebooted
        *clock.wall_utc.lock().unwrap() = t0 + chrono::Duration::minutes(20);
        let mut tracker2 = LockClockTracker::from_persisted(&clock, &mut loaded);
        let mut svc_state2 = SharedServiceState {
            state: loaded,
            store: store2,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers: HashMap::new(),
            unlocks: UnlockCoordinator::default(),
        };

        let chal2 = svc_state2.handle_admin_request(
            AdminRequest::RequestUnlockChallenge {
                block_id: "cd-block".into(),
            },
            &clock,
            &mut tracker2,
        );
        assert!(matches!(
            chal2,
            AdminResponse::UnlockChallenge {
                challenge: UnlockChallengeInfo::Cooldown {
                    wait_secs: 3600,
                    remaining_secs: 2400
                },
                ..
            }
        ));

        // 4. Hardening cooldown from 3600s to 7200s extends persisted deadline by +3600s
        let mut hardened = svc_state2.state.blocks[0].clone();
        hardened.unlock_method = UnlockMethod::Cooldown { wait_secs: 7200 };
        let upsert_resp = svc_state2.handle_admin_request(
            AdminRequest::UpsertBlock { block: hardened },
            &clock,
            &mut tracker2,
        );
        assert!(matches!(upsert_resp, AdminResponse::Ok { .. }));
        assert_eq!(
            svc_state2.state.active_cooldowns.get("cd-block"),
            Some(&(t0 + chrono::Duration::seconds(7200)))
        );
        let chal3 = svc_state2.handle_admin_request(
            AdminRequest::RequestUnlockChallenge {
                block_id: "cd-block".into(),
            },
            &clock,
            &mut tracker2,
        );
        assert!(matches!(
            chal3,
            AdminResponse::UnlockChallenge {
                challenge: UnlockChallengeInfo::Cooldown {
                    wait_secs: 7200,
                    remaining_secs: 6000
                },
                ..
            }
        ));

        // 5. Offline forward wall-clock jump without SNTP must NOT allow early cooldown unlock
        *clock.wall_utc.lock().unwrap() = t0 + chrono::Duration::seconds(7205);
        *clock.mono_ms.lock().unwrap() = 8_000;
        let premature_resp = svc_state2.handle_admin_request(
            AdminRequest::SubmitUnlockChallenge {
                block_id: "cd-block".into(),
                response: String::new(),
            },
            &clock,
            &mut tracker2,
        );
        assert!(matches!(premature_resp, AdminResponse::Error { .. }));
        assert!(svc_state2.state.wall_clock_tampered);
        assert!(svc_state2.state.active_cooldowns.contains_key("cd-block"));

        // 6. SNTP verifying time past new deadline clears tamper, unlocks, and removes active_cooldowns entry
        *clock.sntp_utc.lock().unwrap() = Some(t0 + chrono::Duration::seconds(7205));
        *clock.mono_ms.lock().unwrap() = 9_000;
        svc_state2.apply_clock_tick(&clock, &mut tracker2, true, &HashSet::new());
        let unlock_resp = svc_state2.handle_admin_request(
            AdminRequest::SubmitUnlockChallenge {
                block_id: "cd-block".into(),
                response: String::new(),
            },
            &clock,
            &mut tracker2,
        );
        assert!(matches!(unlock_resp, AdminResponse::Ok { .. }));
        assert!(!svc_state2.state.blocks[0].enabled);
        assert!(!svc_state2.state.active_cooldowns.contains_key("cd-block"));

        // 7. Upgrading a locked Cooldown block to Unbreakable removes its active_cooldowns entry
        let cd2 = BlockProfile {
            id: "cd-upgrade".into(),
            name: "Cooldown Upgrade".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 3600,
            },
            unlock_method: UnlockMethod::Cooldown { wait_secs: 600 },
        };
        assert!(matches!(
            svc_state2.handle_admin_request(
                AdminRequest::UpsertBlock { block: cd2.clone() },
                &clock,
                &mut tracker2,
            ),
            AdminResponse::Ok { .. }
        ));
        assert!(matches!(
            svc_state2.handle_admin_request(
                AdminRequest::RequestUnlockChallenge {
                    block_id: "cd-upgrade".into()
                },
                &clock,
                &mut tracker2,
            ),
            AdminResponse::UnlockChallenge { .. }
        ));
        assert!(svc_state2.state.active_cooldowns.contains_key("cd-upgrade"));

        let mut cd2_unbreakable = cd2;
        cd2_unbreakable.unlock_method = UnlockMethod::Unbreakable;
        assert!(matches!(
            svc_state2.handle_admin_request(
                AdminRequest::UpsertBlock {
                    block: cd2_unbreakable
                },
                &clock,
                &mut tracker2,
            ),
            AdminResponse::Ok { .. }
        ));
        assert!(!svc_state2.state.active_cooldowns.contains_key("cd-upgrade"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_lock_until_date_and_mode_consistency() {
        use chrono::TimeZone;
        use std::collections::BTreeMap;

        struct MutableClock {
            mono_ms: Mutex<u64>,
            wall_utc: Mutex<DateTime<Utc>>,
            sntp_utc: Mutex<Option<DateTime<Utc>>>,
        }
        impl ClockSource for MutableClock {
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

        let dir = std::env::temp_dir().join(format!("deadbolt_ql_until_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let t0 = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 16, 10, 0, 0).unwrap();
        let clock = MutableClock {
            mono_ms: Mutex::new(10_000),
            wall_utc: Mutex::new(t0),
            sntp_utc: Mutex::new(None),
        };
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);
        let state = PersistedState {
            rules_version: 1,
            blocks: vec![],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: Some(t0),
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut svc_state = SharedServiceState {
            state,
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers: HashMap::new(),
            unlocks: UnlockCoordinator::default(),
        };

        // 1. Past until_utc rejected
        let past_ql = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                until_utc: Some(t0 - chrono::Duration::minutes(5)),
                name: None,
                domains: vec![],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(past_ql, AdminResponse::Error { .. }));

        // 2. StartQuickLock with until_utc: Some(t0 + 48h) creates UntilDate with search/live/yt_channels
        let target_48h = t0 + chrono::Duration::hours(48);
        let ql_until = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                until_utc: Some(target_48h),
                name: Some("Focus Until".into()),
                domains: vec![],
                block_shorts: Some(false),
                block_home_feed: Some(false),
                block_search: Some(true),
                block_live: Some(true),
                block_pip: false,
                yt_channels: vec![
                    "UC1234567890123456789012".into(),
                    "@distracting".into(),
                ],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ql_until, AdminResponse::Ok { .. }));
        let ql = svc_state
            .state
            .blocks
            .iter()
            .find(|b| b.id == "quick-lock")
            .unwrap();
        assert_eq!(
            ql.lock_type,
            LockType::UntilDate {
                lock_end_utc: target_48h
            }
        );
        let yt = ql.rule.youtube.as_ref().unwrap();
        assert!(yt.block_search);
        assert!(yt.block_live);
        assert!(!yt.block_shorts);
        assert_eq!(yt.channel_ids, vec!["UC1234567890123456789012"]);
        assert_eq!(yt.handles, vec!["@distracting"]);

        // 3. Subsequent StartQuickLock with duration_secs: 900, until_utc: None extends lock_end_utc by +900s
        let ql_ext = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 900,
                until_utc: None,
                name: None,
                domains: vec!["reddit.com".into()],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: true,
                yt_channels: vec![],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ql_ext, AdminResponse::Ok { .. }));
        let ql_after_ext = svc_state
            .state
            .blocks
            .iter()
            .find(|b| b.id == "quick-lock")
            .unwrap();
        assert_eq!(
            ql_after_ext.lock_type,
            LockType::UntilDate {
                lock_end_utc: target_48h + chrono::Duration::seconds(900)
            }
        );
        assert_eq!(
            ql_after_ext.rule.websites.as_ref().unwrap().domains,
            vec!["reddit.com"]
        );

        // 4. Subsequent StartQuickLock with earlier until_utc is rejected
        let ql_shorten = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                until_utc: Some(target_48h),
                name: None,
                domains: vec![],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ql_shorten, AdminResponse::Error { .. }));

        // 5. Expire UntilDate via SNTP, start Timer quick-lock, then sending until_utc: Some fails with LockTypeChanged
        let after_expiry = target_48h + chrono::Duration::hours(1);
        *clock.sntp_utc.lock().unwrap() = Some(after_expiry);
        *clock.wall_utc.lock().unwrap() = after_expiry;
        *clock.mono_ms.lock().unwrap() = 15_000;
        svc_state.apply_clock_tick(&clock, &mut tracker, true, &HashSet::new());

        let ql_timer = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 600,
                until_utc: None,
                name: None,
                domains: vec![],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ql_timer, AdminResponse::Ok { .. }));

        let ql_mismatch = svc_state.handle_admin_request(
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                until_utc: Some(after_expiry + chrono::Duration::hours(2)),
                name: None,
                domains: vec![],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(
            ql_mismatch,
            AdminResponse::Error { ref message } if message.contains("cannot change lock_type")
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_block_rejects_past_until_date_and_duration_override() {
        use chrono::TimeZone;
        use std::collections::BTreeMap;

        struct FixedUtcClock(DateTime<Utc>);
        impl ClockSource for FixedUtcClock {
            fn monotonic_ms(&self) -> u64 {
                10_000
            }
            fn wall_utc(&self) -> DateTime<Utc> {
                self.0
            }
            fn query_sntp(&self) -> Option<DateTime<Utc>> {
                None
            }
        }

        let dir = std::env::temp_dir().join(format!("deadbolt_sb_until_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let t0 = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 16, 10, 0, 0).unwrap();
        let clock = FixedUtcClock(t0);
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);
        let blocks = vec![
            BlockProfile {
                id: "until-past".into(),
                name: "Past Date".into(),
                enabled: false,
                rule: BlockRule::default(),
                lock_type: LockType::UntilDate {
                    lock_end_utc: t0 - chrono::Duration::hours(1),
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "until-future".into(),
                name: "Future Date".into(),
                enabled: false,
                rule: BlockRule::default(),
                lock_type: LockType::UntilDate {
                    lock_end_utc: t0 + chrono::Duration::hours(2),
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "sched-ongoing".into(),
                name: "Ongoing Schedule".into(),
                enabled: false,
                rule: BlockRule::default(),
                lock_type: LockType::Schedule {
                    windows: vec![],
                    lock_end_utc: None,
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
        ];
        let state = PersistedState {
            rules_version: 1,
            blocks,
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: Some(t0),
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: None,
        };
        let mut tracker = LockClockTracker::new(&clock);
        let mut svc_state = SharedServiceState {
            state,
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers: HashMap::new(),
            unlocks: UnlockCoordinator::default(),
        };

        // 1. StartBlock with past UntilDate fails
        let past_resp = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "until-past".into(),
                duration_secs: None,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(past_resp, AdminResponse::Error { .. }));
        assert!(!svc_state.state.blocks[0].enabled);

        // 2. StartBlock with duration_secs: Some(60) on UntilDate fails
        let override_resp = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "until-future".into(),
                duration_secs: Some(60),
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(override_resp, AdminResponse::Error { .. }));
        assert!(!svc_state.state.blocks[1].enabled);

        // 3. StartBlock with duration_secs: None on future UntilDate succeeds and ExtendBlock advances it
        let ok_resp = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "until-future".into(),
                duration_secs: None,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ok_resp, AdminResponse::Ok { .. }));
        assert!(svc_state.state.blocks[1].enabled);

        let ext_resp = svc_state.handle_admin_request(
            AdminRequest::ExtendBlock {
                block_id: "until-future".into(),
                add_seconds: 600,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ext_resp, AdminResponse::Ok { .. }));
        assert_eq!(
            svc_state.state.blocks[1].lock_type,
            LockType::UntilDate {
                lock_end_utc: t0 + chrono::Duration::hours(2) + chrono::Duration::seconds(600)
            }
        );

        // 4. Ongoing Schedule rejects duration_secs override, starts cleanly with None, and rejects ExtendBlock
        let ongoing_override = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "sched-ongoing".into(),
                duration_secs: Some(60),
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ongoing_override, AdminResponse::Error { .. }));
        let ongoing_start = svc_state.handle_admin_request(
            AdminRequest::StartBlock {
                block_id: "sched-ongoing".into(),
                duration_secs: None,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ongoing_start, AdminResponse::Ok { .. }));
        assert_eq!(
            svc_state.state.blocks[2].lock_type,
            LockType::Schedule {
                windows: vec![],
                lock_end_utc: None,
            }
        );
        let ongoing_ext = svc_state.handle_admin_request(
            AdminRequest::ExtendBlock {
                block_id: "sched-ongoing".into(),
                add_seconds: 600,
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(ongoing_ext, AdminResponse::Error { .. }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn use_bypass_token_unlocks_unbreakable_and_persists_consumption() {
        struct FixedUtcClock(DateTime<Utc>);
        impl ClockSource for FixedUtcClock {
            fn monotonic_ms(&self) -> u64 {
                10_000
            }
            fn wall_utc(&self) -> DateTime<Utc> {
                self.0
            }
            fn query_sntp(&self) -> Option<DateTime<Utc>> {
                None
            }
        }

        let dir = std::env::temp_dir().join(format!("deadbolt_bypass_tok_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t0 = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 16, 10, 0, 0).unwrap();
        let clock = FixedUtcClock(t0);
        let store = StateStore::new(dir.join("state.json"), dir.join("key.dpapi"), MockProtector);

        let block = BlockProfile {
            id: "hard-lock".into(),
            name: "Hard Lock".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 3600,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };
        let state = PersistedState {
            rules_version: 1,
            blocks: vec![block],
            last_checkpoint_utc: t0,
            last_checkpoint_monotonic_ms: 10_000,
            last_sntp_verified_utc: Some(t0),
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: 1,
            last_bypass_token_mint_utc: Some(t0),
        };
        store.save(&state).unwrap();
        let mut tracker = LockClockTracker::new(&clock);
        let mut svc_state = SharedServiceState {
            state,
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers: HashMap::new(),
            unlocks: UnlockCoordinator::default(),
        };

        // Spending token unlocks the unbreakable lock and drops balance to 0
        let resp = svc_state.handle_admin_request(
            AdminRequest::UseBypassToken {
                block_id: "hard-lock".into(),
            },
            &clock,
            &mut tracker,
        );
        match resp {
            AdminResponse::Ok { status, .. } => {
                assert!(!status.locked);
                assert_eq!(status.bypass_tokens, 0);
                assert!(status.next_bypass_token_in_secs.is_some());
            }
            other => panic!("expected Ok, got {other:?}"),
        }

        // Re-lock and confirm a second spend is rejected while token balance is 0
        svc_state.state.blocks[0].enabled = true;
        svc_state.state.blocks[0].lock_type = LockType::Timer {
            remaining_monotonic_secs: 3600,
        };
        let rejected = svc_state.handle_admin_request(
            AdminRequest::UseBypassToken {
                block_id: "hard-lock".into(),
            },
            &clock,
            &mut tracker,
        );
        assert!(matches!(rejected, AdminResponse::Error { .. }));

        // Persisted state.json reflects 0 tokens remaining
        match svc_state.store.load() {
            shared::schema::StateLoadOutcome::Loaded(loaded) => {
                assert_eq!(loaded.bypass_tokens, 0);
            }
            other => panic!("expected Loaded, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
