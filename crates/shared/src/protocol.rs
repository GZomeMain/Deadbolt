use std::io::{self, Read, Write};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::schema::{format_target_summary, BlockProfile, EffectiveRule, LockType, UnlockMethod};

const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockKind {
    Timer,
    UntilDate,
    Schedule,
    Allowance,
    Routine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutinePhase {
    Work,
    Break,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnlockKind {
    Unbreakable,
    RandomText,
    Passcode,
    Cooldown,
}

impl Default for UnlockKind {
    fn default() -> Self {
        Self::Unbreakable
    }
}

impl From<&UnlockMethod> for UnlockKind {
    fn from(um: &UnlockMethod) -> Self {
        match um {
            UnlockMethod::Unbreakable => Self::Unbreakable,
            UnlockMethod::RandomText { .. } => Self::RandomText,
            UnlockMethod::Passcode { .. } => Self::Passcode,
            UnlockMethod::Cooldown { .. } => Self::Cooldown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityLogEntry {
    pub timestamp: String,
    pub action: String,
    pub pid: u32,
    pub exe: String,
    pub cmdline: String,
    pub title: Option<String>,
    pub reason: String,
}

/// Compact summary of a saved `BlockProfile` sent to the browser extension in `sync` payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockProfileSummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub lock_type: LockKind,
    pub locked: bool,
    #[serde(default)]
    pub actively_blocking: bool,
    pub remaining_secs: u64,
    #[serde(default)]
    pub unlock_kind: UnlockKind,
    #[serde(default)]
    pub target_summary: String,
    #[serde(default)]
    pub can_extend: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_end_utc: Option<DateTime<Utc>>,
    #[serde(default)]
    pub is_ongoing_schedule: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance_remaining_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance_daily_budget_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_phase: Option<RoutinePhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_remaining_cycles: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_phase_remaining_secs: Option<u64>,
}

impl BlockProfileSummary {
    /// Builds a `BlockProfileSummary` for `profile` evaluated at `now_utc`.
    pub fn from_profile(profile: &BlockProfile, now_utc: DateTime<Utc>) -> Self {
        let locked = profile.is_locked_at(now_utc);
        let actively_blocking = profile.is_actively_blocking(now_utc);
        let remaining_secs = profile.display_remaining_secs(now_utc);
        let unlock_kind = UnlockKind::from(&profile.unlock_method);
        let target_summary = format_target_summary(&profile.rule);
        let can_extend = !matches!(
            profile.lock_type,
            LockType::Allowance { .. } | LockType::Schedule { lock_end_utc: None, .. }
        );
        let mut lock_end_utc = None;
        let mut is_ongoing_schedule = false;
        let mut allowance_remaining_secs = None;
        let mut allowance_daily_budget_secs = None;
        let mut routine_phase = None;
        let mut routine_remaining_cycles = None;
        let mut routine_phase_remaining_secs = None;

        let lock_type = match &profile.lock_type {
            LockType::Timer { .. } => LockKind::Timer,
            LockType::UntilDate { lock_end_utc: end } => {
                lock_end_utc = Some(*end);
                LockKind::UntilDate
            }
            LockType::Schedule {
                lock_end_utc: end, ..
            } => {
                lock_end_utc = *end;
                is_ongoing_schedule = end.is_none();
                LockKind::Schedule
            }
            LockType::Allowance {
                daily_budget_secs,
                used_today_secs,
                ..
            } => {
                allowance_remaining_secs =
                    Some(daily_budget_secs.saturating_sub(*used_today_secs));
                allowance_daily_budget_secs = Some(*daily_budget_secs);
                LockKind::Allowance
            }
            LockType::Routine {
                remaining_cycles,
                in_break,
                phase_remaining_secs,
                ..
            } => {
                if locked {
                    routine_phase = Some(if *in_break {
                        RoutinePhase::Break
                    } else {
                        RoutinePhase::Work
                    });
                }
                routine_remaining_cycles = Some(*remaining_cycles);
                routine_phase_remaining_secs = Some(*phase_remaining_secs);
                LockKind::Routine
            }
        };

        Self {
            id: profile.id.clone(),
            name: profile.name.clone(),
            enabled: profile.enabled,
            lock_type,
            locked,
            actively_blocking,
            remaining_secs,
            unlock_kind,
            target_summary,
            can_extend,
            lock_end_utc,
            is_ongoing_schedule,
            allowance_remaining_secs,
            allowance_daily_budget_secs,
            routine_phase,
            routine_remaining_cycles,
            routine_phase_remaining_secs,
        }
    }
}

/// Messages sent from `blocker-svc` -> `blocker-nmh` -> browser extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HbServerMessage {
    Ping {
        nonce: String,
        rules_version: u64,
    },
    Sync {
        rules_version: u64,
        rules: Option<EffectiveRule>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_secret: Option<String>,
        #[serde(default)]
        profiles: Vec<BlockProfileSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowance_remaining_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routine_phase: Option<RoutinePhase>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routine_phase_remaining_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routine_remaining_cycles: Option<u32>,
    },
    CommandResult {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        action: String,
        ok: bool,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rules_version: Option<u64>,
    },
}

/// Constructs an enriched `HbServerMessage::Sync` payload from current `blocks` and `effective_rule`.
pub fn build_sync_message(
    rules_version: u64,
    rules: Option<EffectiveRule>,
    blocks: &[BlockProfile],
    now_utc: DateTime<Utc>,
    session_secret: Option<String>,
) -> HbServerMessage {
    let profiles: Vec<BlockProfileSummary> = blocks
        .iter()
        .map(|b| BlockProfileSummary::from_profile(b, now_utc))
        .collect();

    let allowance_remaining_secs = profiles
        .iter()
        .filter(|p| p.locked && p.lock_type == LockKind::Allowance)
        .filter_map(|p| p.allowance_remaining_secs)
        .min();

    let active_routine = profiles
        .iter()
        .find(|p| p.locked && p.lock_type == LockKind::Routine);

    HbServerMessage::Sync {
        rules_version,
        rules,
        session_secret,
        allowance_remaining_secs,
        routine_phase: active_routine.and_then(|r| r.routine_phase),
        routine_phase_remaining_secs: active_routine.and_then(|r| r.routine_phase_remaining_secs),
        routine_remaining_cycles: active_routine.and_then(|r| r.routine_remaining_cycles),
        profiles,
    }
}

/// Builds an enriched `HbServerMessage::Sync` from a `ServiceStatus` snapshot.
pub fn build_sync_from_status(status: &ServiceStatus) -> HbServerMessage {
    build_sync_message(
        status.rules_version,
        Some(status.effective_rule.clone()),
        &status.blocks,
        Utc::now(),
        None,
    )
}

/// Messages sent from browser extension -> `blocker-nmh` -> `blocker-svc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HbClientMessage {
    Hello {
        ext_id: String,
        rules_version: u64,
        #[serde(default)]
        root_browser_pid: u32,
        #[serde(default)]
        browser_exe: String,
    },
    Pong {
        nonce: String,
        ext_id: String,
        rules_version: u64,
        #[serde(default)]
        root_browser_pid: u32,
        #[serde(default)]
        browser_exe: String,
        hmac: String,
        #[serde(default)]
        youtube_active: bool,
        #[serde(default)]
        active_hosts: Vec<String>,
    },
    StartBlock {
        block_id: String,
        #[serde(default)]
        duration_secs: Option<u64>,
        #[serde(default)]
        request_id: Option<String>,
    },
    StartQuickLock {
        #[serde(default)]
        duration_secs: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_utc: Option<DateTime<Utc>>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        domains: Vec<String>,
        #[serde(default)]
        block_shorts: Option<bool>,
        #[serde(default)]
        block_home_feed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_search: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_live: Option<bool>,
        #[serde(default)]
        block_pip: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        yt_channels: Vec<String>,
        #[serde(default)]
        request_id: Option<String>,
    },
    RequestSync {
        #[serde(default)]
        request_id: Option<String>,
    },
    ExtendBlock {
        block_id: String,
        add_seconds: u64,
        #[serde(default)]
        request_id: Option<String>,
    },
    BlockSite {
        domain: String,
        #[serde(default)]
        duration_secs: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_utc: Option<DateTime<Utc>>,
        #[serde(default)]
        request_id: Option<String>,
    },
    BlockYoutubeChannel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<String>,
        #[serde(default)]
        duration_secs: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_utc: Option<DateTime<Utc>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    OpenUi {
        #[serde(default)]
        request_id: Option<String>,
    },
}

/// Requests sent from `blocker-ctl` / `blocker-ui` / `blocker-nmh` -> `blocker-svc` over `\\.\pipe\BlockerAdmin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AdminRequest {
    GetStatus,
    CheckpointState,
    GetActivityLog {
        #[serde(default)]
        limit: usize,
    },
    UpsertBlock { block: BlockProfile },
    DeleteBlock { block_id: String },
    ExtendBlock { block_id: String, add_seconds: u64 },
    RequestUnlockChallenge { block_id: String },
    SubmitUnlockChallenge { block_id: String, response: String },
    UseBypassToken { block_id: String },
    StartBlock {
        block_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_secs: Option<u64>,
    },
    StartQuickLock {
        #[serde(default)]
        duration_secs: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_utc: Option<DateTime<Utc>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        domains: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_shorts: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_home_feed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_search: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_live: Option<bool>,
        #[serde(default)]
        block_pip: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        yt_channels: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unlock_method: Option<UnlockMethod>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_taskmgr: Option<bool>,
        #[serde(default)]
        allow_zero_extend_when_locked: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnlockChallengeInfo {
    RandomText { prompt: String },
    Passcode,
    Cooldown { wait_secs: u64, remaining_secs: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHeartbeatStatus {
    pub browser_exe: String,
    pub root_pid: u32,
    pub connected: bool,
    pub last_pong_age_secs: Option<u64>,
    pub ext_id: Option<String>,
    pub uptime_secs: u64,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub rules_version: u64,
    pub locked: bool,
    pub wall_clock_tampered: bool,
    pub fail_closed_tamper: bool,
    pub blocks: Vec<BlockProfile>,
    pub effective_rule: EffectiveRule,
    pub browser_heartbeats: Vec<BrowserHeartbeatStatus>,
    #[serde(default)]
    pub bypass_tokens: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_bypass_token_in_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AdminResponse {
    Status { status: ServiceStatus },
    ActivityLog { entries: Vec<ActivityLogEntry> },
    Ok { message: String, status: ServiceStatus },
    UnlockChallenge {
        block_id: String,
        challenge: UnlockChallengeInfo,
    },
    Error { message: String },
}

/// Writes a 4-byte little-endian length-prefixed JSON frame.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> io::Result<()> {
    let payload =
        serde_json::to_vec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame exceeds maximum size",
        ));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()
}

/// Reads a 4-byte little-endian length-prefixed JSON frame.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> io::Result<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame length: {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{BlockRule, UnlockMethod};
    use std::io::Cursor;

    #[test]
    fn frame_roundtrip() {
        let msg = HbServerMessage::Ping {
            nonce: "0123456789abcdef".into(),
            rules_version: 3,
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg).unwrap();
        let mut cur = Cursor::new(buf);
        let decoded: HbServerMessage = read_frame(&mut cur).unwrap();
        assert_eq!(msg, decoded);
    }

    #[test]
    fn sync_payload_enrichment_and_backwards_compatible_deserialization() {
        let now = Utc::now();
        let blocks = vec![
            BlockProfile {
                id: "study".into(),
                name: "Study".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Timer {
                    remaining_monotonic_secs: 1800,
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "yt-allow".into(),
                name: "YT Allowance".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Allowance {
                    daily_budget_secs: 1200,
                    used_today_secs: 300,
                    last_reset_day: "2026-12-08".into(),
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "pomo".into(),
                name: "Pomodoro".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Routine {
                    work_secs: 1500,
                    break_secs: 300,
                    remaining_cycles: 3,
                    in_break: true,
                    phase_remaining_secs: 240,
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
        ];

        let sync = build_sync_message(9, Some(EffectiveRule::default()), &blocks, now, None);
        let json = serde_json::to_string(&sync).unwrap();
        let decoded: HbServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(sync, decoded);

        match decoded {
            HbServerMessage::Sync {
                profiles,
                allowance_remaining_secs,
                routine_phase,
                routine_phase_remaining_secs,
                routine_remaining_cycles,
                ..
            } => {
                assert_eq!(profiles.len(), 3);
                assert_eq!(profiles[0].lock_type, LockKind::Timer);
                assert!(profiles[0].locked);
                assert_eq!(profiles[0].remaining_secs, 1800);
                assert_eq!(profiles[1].lock_type, LockKind::Allowance);
                assert_eq!(profiles[1].allowance_remaining_secs, Some(900));
                assert_eq!(profiles[2].lock_type, LockKind::Routine);
                assert_eq!(profiles[2].routine_phase, Some(RoutinePhase::Break));
                assert_eq!(allowance_remaining_secs, Some(900));
                assert_eq!(routine_phase, Some(RoutinePhase::Break));
                assert_eq!(routine_phase_remaining_secs, Some(240));
                assert_eq!(routine_remaining_cycles, Some(3));
            }
            other => panic!("expected Sync, got {other:?}"),
        }

        // Legacy sync JSON without new fields deserializes cleanly via serde defaults
        let legacy_json = r#"{"type":"sync","rules_version":1,"rules":null}"#;
        let legacy_decoded: HbServerMessage = serde_json::from_str(legacy_json).unwrap();
        assert!(matches!(
            legacy_decoded,
            HbServerMessage::Sync {
                rules_version: 1,
                rules: None,
                profiles,
                allowance_remaining_secs: None,
                routine_phase: None,
                ..
            } if profiles.is_empty()
        ));
    }

    #[test]
    fn client_nmh_commands_and_command_result_roundtrip() {
        let start_json = r#"{"type":"start_block","block_id":"study","request_id":"r1"}"#;
        let start_msg: HbClientMessage = serde_json::from_str(start_json).unwrap();
        assert_eq!(
            start_msg,
            HbClientMessage::StartBlock {
                block_id: "study".into(),
                duration_secs: None,
                request_id: Some("r1".into()),
            }
        );

        let quick_json = r#"{"type":"start_quick_lock","duration_secs":1800,"domains":["reddit.com"],"request_id":"r2"}"#;
        let quick_msg: HbClientMessage = serde_json::from_str(quick_json).unwrap();
        assert_eq!(
            quick_msg,
            HbClientMessage::StartQuickLock {
                duration_secs: 1800,
                until_utc: None,
                name: None,
                domains: vec!["reddit.com".into()],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
                request_id: Some("r2".into()),
            }
        );

        let result = HbServerMessage::CommandResult {
            request_id: Some("r2".into()),
            action: "start_quick_lock".into(),
            ok: true,
            message: "started quick lock".into(),
            rules_version: Some(4),
        };
        let encoded = serde_json::to_string(&result).unwrap();
        let decoded: HbServerMessage = serde_json::from_str(&encoded).unwrap();
        assert_eq!(result, decoded);

        let extend_msg: HbClientMessage = serde_json::from_str(
            r#"{"type":"extend_block","block_id":"quick-lock","add_seconds":900,"request_id":"r3"}"#,
        )
        .unwrap();
        assert_eq!(
            extend_msg,
            HbClientMessage::ExtendBlock {
                block_id: "quick-lock".into(),
                add_seconds: 900,
                request_id: Some("r3".into()),
            }
        );

        let block_site_msg: HbClientMessage = serde_json::from_str(
            r#"{"type":"block_site","domain":"reddit.com","duration_secs":1800,"request_id":"r4"}"#,
        )
        .unwrap();
        assert_eq!(
            block_site_msg,
            HbClientMessage::BlockSite {
                domain: "reddit.com".into(),
                duration_secs: 1800,
                until_utc: None,
                request_id: Some("r4".into()),
            }
        );

        let open_ui_msg: HbClientMessage =
            serde_json::from_str(r#"{"type":"open_ui","request_id":"r5"}"#).unwrap();
        assert_eq!(
            open_ui_msg,
            HbClientMessage::OpenUi {
                request_id: Some("r5".into()),
            }
        );
    }

    #[test]
    fn until_date_and_ongoing_schedule_sync_roundtrip() {
        use chrono::TimeZone;

        let now = Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap();
        let until_end = Utc.with_ymd_and_hms(2026, 12, 20, 9, 0, 0).unwrap();
        let sched_end = Utc.with_ymd_and_hms(2026, 12, 25, 17, 0, 0).unwrap();

        let blocks = vec![
            BlockProfile {
                id: "until-profile".into(),
                name: "Until Dec 20".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::UntilDate {
                    lock_end_utc: until_end,
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "ongoing-sched".into(),
                name: "Ongoing Schedule".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Schedule {
                    windows: vec![],
                    lock_end_utc: None,
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "dated-sched".into(),
                name: "Dated Schedule".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Schedule {
                    windows: vec![],
                    lock_end_utc: Some(sched_end),
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
        ];

        let sync = build_sync_message(11, Some(EffectiveRule::default()), &blocks, now, None);
        let json = serde_json::to_string(&sync).unwrap();
        assert!(json.contains(r#""lock_type":"until_date""#));
        assert!(json.contains(r#""is_ongoing_schedule":true"#));
        let decoded: HbServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(sync, decoded);

        let HbServerMessage::Sync { profiles, .. } = decoded else {
            panic!("expected Sync");
        };
        assert_eq!(profiles.len(), 3);

        assert_eq!(profiles[0].lock_type, LockKind::UntilDate);
        assert_eq!(profiles[0].lock_end_utc, Some(until_end));
        assert!(!profiles[0].is_ongoing_schedule);
        assert!(profiles[0].can_extend);
        assert!(profiles[0].locked);

        assert_eq!(profiles[1].lock_type, LockKind::Schedule);
        assert_eq!(profiles[1].lock_end_utc, None);
        assert!(profiles[1].is_ongoing_schedule);
        assert!(!profiles[1].can_extend);
        assert!(profiles[1].locked);

        assert_eq!(profiles[2].lock_type, LockKind::Schedule);
        assert_eq!(profiles[2].lock_end_utc, Some(sched_end));
        assert!(!profiles[2].is_ongoing_schedule);
        assert!(profiles[2].can_extend);

        // Legacy BlockProfileSummary JSON without lock_end_utc or is_ongoing_schedule deserializes cleanly
        let legacy_summary: BlockProfileSummary = serde_json::from_str(
            r#"{"id":"legacy","name":"Legacy","enabled":true,"lock_type":"schedule","locked":true,"remaining_secs":100}"#,
        )
        .unwrap();
        assert_eq!(legacy_summary.lock_end_utc, None);
        assert!(!legacy_summary.is_ongoing_schedule);
    }

    #[test]
    fn extension_until_utc_and_channel_messages_roundtrip() {
        use chrono::TimeZone;

        let target_utc = Utc.with_ymd_and_hms(2026, 12, 22, 23, 59, 0).unwrap();

        let quick_until = HbClientMessage::StartQuickLock {
            duration_secs: 0,
            until_utc: Some(target_utc),
            name: Some("Focus".into()),
            domains: vec!["reddit.com".into()],
            block_shorts: Some(true),
            block_home_feed: Some(true),
            block_search: Some(true),
            block_live: Some(true),
            block_pip: true,
            yt_channels: vec![
                "UC1234567890123456789012".into(),
                "@distracting".into(),
            ],
            request_id: Some("req-ql".into()),
        };
        let quick_json = serde_json::to_string(&quick_until).unwrap();
        let quick_decoded: HbClientMessage = serde_json::from_str(&quick_json).unwrap();
        assert_eq!(quick_until, quick_decoded);

        // StartQuickLock omitting duration_secs when until_utc is set deserializes cleanly
        let quick_no_dur: HbClientMessage = serde_json::from_str(
            r#"{"type":"start_quick_lock","until_utc":"2026-12-22T23:59:00Z","block_search":true,"block_live":false,"yt_channels":["@test"]}"#,
        )
        .unwrap();
        assert!(matches!(
            quick_no_dur,
            HbClientMessage::StartQuickLock {
                duration_secs: 0,
                until_utc: Some(dt),
                block_search: Some(true),
                block_live: Some(false),
                ..
            } if dt == target_utc
        ));

        let block_site = HbClientMessage::BlockSite {
            domain: "x.com".into(),
            duration_secs: 0,
            until_utc: Some(target_utc),
            request_id: Some("req-site".into()),
        };
        let site_json = serde_json::to_string(&block_site).unwrap();
        let site_decoded: HbClientMessage = serde_json::from_str(&site_json).unwrap();
        assert_eq!(block_site, site_decoded);

        let block_yt = HbClientMessage::BlockYoutubeChannel {
            channel_id: Some("UC1234567890123456789012".into()),
            handle: Some("@distracting".into()),
            duration_secs: 0,
            until_utc: Some(target_utc),
            request_id: Some("req-yt".into()),
        };
        let yt_json = serde_json::to_string(&block_yt).unwrap();
        assert!(yt_json.contains(r#""type":"block_youtube_channel""#));
        let yt_decoded: HbClientMessage = serde_json::from_str(&yt_json).unwrap();
        assert_eq!(block_yt, yt_decoded);

        let admin_ql = AdminRequest::StartQuickLock {
            duration_secs: 0,
            until_utc: Some(target_utc),
            name: None,
            domains: vec!["youtube.com".into()],
            block_shorts: Some(false),
            block_home_feed: Some(false),
            block_search: Some(true),
            block_live: Some(true),
            block_pip: false,
            yt_channels: vec!["UC1234567890123456789012".into()],
            unlock_method: None,
            block_taskmgr: Some(true),
            allow_zero_extend_when_locked: false,
        };
        let admin_json = serde_json::to_string(&admin_ql).unwrap();
        let admin_decoded: AdminRequest = serde_json::from_str(&admin_json).unwrap();
        assert_eq!(admin_ql, admin_decoded);

        // Legacy AdminRequest::StartQuickLock JSON without new fields deserializes with defaults
        let legacy_admin: AdminRequest = serde_json::from_str(
            r#"{"type":"start_quick_lock","duration_secs":900,"domains":["reddit.com"]}"#,
        )
        .unwrap();
        assert!(matches!(
            legacy_admin,
            AdminRequest::StartQuickLock {
                duration_secs: 900,
                until_utc: None,
                block_search: None,
                block_live: None,
                yt_channels,
                ..
            } if yt_channels.is_empty()
        ));
    }
}
