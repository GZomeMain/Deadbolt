use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use shared::pipe::WinPipeStream;
use shared::protocol::{
    read_frame, write_frame, ActivityLogEntry, AdminRequest, AdminResponse, ServiceStatus,
    UnlockChallengeInfo,
};
use shared::schema::{BlockProfile, LockType, UnlockMethod};
use shared::PIPE_ADMIN;

use super::WakeupFn;

const VISIBLE_ACTIVE_POLL: Duration = Duration::from_secs(1);
const VISIBLE_IDLE_POLL: Duration = Duration::from_secs(4);
const HIDDEN_LOCKED_IMMINENT_POLL: Duration = Duration::from_secs(1);
const HIDDEN_LOCKED_POLL: Duration = Duration::from_secs(5);
const HIDDEN_IDLE_POLL: Duration = Duration::from_secs(20);
const IMMINENT_TRANSITION_SECS: u64 = 10;

#[derive(Debug)]
pub enum IpcCommand {
    Refresh,
    NudgePoll,
    FetchActivityLog(usize),
    StartBlock {
        block_id: String,
        duration_secs: Option<u64>,
    },
    UpsertBlock(Box<BlockProfile>),
    DeleteBlock(String),
    ExtendBlock { block_id: String, add_seconds: u64 },
    StartQuickLock {
        duration_secs: u64,
        until_utc: Option<DateTime<Utc>>,
        name: Option<String>,
        domains: Vec<String>,
        block_shorts: Option<bool>,
        block_home_feed: Option<bool>,
        block_pip: bool,
        unlock_method: Option<UnlockMethod>,
        block_taskmgr: Option<bool>,
    },
    RequestUnlockChallenge(String),
    SubmitUnlockChallenge { block_id: String, response: String },
    UseBypassToken(String),
}

#[derive(Debug)]
pub enum IpcEvent {
    Status(Result<ServiceStatus, String>),
    ActivityLog(Result<Vec<ActivityLogEntry>, String>),
    CommandResult(Result<(String, ServiceStatus), String>),
    UnlockChallenge {
        block_id: String,
        result: Result<UnlockChallengeInfo, String>,
    },
    UnlockSubmitted {
        block_id: String,
        result: Result<(String, ServiceStatus), String>,
    },
}

#[derive(Debug)]
struct IpcPollState {
    visible: AtomicBool,
    locked: AtomicBool,
    imminent_transition: AtomicBool,
    cooldown_active: AtomicBool,
}

impl IpcPollState {
    fn new(visible: bool) -> Self {
        Self {
            visible: AtomicBool::new(visible),
            locked: AtomicBool::new(false),
            imminent_transition: AtomicBool::new(false),
            cooldown_active: AtomicBool::new(false),
        }
    }

    fn current_interval(&self) -> Duration {
        compute_poll_interval(
            self.visible.load(Ordering::Acquire),
            self.locked.load(Ordering::Acquire),
            self.imminent_transition.load(Ordering::Acquire),
            self.cooldown_active.load(Ordering::Acquire),
        )
    }

    fn record_status(&self, status: &ServiceStatus) {
        let (locked, imminent) = status_poll_flags(status, Utc::now());
        self.locked.store(locked, Ordering::Release);
        self.imminent_transition.store(imminent, Ordering::Release);
    }

    fn record_error(&self) {
        self.locked.store(false, Ordering::Release);
        self.imminent_transition.store(false, Ordering::Release);
    }
}

/// Computes the adaptive `GetStatus` Named Pipe polling interval from window visibility,
/// active lock state, imminent transitions (<= 10s), and active cooldown modal state.
pub fn compute_poll_interval(
    visible: bool,
    locked: bool,
    imminent_transition: bool,
    cooldown_active: bool,
) -> Duration {
    if visible {
        if locked || cooldown_active {
            VISIBLE_ACTIVE_POLL
        } else {
            VISIBLE_IDLE_POLL
        }
    } else if locked {
        if imminent_transition {
            HIDDEN_LOCKED_IMMINENT_POLL
        } else {
            HIDDEN_LOCKED_POLL
        }
    } else {
        HIDDEN_IDLE_POLL
    }
}

