use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
#[cfg(not(test))]
use std::io::Write;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use shared::hmac_auth::{generate_nonce_hex, generate_session_secret, verify_pong_hmac};
use shared::os::ProcessInfo;
use shared::protocol::{
    build_sync_message, BrowserHeartbeatStatus, HbClientMessage, HbServerMessage,
};
use shared::schema::{BlockProfile, EffectiveRule};
use shared::scm::{read_hklm_string, sha256_file_hex};
use shared::{CHROMIUM_EXT_ID, GECKO_EXT_ID, INTEGRITY_REG_PATH};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::enforcer::{identify_known_browser, EnforcementAction};

pub const HEARTBEAT_PING_INTERVAL_MS: u64 = 3_000;
pub const HEARTBEAT_PONG_TIMEOUT_MS: u64 = 2_000;
pub const HEARTBEAT_EXPIRE_MS: u64 = 12_000;
pub const HEARTBEAT_COLD_START_GRACE_MS: u64 = 20_000;

/// Logs heartbeat rejections and pipe diagnostics to `stderr` and `C:\ProgramData\Blocker\hb-debug.log`
/// (in non-test builds so unit tests stay isolated from `C:\ProgramData\Blocker`).
pub fn log_hb_debug(msg: &str) {
    eprintln!("{msg}");
    #[cfg(not(test))]
    {
        const MAX_HB_LOG_BYTES: u64 = 512 * 1024;
        let log_path = PathBuf::from(shared::STATE_DIR).join("hb-debug.log");
        if let Some(parent) = log_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(meta) = fs::metadata(&log_path) {
            if meta.len() >= MAX_HB_LOG_BYTES {
                let rotated = PathBuf::from(shared::STATE_DIR).join("hb-debug.log.1");
                let _ = fs::remove_file(&rotated);
                let _ = fs::rename(&log_path, &rotated);
            }
        }
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(f, "[{ts}] {msg}");
        }
    }
}

/// Abstracts verification of Named Pipe clients connecting to `\\.\pipe\BlockerHB`.
pub trait PipeClientVerifier: Send + Sync {
    fn verify_client_pid(&self, client_pid: u32) -> Result<PathBuf, String>;
}

pub struct WinPipeClientVerifier {
    expected_nmh_canonical: Option<PathBuf>,
    expected_nmh_sha256: Option<String>,
}

fn normalize_win_path(path: &Path) -> String {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canonical.to_string_lossy();
    let stripped = s
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| s.strip_prefix(r"\\?\").map(str::to_string))
        .unwrap_or_else(|| s.into_owned());
    stripped.replace('/', "\\").to_ascii_lowercase()
}

impl WinPipeClientVerifier {
    pub fn from_current_exe() -> Self {
        let sibling_nmh = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("blocker-nmh.exe")))
            .filter(|p| p.exists())
            .or_else(|| {
                let default_p = PathBuf::from(r"C:\Program Files\Blocker\blocker-nmh.exe");
                default_p.exists().then_some(default_p)
            });

        let expected_sha = read_hklm_string(INTEGRITY_REG_PATH, "NmhSha256")
            .or_else(|| sibling_nmh.as_deref().and_then(sha256_file_hex));
        Self {
            expected_nmh_canonical: sibling_nmh,
            expected_nmh_sha256: expected_sha,
        }
    }

    pub fn verify_path_and_hash(
        client_path: &Path,
        expected_canonical: Option<&Path>,
        expected_sha256: Option<&str>,
        require_sha256: bool,
    ) -> Result<PathBuf, String> {
        let Some(expected) = expected_canonical else {
            return Err("expected blocker-nmh.exe path not configured".to_string());
        };

        let norm_client = normalize_win_path(client_path);
        let norm_expected = normalize_win_path(expected);

        if norm_client != norm_expected {
            return Err(format!(
                "pipe client path '{norm_client}' != expected '{norm_expected}'"
            ));
        }

        let clean_path = PathBuf::from(&norm_client);
        if require_sha256 {
            let expected_hash = expected_sha256
                .ok_or_else(|| "expected blocker-nmh.exe SHA-256 unavailable".to_string())?;
            let actual_hash = sha256_file_hex(&clean_path)
                .ok_or_else(|| "failed to hash connecting blocker-nmh.exe".to_string())?;
            if actual_hash != expected_hash {
                return Err("connecting blocker-nmh.exe SHA-256 mismatch".to_string());
            }
        }

        Ok(clean_path)
    }
}