/// Returns `(locked, imminent_transition)` for `status` at `now_utc`.
/// `imminent_transition` is `true` if any active lock expiry or Routine phase switch
/// is within 10 seconds so hidden tray alerts/sounds stay timely.
pub fn status_poll_flags(status: &ServiceStatus, now_utc: DateTime<Utc>) -> (bool, bool) {
    let mut any_locked = status.locked || status.fail_closed_tamper;
    let mut imminent = status.effective_rule.remaining_monotonic_secs > 0
        && status.effective_rule.remaining_monotonic_secs <= IMMINENT_TRANSITION_SECS;

    for block in &status.blocks {
        if !block.is_locked_at(now_utc) {
            continue;
        }
        any_locked = true;
        let block_imminent = match &block.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => *remaining_monotonic_secs <= IMMINENT_TRANSITION_SECS,
            LockType::UntilDate { lock_end_utc } => {
                let rem = (*lock_end_utc - now_utc).num_seconds();
                (0..=IMMINENT_TRANSITION_SECS as i64).contains(&rem)
            }
            LockType::Schedule { lock_end_utc, .. } => lock_end_utc.is_some_and(|end| {
                let rem = (end - now_utc).num_seconds();
                (0..=IMMINENT_TRANSITION_SECS as i64).contains(&rem)
            }),
            LockType::Allowance {
                daily_budget_secs,
                used_today_secs,
                ..
            } => {
                *used_today_secs < *daily_budget_secs
                    && daily_budget_secs.saturating_sub(*used_today_secs)
                        <= IMMINENT_TRANSITION_SECS
            }
            LockType::Routine {
                phase_remaining_secs,
                ..
            } => *phase_remaining_secs <= IMMINENT_TRANSITION_SECS,
        };
        if block_imminent {
            imminent = true;
            break;
        }
    }

    (any_locked, imminent)
}

pub struct AdminIpcClient {
    cmd_tx: Sender<IpcCommand>,
    evt_rx: Receiver<IpcEvent>,
    poll_state: Arc<IpcPollState>,
}

impl AdminIpcClient {
    pub fn spawn(wakeup: WakeupFn, initial_visible: bool) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<IpcCommand>();
        let (evt_tx, evt_rx) = mpsc::channel::<IpcEvent>();
        let poll_state = Arc::new(IpcPollState::new(initial_visible));
        let poll_state_thread = Arc::clone(&poll_state);

        std::thread::spawn(move || {
            let mut last_poll = std::time::Instant::now() - HIDDEN_IDLE_POLL;
            loop {
                let interval = poll_state_thread.current_interval();
                let wait = interval.saturating_sub(last_poll.elapsed());
                match cmd_rx.recv_timeout(wait) {
                    Ok(cmd) => {
                        let evt = match cmd {
                            IpcCommand::NudgePoll => continue,
                            IpcCommand::Refresh => {
                                last_poll = std::time::Instant::now();
                                let res = query_status();
                                match &res {
                                    Ok(st) => poll_state_thread.record_status(st),
                                    Err(_) => poll_state_thread.record_error(),
                                }
                                IpcEvent::Status(res)
                            }
                            IpcCommand::FetchActivityLog(limit) => {
                                IpcEvent::ActivityLog(fetch_activity_log(limit))
                            }
                            IpcCommand::StartBlock {
                                block_id,
                                duration_secs,
                            } => {
                                let res = send_action(AdminRequest::StartBlock {
                                    block_id,
                                    duration_secs,
                                });
                                if let Ok((_, st)) = &res {
                                    poll_state_thread.record_status(st);
                                }
                                IpcEvent::CommandResult(res)
                            }
                            IpcCommand::UpsertBlock(block) => {
                                let res = send_action(AdminRequest::UpsertBlock { block: *block });
                                if let Ok((_, st)) = &res {
                                    poll_state_thread.record_status(st);
                                }
                                IpcEvent::CommandResult(res)
                            }
                            IpcCommand::DeleteBlock(block_id) => {
                                let res = send_action(AdminRequest::DeleteBlock { block_id });
                                if let Ok((_, st)) = &res {
                                    poll_state_thread.record_status(st);
                                }
                                IpcEvent::CommandResult(res)
                            }
                            IpcCommand::ExtendBlock {
                                block_id,
                                add_seconds,
                            } => {
                                let res = send_action(AdminRequest::ExtendBlock {
                                    block_id,
                                    add_seconds,
                                });
                                if let Ok((_, st)) = &res {
                                    poll_state_thread.record_status(st);
                                }
                                IpcEvent::CommandResult(res)
                            }
                            IpcCommand::StartQuickLock {
                                duration_secs,
                                until_utc,
                                name,
                                domains,
                                block_shorts,
                                block_home_feed,
                                block_pip,
                                unlock_method,
                                block_taskmgr,
                            } => {
                                let res = send_action(AdminRequest::StartQuickLock {
                                    duration_secs,
                                    until_utc,
                                    name,
                                    domains,
                                    block_shorts,
                                    block_home_feed,
                                    block_search: None,
                                    block_live: None,
                                    block_pip,
                                    yt_channels: Vec::new(),
                                    unlock_method,
                                    block_taskmgr,
                                    allow_zero_extend_when_locked: false,
                                });
                                if let Ok((_, st)) = &res {
                                    poll_state_thread.record_status(st);
                                }
                                IpcEvent::CommandResult(res)
                            }
                            IpcCommand::RequestUnlockChallenge(block_id) => {
                                let res = request_unlock_challenge(&block_id);
                                IpcEvent::UnlockChallenge {
                                    block_id,
                                    result: res,
                                }
                            }
                            IpcCommand::SubmitUnlockChallenge { block_id, response } => {
                                let res = send_action(AdminRequest::SubmitUnlockChallenge {
                                    block_id: block_id.clone(),
                                    response,
                                });
                                if let Ok((_, st)) = &res {
                                    poll_state_thread.record_status(st);
                                }
                                IpcEvent::UnlockSubmitted {
                                    block_id,
                                    result: res,
                                }
                            }
                            IpcCommand::UseBypassToken(block_id) => {
                                let res = send_action(AdminRequest::UseBypassToken {
                                    block_id: block_id.clone(),
                                });
                                if let Ok((_, st)) = &res {
                                    poll_state_thread.record_status(st);
                                }
                                IpcEvent::UnlockSubmitted {
                                    block_id,
                                    result: res,
                                }
                            }
                        };
                        if evt_tx.send(evt).is_err() {
                            break;
                        }
                        wakeup();
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let interval = poll_state_thread.current_interval();
                        if last_poll.elapsed() >= interval {
                            last_poll = std::time::Instant::now();
                            let res = query_status();
                            match &res {
                                Ok(st) => poll_state_thread.record_status(st),
                                Err(_) => poll_state_thread.record_error(),
                            }
                            if evt_tx.send(IpcEvent::Status(res)).is_err() {
                                break;
                            }
                            wakeup();
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        Self {
            cmd_tx,
            evt_rx,
            poll_state,
        }
    }

    pub fn set_visible(&self, visible: bool) {
        let prev = self.poll_state.visible.swap(visible, Ordering::AcqRel);
        if prev != visible {
            if visible {
                self.send(IpcCommand::Refresh);
            } else {
                self.send(IpcCommand::NudgePoll);
            }
        }
    }

    pub fn set_cooldown_active(&self, active: bool) {
        let prev = self
            .poll_state
            .cooldown_active
            .swap(active, Ordering::AcqRel);
        if !prev && active {
            self.send(IpcCommand::NudgePoll);
        }
    }

    pub fn send(&self, cmd: IpcCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn drain_events(&self) -> Vec<IpcEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.evt_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

fn send_raw(req: &AdminRequest) -> Result<AdminResponse, String> {
    let mut stream = WinPipeStream::connect_client(PIPE_ADMIN)
        .map_err(|e| format!("BlockerSvc offline ({e})"))?;
    write_frame(&mut stream, req).map_err(|e| format!("pipe write failed: {e}"))?;
    read_frame(&mut stream).map_err(|e| format!("pipe read failed: {e}"))
}

fn query_status() -> Result<ServiceStatus, String> {
    match send_raw(&AdminRequest::GetStatus)? {
        AdminResponse::Status { status } | AdminResponse::Ok { status, .. } => Ok(status),
        AdminResponse::UnlockChallenge { .. } | AdminResponse::ActivityLog { .. } => {
            Err("unexpected response".to_string())
        }
        AdminResponse::Error { message } => Err(message),
    }
}

fn fetch_activity_log(limit: usize) -> Result<Vec<ActivityLogEntry>, String> {
    match send_raw(&AdminRequest::GetActivityLog { limit })? {
        AdminResponse::ActivityLog { entries } => Ok(entries),
        AdminResponse::Error { message } => Err(message),
        _ => Err("unexpected response to activity log request".to_string()),
    }
}

fn request_unlock_challenge(block_id: &str) -> Result<UnlockChallengeInfo, String> {
    match send_raw(&AdminRequest::RequestUnlockChallenge {
        block_id: block_id.to_string(),
    })? {
        AdminResponse::UnlockChallenge { challenge, .. } => Ok(challenge),
        AdminResponse::Error { message } => Err(message),
        _ => Err("unexpected response to unlock challenge request".to_string()),
    }
}

/// Synchronously flushes active lock timers & state to disk before launching an installer.
pub fn checkpoint_state_blocking() -> Result<(), String> {
    send_action(AdminRequest::CheckpointState).map(|_| ())
}

fn send_action(req: AdminRequest) -> Result<(String, ServiceStatus), String> {
    match send_raw(&req)? {
        AdminResponse::Ok { message, status } => Ok((message, status)),
        AdminResponse::Status { status } => Ok(("ok".to_string(), status)),
        AdminResponse::UnlockChallenge { .. } | AdminResponse::ActivityLog { .. } => {
            Err("unexpected response".to_string())
        }
        AdminResponse::Error { message } => Err(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::schema::{BlockRule, EffectiveRule};

    fn empty_status(locked: bool) -> ServiceStatus {
        ServiceStatus {
            rules_version: 1,
            locked,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            blocks: vec![],
            effective_rule: EffectiveRule::default(),
            browser_heartbeats: vec![],
            bypass_tokens: 1,
            next_bypass_token_in_secs: None,
        }
    }

    fn mk_block(id: &str, enabled: bool, lock_type: LockType) -> BlockProfile {
        BlockProfile {
            id: id.into(),
            name: id.into(),
            enabled,
            rule: BlockRule::default(),
            lock_type,
            unlock_method: UnlockMethod::Unbreakable,
        }
    }

    #[test]
    fn adaptive_poll_intervals_match_visibility_and_lock_state() {
        assert_eq!(
            compute_poll_interval(true, true, false, false),
            Duration::from_secs(1)
        );
        assert_eq!(
            compute_poll_interval(true, false, false, true),
            Duration::from_secs(1)
        );
        assert_eq!(
            compute_poll_interval(true, false, false, false),
            Duration::from_secs(4)
        );
        assert_eq!(
            compute_poll_interval(false, true, false, false),
            Duration::from_secs(5)
        );
        assert_eq!(
            compute_poll_interval(false, true, true, false),
            Duration::from_secs(1)
        );
        assert_eq!(
            compute_poll_interval(false, false, false, false),
            Duration::from_secs(20)
        );
    }

    #[test]
    fn status_poll_flags_detect_imminent_lock_and_routine_transitions() {
        let now = Utc::now();
        let mut st = empty_status(true);
        st.blocks = vec![
            mk_block(
                "disabled-soon",
                false,
                LockType::Timer {
                    remaining_monotonic_secs: 3,
                },
            ),
            mk_block(
                "long-timer",
                true,
                LockType::Timer {
                    remaining_monotonic_secs: 120,
                },
            ),
        ];
        assert_eq!(status_poll_flags(&st, now), (true, false));

        st.blocks.push(mk_block(
            "routine-soon",
            true,
            LockType::Routine {
                work_secs: 1500,
                break_secs: 300,
                remaining_cycles: 2,
                in_break: false,
                phase_remaining_secs: 8,
            },
        ));
        assert_eq!(status_poll_flags(&st, now), (true, true));

        let mut sched = empty_status(true);
        sched.blocks = vec![mk_block(
            "sched-soon",
            true,
            LockType::Schedule {
                windows: vec![],
                lock_end_utc: Some(now + chrono::Duration::seconds(9)),
            },
        )];
        assert_eq!(status_poll_flags(&sched, now), (true, true));

        let mut until_st = empty_status(true);
        until_st.blocks = vec![mk_block(
            "until-soon",
            true,
            LockType::UntilDate {
                lock_end_utc: now + chrono::Duration::seconds(5),
            },
        )];
        assert_eq!(status_poll_flags(&until_st, now), (true, true));

        let mut ongoing_st = empty_status(true);
        ongoing_st.blocks = vec![mk_block(
            "sched-ongoing",
            true,
            LockType::Schedule {
                windows: vec![],
                lock_end_utc: None,
            },
        )];
        assert_eq!(status_poll_flags(&ongoing_st, now), (true, false));
    }
}