impl PipeClientVerifier for WinPipeClientVerifier {
    fn verify_client_pid(&self, client_pid: u32) -> Result<PathBuf, String> {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, client_pid) };
        if h.is_null() {
            return Err(format!("OpenProcess({client_pid}) failed"));
        }
        let mut buf = vec![0u16; MAX_PATH as usize * 4];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) };
        unsafe { CloseHandle(h) };
        if ok == 0 {
            return Err(format!("QueryFullProcessImageNameW({client_pid}) failed"));
        }
        let path_str = OsString::from_wide(&buf[..len as usize])
            .to_string_lossy()
            .into_owned();
        let require_sha = cfg!(not(debug_assertions));
        Self::verify_path_and_hash(
            Path::new(&path_str),
            self.expected_nmh_canonical.as_deref(),
            self.expected_nmh_sha256.as_deref(),
            require_sha,
        )
    }
}

pub unsafe fn query_pipe_client_pid(pipe_handle: HANDLE) -> Option<u32> {
    let mut pid: u32 = 0;
    let ok = GetNamedPipeClientProcessId(pipe_handle, &mut pid);
    if ok != 0 && pid > 0 {
        Some(pid)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct BrowserSession {
    pub root_pid: u32,
    pub browser_exe: String,
    pub ext_id: String,
    pub connected: bool,
    pub first_seen_ms: u64,
    pub last_ping_sent_ms: u64,
    pub pending_nonce: Option<String>,
    pub last_valid_pong_ms: Option<u64>,
    pub acked_rules_version: u64,
    pub youtube_active: bool,
    pub active_hosts: Vec<String>,
}

#[derive(Debug, Clone)]
struct TrackedBrowserRoot {
    browser_exe: String,
    first_seen_ms: u64,
}

/// Manages HMAC `ping`/`pong` heartbeats, `rules_version` `sync`, and fail-closed
/// browser process-tree termination.
pub struct HeartbeatCoordinator {
    session_secret: [u8; 32],
    sessions: HashMap<u32, BrowserSession>,
    tracked_roots: HashMap<u32, TrackedBrowserRoot>,
}

impl HeartbeatCoordinator {
    pub fn new() -> Self {
        Self {
            session_secret: generate_session_secret(),
            sessions: HashMap::new(),
            tracked_roots: HashMap::new(),
        }
    }

    pub fn with_secret(session_secret: [u8; 32]) -> Self {
        Self {
            session_secret,
            sessions: HashMap::new(),
            tracked_roots: HashMap::new(),
        }
    }

    pub fn session_secret(&self) -> &[u8; 32] {
        &self.session_secret
    }

    pub fn is_allowed_ext_id(ext_id: &str) -> bool {
        ext_id == CHROMIUM_EXT_ID || ext_id == GECKO_EXT_ID
    }

    pub fn on_disconnect(&mut self, root_pid: u32) {
        if let Some(sess) = self.sessions.get_mut(&root_pid) {
            sess.connected = false;
        }
    }

    /// Resets heartbeat and cold-start timers after a system sleep/wake jump so
    /// legitimate browsers are not killed immediately upon resume.
    pub fn on_system_wake(&mut self, now_mono_ms: u64) {
        for sess in self.sessions.values_mut() {
            if sess.connected {
                sess.last_valid_pong_ms = Some(now_mono_ms);
                sess.last_ping_sent_ms = now_mono_ms;
            }
        }
        for tracked in self.tracked_roots.values_mut() {
            tracked.first_seen_ms = now_mono_ms;
        }
    }

    pub fn any_youtube_active(&self, now_mono_ms: u64) -> bool {
        self.sessions.values().any(|s| {
            s.connected
                && s.youtube_active
                && s.last_valid_pong_ms
                    .map(|ts| now_mono_ms.saturating_sub(ts) <= HEARTBEAT_EXPIRE_MS)
                    .unwrap_or(false)
        })
    }

    pub fn active_hosts(&self, now_mono_ms: u64) -> Vec<String> {
        let mut hosts = HashSet::new();
        for s in self.sessions.values() {
            let fresh = s.connected
                && s.last_valid_pong_ms
                    .map(|ts| now_mono_ms.saturating_sub(ts) <= HEARTBEAT_EXPIRE_MS)
                    .unwrap_or(false);
            if fresh {
                for h in &s.active_hosts {
                    hosts.insert(h.clone());
                }
            }
        }
        hosts.into_iter().collect()
    }

    /// Processes a `Hello` or `Pong` from `blocker-nmh`, returning any immediate server messages (`Sync`).
    pub fn on_client_message(
        &mut self,
        msg: HbClientMessage,
        now_mono_ms: u64,
        active_rule: Option<&EffectiveRule>,
        rules_version: u64,
    ) -> (u32, Vec<HbServerMessage>) {
        self.on_client_message_with_blocks(
            msg,
            now_mono_ms,
            active_rule,
            rules_version,
            &[],
            Utc::now(),
        )
    }

    /// Processes a `Hello` or `Pong` from `blocker-nmh`, returning enriched `Sync` payloads
    /// containing `BlockProfileSummary` items evaluated at `trusted_utc`.
    pub fn on_client_message_with_blocks(
        &mut self,
        msg: HbClientMessage,
        now_mono_ms: u64,
        active_rule: Option<&EffectiveRule>,
        rules_version: u64,
        blocks: &[BlockProfile],
        trusted_utc: DateTime<Utc>,
    ) -> (u32, Vec<HbServerMessage>) {
        match msg {
            HbClientMessage::Hello {
                ext_id,
                rules_version: client_ver,
                root_browser_pid,
                browser_exe,
            } => {
                if root_browser_pid == 0 || !Self::is_allowed_ext_id(&ext_id) {
                    log_hb_debug(&format!(
                        "[BlockerHB] rejected Hello: root_pid={root_browser_pid} ext_id={ext_id}"
                    ));
                    return (root_browser_pid, Vec::new());
                }
                let entry = self
                    .sessions
                    .entry(root_browser_pid)
                    .or_insert_with(|| BrowserSession {
                        root_pid: root_browser_pid,
                        browser_exe: browser_exe.clone(),
                        ext_id: ext_id.clone(),
                        connected: true,
                        first_seen_ms: now_mono_ms,
                        last_ping_sent_ms: 0,
                        pending_nonce: None,
                        last_valid_pong_ms: None,
                        acked_rules_version: client_ver,
                        youtube_active: false,
                        active_hosts: Vec::new(),
                    });
                entry.connected = true;
                entry.browser_exe = browser_exe;
                entry.ext_id = ext_id;
                entry.last_ping_sent_ms = 0;
                entry.pending_nonce = None;
                entry.acked_rules_version = client_ver;

                let sync = build_sync_message(
                    rules_version,
                    active_rule.cloned(),
                    blocks,
                    trusted_utc,
                    Some(hex::encode(self.session_secret)),
                );
                (root_browser_pid, vec![sync])
            }
            HbClientMessage::Pong {
                nonce,
                ext_id,
                rules_version: client_ver,
                root_browser_pid,
                browser_exe: _,
                hmac,
                youtube_active,
                active_hosts,
            } => {
                if !Self::is_allowed_ext_id(&ext_id) {
                    log_hb_debug(&format!(
                        "[BlockerHB] rejected Pong: disallowed ext_id={ext_id} pid={root_browser_pid}"
                    ));
                    return (root_browser_pid, Vec::new());
                }
                let Some(sess) = self.sessions.get_mut(&root_browser_pid) else {
                    log_hb_debug(&format!(
                        "[BlockerHB] rejected Pong: unknown root_pid={root_browser_pid}"
                    ));
                    return (root_browser_pid, Vec::new());
                };
                if sess.ext_id != ext_id {
                    log_hb_debug(&format!(
                        "[BlockerHB] rejected Pong: ext_id mismatch ({ext_id} != {}) pid={root_browser_pid}",
                        sess.ext_id
                    ));
                    return (root_browser_pid, Vec::new());
                }
                let Some(expected_nonce) = &sess.pending_nonce else {
                    log_hb_debug(&format!(
                        "[BlockerHB] rejected Pong: no pending nonce for pid={root_browser_pid}"
                    ));
                    return (root_browser_pid, Vec::new());
                };
                if expected_nonce != &nonce {
                    log_hb_debug(&format!(
                        "[BlockerHB] rejected Pong: nonce mismatch ({nonce} != {expected_nonce}) pid={root_browser_pid}"
                    ));
                    return (root_browser_pid, Vec::new());
                }
                if !verify_pong_hmac(&self.session_secret, &nonce, &ext_id, &hmac) {
                    log_hb_debug(&format!(
                        "[BlockerHB] rejected Pong: HMAC verification failed pid={root_browser_pid} ext_id={ext_id}"
                    ));
                    return (root_browser_pid, Vec::new());
                }

                // Check 2s pong deadline
                let elapsed = now_mono_ms.saturating_sub(sess.last_ping_sent_ms);
                if elapsed <= HEARTBEAT_PONG_TIMEOUT_MS {
                    sess.last_valid_pong_ms = Some(now_mono_ms);
                } else {
                    log_hb_debug(&format!(
                        "[BlockerHB] late Pong ({elapsed}ms > {HEARTBEAT_PONG_TIMEOUT_MS}ms) pid={root_browser_pid}"
                    ));
                }
                sess.pending_nonce = None;
                sess.acked_rules_version = client_ver;
                sess.youtube_active = youtube_active;
                sess.active_hosts = active_hosts;

                if client_ver < rules_version {
                    let sync = build_sync_message(
                        rules_version,
                        active_rule.cloned(),
                        blocks,
                        trusted_utc,
                        None,
                    );
                    return (root_browser_pid, vec![sync]);
                }
                (root_browser_pid, Vec::new())
            }
            HbClientMessage::StartBlock { .. }
            | HbClientMessage::StartQuickLock { .. }
            | HbClientMessage::RequestSync { .. }
            | HbClientMessage::ExtendBlock { .. }
            | HbClientMessage::BlockSite { .. }
            | HbClientMessage::BlockYoutubeChannel { .. }
            | HbClientMessage::OpenUi { .. } => {
                log_hb_debug("[BlockerHB] ignoring admin-only client message on heartbeat pipe");
                (0, Vec::new())
            }
        }
    }

    /// Generates 3-second `Ping` challenges for connected sessions.
    pub fn next_pings(&mut self, now_mono_ms: u64, rules_version: u64) -> Vec<(u32, HbServerMessage)> {
        let mut out = Vec::new();
        for sess in self.sessions.values_mut() {
            if !sess.connected {
                continue;
            }
            if sess.last_ping_sent_ms == 0
                || now_mono_ms.saturating_sub(sess.last_ping_sent_ms) >= HEARTBEAT_PING_INTERVAL_MS
            {
                let nonce = generate_nonce_hex();
                sess.pending_nonce = Some(nonce.clone());
                sess.last_ping_sent_ms = now_mono_ms;
                out.push((
                    sess.root_pid,
                    HbServerMessage::Ping {
                        nonce,
                        rules_version,
                    },
                ));
            }
        }
        out
    }

    /// Tracks running allowed browser root PIDs and terminates any browser process tree whose
    /// heartbeat is missing beyond 12s (or 20s cold-start grace) when a browser/YouTube block is active.
    pub fn evaluate_timeouts(
        &mut self,
        rule: &EffectiveRule,
        processes: &[ProcessInfo],
        now_mono_ms: u64,
    ) -> Vec<EnforcementAction> {
        if !rule.has_browser_or_youtube_block() {
            self.tracked_roots.clear();
            return Vec::new();
        }

        let by_pid: HashMap<u32, &ProcessInfo> = processes.iter().map(|p| (p.pid, p)).collect();
        let mut active_root_pids = HashSet::new();

        for proc_info in processes {
            let Some(sig) = identify_known_browser(proc_info) else {
                continue;
            };
            let is_blocked_exe = rule.blocked_exes.iter().any(|b| {
                b.trim().eq_ignore_ascii_case(&proc_info.exe_name)
                    || proc_info
                        .original_filename
                        .as_deref()
                        .map(|o| o.eq_ignore_ascii_case(b.trim()))
                        .unwrap_or(false)
            });
            if is_blocked_exe {
                continue;
            }
            let is_allowed = if rule.restricts_browsers {
                rule.allowed_browsers.iter().any(|ab| {
                    ab.engine == sig.engine
                        && (ab.exe.eq_ignore_ascii_case(sig.canonical_exe)
                            || ab.exe.eq_ignore_ascii_case(&proc_info.exe_name))
                })
            } else {
                // YouTube-only block without browser allowlist: enforce extension heartbeat on any running browser
                true
            };
            if !is_allowed {
                continue;
            }

            // Is this a root browser process (parent is NOT the same browser)?
            let parent_is_same_browser = by_pid
                .get(&proc_info.parent_pid)
                .and_then(|parent| identify_known_browser(parent))
                .map(|psig| psig.canonical_exe == sig.canonical_exe)
                .unwrap_or(false);

            if !parent_is_same_browser {
                active_root_pids.insert(proc_info.pid);
                self.tracked_roots
                    .entry(proc_info.pid)
                    .or_insert_with(|| TrackedBrowserRoot {
                        browser_exe: sig.canonical_exe.to_string(),
                        first_seen_ms: now_mono_ms,
                    });
            }
        }

        self.tracked_roots
            .retain(|pid, _| active_root_pids.contains(pid));

        let mut actions = Vec::new();
        let mut killed_roots = Vec::new();

        for (root_pid, root) in &self.tracked_roots {
            let sess = self.sessions.get(root_pid);
            let expired_reason = match sess.and_then(|s| s.last_valid_pong_ms) {
                None => {
                    let age = now_mono_ms.saturating_sub(root.first_seen_ms);
                    if age >= HEARTBEAT_COLD_START_GRACE_MS {
                        Some(format!(
                            "no valid extension heartbeat within {}s cold-start grace",
                            HEARTBEAT_COLD_START_GRACE_MS / 1000
                        ))
                    } else {
                        None
                    }
                }
                Some(last_pong) => {
                    let gap = now_mono_ms.saturating_sub(last_pong);
                    if gap > HEARTBEAT_EXPIRE_MS {
                        Some(format!(
                            "extension heartbeat timed out ({}s > {}s)",
                            gap / 1000,
                            HEARTBEAT_EXPIRE_MS / 1000
                        ))
                    } else {
                        None
                    }
                }
            };

            if let Some(reason) = expired_reason {
                killed_roots.push(*root_pid);
                for p in collect_process_tree(*root_pid, processes) {
                    actions.push(EnforcementAction::TerminateProcess {
                        pid: p.pid,
                        exe: p.exe_name.clone(),
                        full_path: p.full_path.clone(),
                        reason: format!("fail-closed browser tree termination ({}): {reason}", root.browser_exe),
                    });
                }
            }
        }

        for pid in killed_roots {
            self.sessions.remove(&pid);
            self.tracked_roots.remove(&pid);
        }

        actions
    }

    pub fn heartbeat_statuses(&self, now_mono_ms: u64) -> Vec<BrowserHeartbeatStatus> {
        let mut all_pids: HashSet<u32> = self.tracked_roots.keys().copied().collect();
        all_pids.extend(self.sessions.keys().copied());

        let mut out = Vec::new();
        for pid in all_pids {
            let root = self.tracked_roots.get(&pid);
            let sess = self.sessions.get(&pid);

            let browser_exe = root
                .map(|r| r.browser_exe.clone())
                .or_else(|| sess.map(|s| s.browser_exe.clone()))
                .unwrap_or_default();
            let first_seen = root
                .map(|r| r.first_seen_ms)
                .or_else(|| sess.map(|s| s.first_seen_ms))
                .unwrap_or(now_mono_ms);

            let last_pong_age_secs = sess
                .and_then(|s| s.last_valid_pong_ms)
                .map(|ts| now_mono_ms.saturating_sub(ts) / 1000);
            let connected = sess.map(|s| s.connected).unwrap_or(false);
            let verified = last_pong_age_secs
                .map(|age| age <= HEARTBEAT_EXPIRE_MS / 1000)
                .unwrap_or(false);
            out.push(BrowserHeartbeatStatus {
                browser_exe,
                root_pid: pid,
                connected,
                last_pong_age_secs,
                ext_id: sess.map(|s| s.ext_id.clone()),
                uptime_secs: now_mono_ms.saturating_sub(first_seen) / 1000,
                verified,
            });
        }
        out.sort_by_key(|s| s.root_pid);
        out
    }
}

/// Collects `root_pid` and all descendant processes via BFS on `parent_pid`.
pub fn collect_process_tree<'a>(root_pid: u32, processes: &'a [ProcessInfo]) -> Vec<&'a ProcessInfo> {
    let mut children_map: HashMap<u32, Vec<&ProcessInfo>> = HashMap::new();
    let mut root_proc = None;

    for p in processes {
        if p.pid == root_pid {
            root_proc = Some(p);
        }
        children_map.entry(p.parent_pid).or_default().push(p);
    }

    let Some(root) = root_proc else {
        return Vec::new();
    };

    let mut tree = Vec::new();
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(root.pid);
    queue.push_back(root);

    while let Some(cur) = queue.pop_front() {
        tree.push(cur);
        if let Some(kids) = children_map.get(&cur.pid) {
            for kid in kids {
                if visited.insert(kid.pid) {
                    queue.push_back(kid);
                }
            }
        }
    }

    tree
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::hmac_auth::compute_pong_hmac;
    use shared::schema::{AllowedBrowser, BlockMode, BlockRule, BrowserEngine};

    fn test_rule() -> EffectiveRule {
        EffectiveRule::from_single_rule(
            &BlockRule {
                mode: BlockMode::Allowlist,
                blocked_exes: vec![],
                blocked_window_titles: vec![],
                allowed_browsers: vec![AllowedBrowser {
                    exe: "zen.exe".into(),
                    engine: BrowserEngine::Gecko,
                    allowed_user_data_dirs: vec![],
                }],
                exempt_renderer_exes: vec![],
                youtube: None,
                websites: None,
                block_pip: false,
            },
            3600,
        )
    }

    fn browser_proc(pid: u32, ppid: u32, exe: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: ppid,
            creation_time_100ns: 100,
            exe_name: exe.into(),
            full_path: format!(r"C:\Program Files\Zen\{exe}"),
            cmdline: None,
            original_filename: Some(exe.into()),
            product_name: None,
        }
    }

    #[test]
    fn heartbeat_hmac_sync_and_fail_closed_tree_termination() {
        let rule = test_rule();
        let procs = vec![
            browser_proc(10, 4, "explorer.exe"),
            browser_proc(100, 10, "zen.exe"), // root
            browser_proc(101, 100, "zen.exe"), // contentproc child
            browser_proc(102, 100, "zen.exe"), // gpu child
        ];

        let mut hb = HeartbeatCoordinator::with_secret([0x42; 32]);

        // Cold-start at t=1000ms -> within 20s grace -> no termination
        assert!(hb.evaluate_timeouts(&rule, &procs, 1_000).is_empty());

        // Extension connects with Hello (stale rules_version=1 vs server rules_version=2)
        let (_, syncs) = hb.on_client_message(
            HbClientMessage::Hello {
                ext_id: GECKO_EXT_ID.into(),
                rules_version: 1,
                root_browser_pid: 100,
                browser_exe: "zen.exe".into(),
            },
            2_000,
            Some(&rule),
            2,
        );
        assert_eq!(syncs.len(), 1);
        assert!(matches!(syncs[0], HbServerMessage::Sync { rules_version: 2, .. }));

        // Ping issued at t=2_000ms
        let pings = hb.next_pings(2_000, 2);
        assert_eq!(pings.len(), 1);
        let nonce = match &pings[0].1 {
            HbServerMessage::Ping { nonce, .. } => nonce.clone(),
            _ => panic!("expected ping"),
        };

        // Invalid HMAC pong is ignored
        hb.on_client_message(
            HbClientMessage::Pong {
                nonce: nonce.clone(),
                ext_id: GECKO_EXT_ID.into(),
                rules_version: 2,
                root_browser_pid: 100,
                browser_exe: "zen.exe".into(),
                hmac: "0000".into(),
                youtube_active: false,
                active_hosts: vec![],
            },
            2_500,
            Some(&rule),
            2,
        );
        assert!(hb.heartbeat_statuses(2_500)[0].last_pong_age_secs.is_none());

        // Valid HMAC pong within 2s updates last_valid_pong_ms (and stale version 1 triggers Sync!)
        let valid_hmac = compute_pong_hmac(&[0x42; 32], &nonce, GECKO_EXT_ID);
        let (_, late_syncs) = hb.on_client_message(
            HbClientMessage::Pong {
                nonce,
                ext_id: GECKO_EXT_ID.into(),
                rules_version: 1,
                root_browser_pid: 100,
                browser_exe: "zen.exe".into(),
                hmac: valid_hmac,
                youtube_active: false,
                active_hosts: vec![],
            },
            3_000,
            Some(&rule),
            2,
        );
        assert_eq!(late_syncs.len(), 1);
        assert!(hb.heartbeat_statuses(3_000)[0].verified);

        // At t=14_000ms (11s since last valid pong <= 12s) -> still alive
        assert!(hb.evaluate_timeouts(&rule, &procs, 14_000).is_empty());

        // At t=16_000ms (13s since last valid pong > 12s) -> terminates entire process tree (100, 101, 102)
        let actions = hb.evaluate_timeouts(&rule, &procs, 16_000);
        let killed_pids: HashSet<u32> = actions
            .iter()
            .filter_map(|a| match a {
                EnforcementAction::TerminateProcess { pid, .. } => Some(*pid),
                _ => None,
            })
            .collect();
        assert_eq!(killed_pids, HashSet::from([100, 101, 102]));
    }

    #[test]
    fn cold_start_grace_expires_at_20s_when_no_extension_connects() {
        let rule = test_rule();
        let procs = vec![
            browser_proc(10, 4, "explorer.exe"),
            browser_proc(200, 10, "zen.exe"),
            browser_proc(201, 200, "zen.exe"),
        ];

        let mut hb = HeartbeatCoordinator::new();
        assert!(hb.evaluate_timeouts(&rule, &procs, 1_000).is_empty());
        assert!(hb.evaluate_timeouts(&rule, &procs, 20_500).is_empty());

        // Past 20s cold-start grace without valid pong -> kills whole tree
        let actions = hb.evaluate_timeouts(&rule, &procs, 21_500);
        assert_eq!(actions.len(), 2);
    }

    #[test]
    fn heartbeat_reports_connected_session_while_unlocked() {
        let mut hb = HeartbeatCoordinator::with_secret([0x11; 32]);
        let (_, syncs) = hb.on_client_message(
            HbClientMessage::Hello {
                ext_id: GECKO_EXT_ID.into(),
                rules_version: 0,
                root_browser_pid: 777,
                browser_exe: "zen.exe".into(),
            },
            1_000,
            None,
            1,
        );
        assert_eq!(syncs.len(), 1);
        let pings = hb.next_pings(1_000, 1);
        let nonce = match &pings[0].1 {
            HbServerMessage::Ping { nonce, .. } => nonce.clone(),
            _ => panic!("expected ping"),
        };
        let hmac = compute_pong_hmac(&[0x11; 32], &nonce, GECKO_EXT_ID);
        hb.on_client_message(
            HbClientMessage::Pong {
                nonce,
                ext_id: GECKO_EXT_ID.into(),
                rules_version: 1,
                root_browser_pid: 777,
                browser_exe: "zen.exe".into(),
                hmac,
                youtube_active: false,
                active_hosts: vec![],
            },
            1_200,
            None,
            1,
        );

        let statuses = hb.heartbeat_statuses(2_000);
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].browser_exe, "zen.exe");
        assert_eq!(statuses[0].root_pid, 777);
        assert!(statuses[0].connected);
        assert!(statuses[0].verified);
        assert_eq!(statuses[0].last_pong_age_secs, Some(0));

        // 3s later: continuous ping issues again while unlocked and Pong updates last_pong
        let pings2 = hb.next_pings(4_000, 1);
        assert_eq!(pings2.len(), 1);
        let nonce2 = match &pings2[0].1 {
            HbServerMessage::Ping { nonce, .. } => nonce.clone(),
            _ => panic!("expected second ping"),
        };
        let hmac2 = compute_pong_hmac(&[0x11; 32], &nonce2, GECKO_EXT_ID);
        hb.on_client_message(
            HbClientMessage::Pong {
                nonce: nonce2,
                ext_id: GECKO_EXT_ID.into(),
                rules_version: 1,
                root_browser_pid: 777,
                browser_exe: "zen.exe".into(),
                hmac: hmac2,
                youtube_active: false,
                active_hosts: vec![],
            },
            4_100,
            None,
            1,
        );
        let statuses2 = hb.heartbeat_statuses(4_500);
        assert!(statuses2[0].verified);
        assert_eq!(statuses2[0].last_pong_age_secs, Some(0));
    }

    #[test]
    fn pipe_client_verifier_checks_canonical_path_and_sha256() {
        let dir = std::env::temp_dir().join(format!("deadbolt_nmh_ver_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let nmh_exe = dir.join("blocker-nmh.exe");
        let fake_exe = dir.join("other").join("blocker-nmh.exe");
        fs::create_dir_all(fake_exe.parent().unwrap()).unwrap();
        fs::write(&nmh_exe, b"real-nmh-binary").unwrap();
        fs::write(&fake_exe, b"fake-nmh-binary").unwrap();

        let canonical_nmh = fs::canonicalize(&nmh_exe).unwrap();
        let real_hash = sha256_file_hex(&canonical_nmh).unwrap();

        // Exact path + verbatim \\?\ prefix mismatch still normalizes cleanly and passes
        assert!(WinPipeClientVerifier::verify_path_and_hash(
            &nmh_exe,
            Some(&canonical_nmh),
            Some(&real_hash),
            true
        )
        .is_ok());

        // Non-verbatim vs verbatim comparison
        let stripped = PathBuf::from(
            canonical_nmh
                .to_string_lossy()
                .strip_prefix(r"\\?\")
                .unwrap_or(&canonical_nmh.to_string_lossy()),
        );
        assert!(WinPipeClientVerifier::verify_path_and_hash(
            &stripped,
            Some(&canonical_nmh),
            Some(&real_hash),
            true
        )
        .is_ok());

        // Wrong folder fails even with same filename
        assert!(WinPipeClientVerifier::verify_path_and_hash(
            &fake_exe,
            Some(&canonical_nmh),
            Some(&real_hash),
            true
        )
        .is_err());

        // Wrong SHA-256 fails
        assert!(WinPipeClientVerifier::verify_path_and_hash(
            &nmh_exe,
            Some(&canonical_nmh),
            Some("deadbeef"),
            true
        )
        .is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hello_sync_includes_enriched_profiles_and_ignores_admin_commands() {
        use shared::protocol::{LockKind, RoutinePhase};
        use shared::schema::{LockType, UnlockMethod};

        let mut hb = HeartbeatCoordinator::with_secret([0x33; 32]);
        let blocks = vec![
            BlockProfile {
                id: "allow-1".into(),
                name: "YT Allowance".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Allowance {
                    daily_budget_secs: 900,
                    used_today_secs: 300,
                    last_reset_day: "2026-12-08".into(),
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
            BlockProfile {
                id: "routine-1".into(),
                name: "Deep Work".into(),
                enabled: true,
                rule: BlockRule::default(),
                lock_type: LockType::Routine {
                    work_secs: 1500,
                    break_secs: 300,
                    remaining_cycles: 4,
                    in_break: false,
                    phase_remaining_secs: 1200,
                },
                unlock_method: UnlockMethod::Unbreakable,
            },
        ];

        let now_utc = Utc::now();
        let (_, replies) = hb.on_client_message_with_blocks(
            HbClientMessage::Hello {
                ext_id: GECKO_EXT_ID.into(),
                rules_version: 0,
                root_browser_pid: 555,
                browser_exe: "zen.exe".into(),
            },
            1_000,
            None,
            3,
            &blocks,
            now_utc,
        );
        assert_eq!(replies.len(), 1);
        match &replies[0] {
            HbServerMessage::Sync {
                rules_version,
                profiles,
                allowance_remaining_secs,
                routine_phase,
                routine_phase_remaining_secs,
                routine_remaining_cycles,
                ..
            } => {
                assert_eq!(*rules_version, 3);
                assert_eq!(profiles.len(), 2);
                assert_eq!(profiles[0].lock_type, LockKind::Allowance);
                assert_eq!(profiles[1].lock_type, LockKind::Routine);
                assert_eq!(*allowance_remaining_secs, Some(600));
                assert_eq!(*routine_phase, Some(RoutinePhase::Work));
                assert_eq!(*routine_phase_remaining_secs, Some(1200));
                assert_eq!(*routine_remaining_cycles, Some(4));
            }
            other => panic!("expected Sync, got {other:?}"),
        }

        // Admin-only NMH commands arriving on heartbeat pipe are safely ignored
        let (pid, admin_replies) = hb.on_client_message_with_blocks(
            HbClientMessage::StartQuickLock {
                duration_secs: 900,
                until_utc: None,
                name: None,
                domains: vec![],
                block_shorts: None,
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![],
                request_id: None,
            },
            2_000,
            None,
            3,
            &blocks,
            now_utc,
        );
        assert_eq!(pid, 0);
        assert!(admin_replies.is_empty());
    }

    #[test]
    fn evaluate_timeouts_ignores_electron_with_browser_product_name_or_flags() {
        let rule = test_rule();
        let procs = vec![
            browser_proc(10, 4, "explorer.exe"),
            ProcessInfo {
                pid: 800,
                parent_pid: 10,
                creation_time_100ns: 100,
                exe_name: "antigravity.exe".into(),
                full_path: r"C:\Apps\Antigravity\antigravity.exe".into(),
                cmdline: Some(r#""antigravity.exe""#.into()),
                original_filename: Some("electron.exe".into()),
                product_name: Some("Zen".into()),
            },
            ProcessInfo {
                pid: 801,
                parent_pid: 800,
                creation_time_100ns: 101,
                exe_name: "antigravity.exe".into(),
                full_path: r"C:\Apps\Antigravity\antigravity.exe".into(),
                cmdline: Some(r#""antigravity.exe" --type=renderer"#.into()),
                original_filename: Some("electron.exe".into()),
                product_name: Some("Chromium".into()),
            },
            ProcessInfo {
                pid: 802,
                parent_pid: 800,
                creation_time_100ns: 102,
                exe_name: "antigravity.exe".into(),
                full_path: r"C:\Apps\Antigravity\antigravity.exe".into(),
                cmdline: Some(r#""antigravity.exe" --type=gpu-process"#.into()),
                original_filename: Some("electron.exe".into()),
                product_name: Some("Chromium".into()),
            },
        ];

        let mut hb = HeartbeatCoordinator::new();
        assert!(hb.evaluate_timeouts(&rule, &procs, 1_000).is_empty());
        assert!(hb.evaluate_timeouts(&rule, &procs, 30_000).is_empty());
        assert!(hb.heartbeat_statuses(30_000).is_empty());
    }
}
