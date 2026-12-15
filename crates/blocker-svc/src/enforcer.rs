use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use shared::browser::{
    detect_bypass_flags, is_brave_companion_bypass, split_windows_cmdline, BrowserSignature,
    KNOWN_BROWSERS,
};
use shared::os::{ProcessInfo, ProcessTerminator, WindowInfo};
use shared::protocol::ActivityLogEntry;
use shared::schema::{host_matches_domain, BlockMode, BlockProfile, EffectiveRule, LockType};

pub const ENFORCER_LOG_PATH: &str = r"C:\ProgramData\Blocker\enforcer.log";
pub const ENFORCER_LOG_ROTATED_PATH: &str = r"C:\ProgramData\Blocker\enforcer.log.1";
pub const ENFORCER_LOG_MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementLogEntry {
    pub timestamp: String,
    pub action: &'static str,
    pub pid: u32,
    pub exe: String,
    pub cmdline: String,
    pub title: Option<String>,
    pub reason: String,
}

fn sanitize_log_field(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ")
        .replace('"', "'")
        .trim()
        .to_string()
}

pub fn format_log_entry(entry: &EnforcementLogEntry) -> String {
    let exe = sanitize_log_field(&entry.exe);
    let cmd = sanitize_log_field(&entry.cmdline);
    let reason = sanitize_log_field(&entry.reason);
    match &entry.title {
        Some(title) => format!(
            "{} | {} | pid={} | exe=\"{}\" | cmd=\"{}\" | rule=\"{}\" | title=\"{}\"",
            entry.timestamp,
            entry.action,
            entry.pid,
            exe,
            cmd,
            reason,
            sanitize_log_field(title),
        ),
        None => format!(
            "{} | {} | pid={} | exe=\"{}\" | cmd=\"{}\" | rule=\"{}\"",
            entry.timestamp, entry.action, entry.pid, exe, cmd, reason,
        ),
    }
}

fn extract_quoted_field(line: &str, key_eq_quote: &str) -> Option<String> {
    let start = line.find(key_eq_quote)? + key_eq_quote.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Parses one audit line emitted by `format_log_entry` into an `ActivityLogEntry`.
pub fn parse_log_line(line: &str) -> Option<ActivityLogEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.splitn(4, " | ");
    let timestamp = parts.next()?.trim().to_string();
    let action = parts.next()?.trim().to_string();
    let pid_part = parts.next()?.trim();
    let pid = pid_part.strip_prefix("pid=")?.parse::<u32>().ok()?;
    let rest = parts.next()?;

    let exe = extract_quoted_field(rest, "exe=\"")?;
    let cmdline = extract_quoted_field(rest, "cmd=\"")?;
    let reason = extract_quoted_field(rest, "rule=\"")?;
    let title = extract_quoted_field(rest, "title=\"");

    Some(ActivityLogEntry {
        timestamp,
        action,
        pid,
        exe,
        cmdline,
        title,
        reason,
    })
}

/// Reads up to `limit` most-recent enforcement entries across the rotated and active log files,
/// ordered newest-first.
pub fn read_recent_activity_log(
    primary_path: &std::path::Path,
    rotated_path: &std::path::Path,
    limit: usize,
) -> Vec<ActivityLogEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for path in [rotated_path, primary_path] {
        if let Ok(raw) = fs::read_to_string(path) {
            for line in raw.lines() {
                if let Some(entry) = parse_log_line(line) {
                    entries.push(entry);
                }
            }
        }
    }
    entries.reverse();
    entries.truncate(limit);
    entries
}
pub trait EnforcementAuditLogger: Send + Sync {
    fn log_entry(&self, entry: &EnforcementLogEntry) -> io::Result<()>;
}

pub struct FileAuditLogger {
    path: PathBuf,
    max_bytes: u64,
    lock: Mutex<()>,
}

impl FileAuditLogger {
    pub fn new(path: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            path: path.into(),
            max_bytes: max_bytes.max(1),
            lock: Mutex::new(()),
        }
    }

    pub fn default_system() -> Self {
        Self::new(ENFORCER_LOG_PATH, ENFORCER_LOG_MAX_BYTES)
    }

    pub fn rotated_path(&self) -> PathBuf {
        PathBuf::from(format!("{}.1", self.path.display()))
    }
}

impl EnforcementAuditLogger for FileAuditLogger {
    fn log_entry(&self, entry: &EnforcementLogEntry) -> io::Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let line = format!("{}\n", format_log_entry(entry));

        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        if let Ok(meta) = fs::metadata(&self.path) {
            let current_len = meta.len();
            if current_len > 0
                && (current_len >= self.max_bytes
                    || current_len.saturating_add(line.len() as u64) > self.max_bytes)
            {
                let rotated = self.rotated_path();
                let _ = fs::remove_file(&rotated);
                fs::rename(&self.path, &rotated)?;
            }
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnforcementAction {
    TerminateProcess {
        pid: u32,
        exe: String,
        full_path: String,
        reason: String,
    },
    CloseWindow {
        hwnd: isize,
        pid: u32,
        title: String,
        reason: String,
    },
}

/// Returns `true` if a top-level window title matches a native browser Picture-in-Picture window.
pub fn is_pip_window_title(title: &str) -> bool {
    let t = title.trim();
    t.eq_ignore_ascii_case("picture in picture")
        || t.eq_ignore_ascii_case("picture-in-picture")
}

/// Returns the IDs of enabled `Allowance` blocks that currently have matching activity
/// (running blocked app, matching window title, active YouTube tab, or matching open website host).
pub fn detect_active_allowances(
    blocks: &[BlockProfile],
    processes: &[ProcessInfo],
    windows: &[WindowInfo],
    youtube_active_from_ext: bool,
    active_hosts_from_ext: &[String],
) -> HashSet<String> {
    let mut active_ids = HashSet::new();
    let has_yt_window = windows
        .iter()
        .any(|w| w.title.to_ascii_lowercase().contains("youtube"));
    let yt_active = youtube_active_from_ext || has_yt_window;

    for block in blocks {
        if !block.enabled || !matches!(block.lock_type, LockType::Allowance { .. }) {
            continue;
        }
        let exes_lower: Vec<String> = block
            .rule
            .blocked_exes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let app_running = !exes_lower.is_empty()
            && processes.iter().any(|p| {
                let exe_lower = p.exe_name.to_ascii_lowercase();
                exes_lower.iter().any(|b| {
                    exe_lower == *b
                        || p.original_filename
                            .as_deref()
                            .map(|o| o.eq_ignore_ascii_case(b))
                            .unwrap_or(false)
                })
            });

        let titles_lower: Vec<String> = block
            .rule
            .blocked_window_titles
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let win_matching = !titles_lower.is_empty()
            && windows.iter().any(|w| {
                let tl = w.title.to_ascii_lowercase();
                titles_lower.iter().any(|t| tl.contains(t.as_str()))
            });

        let yt_matching = block.rule.youtube.is_some() && yt_active;
        let web_matching = block.rule.websites.as_ref().is_some_and(|w| {
            !active_hosts_from_ext.is_empty()
                && active_hosts_from_ext.iter().any(|h| match w.mode {
                    BlockMode::Blocklist => w.domains.iter().any(|d| host_matches_domain(h, d)),
                    BlockMode::Allowlist => !w.domains.iter().any(|d| host_matches_domain(h, d)),
                })
        });

        if app_running || win_matching || yt_matching || web_matching {
            active_ids.insert(block.id.clone());
        }
    }

    active_ids
}

/// Matches a process strictly against known browser `.exe` names (or PE `OriginalFilename`
/// for renamed browser binaries), never by generic Chromium flags (`--type=renderer`,
/// `--type=gpu-process`), DLLs, or standalone `ProductName` heuristics.
pub fn identify_known_browser(proc_info: &ProcessInfo) -> Option<BrowserSignature> {
    let exe_lower = proc_info.exe_name.to_ascii_lowercase();
    let orig_lower = proc_info
        .original_filename
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    // WebView2 is an embedded host control when inside EdgeWebView install dir, never a standalone browser.
    let path_lower = proc_info.full_path.to_ascii_lowercase();
    if (exe_lower == "msedgewebview2.exe" || orig_lower.as_deref() == Some("msedgewebview2.exe"))
        && path_lower.contains(r"\microsoft\edgewebview\")
    {
        return None;
    }

    if let Some(sig) = KNOWN_BROWSERS
        .iter()
        .find(|sig| exe_lower == sig.canonical_exe)
    {
        return Some(*sig);
    }

    if let Some(orig) = orig_lower.as_deref() {
        let matches: Vec<&BrowserSignature> = KNOWN_BROWSERS
            .iter()
            .filter(|sig| sig.original_filenames.iter().any(|o| orig == *o))
            .collect();
        if matches.is_empty() {
            return None;
        }
        if matches.len() > 1 {
            if let Some(prod) = proc_info
                .product_name
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
            {
                if let Some(disambiguated) = matches.iter().find(|sig| {
                    sig.product_names.iter().any(|p| {
                        prod.split(|c: char| !c.is_ascii_alphanumeric())
                            .filter(|w| !w.is_empty())
                            .collect::<Vec<_>>()
                            .windows(p.split_whitespace().count())
                            .any(|w| w.join(" ") == *p)
                    })
                }) {
                    return Some(**disambiguated);
                }
            }
        }
        return Some(*matches[0]);
    }

    None
}

fn chromium_child_type(cmdline: &str) -> Option<String> {
    let args = split_windows_cmdline(cmdline);
    let mut i = 1;
    while i < args.len() {
        let lower = args[i].to_ascii_lowercase();
        if let Some(val) = lower.strip_prefix("--type=") {
            return Some(val.to_string());
        }
        if lower == "--type" {
            if let Some(next) = args.get(i + 1) {
                return Some(next.to_ascii_lowercase());
            }
        }
        i += 1;
    }
    None
}

fn is_protected_chromium_child(cmdline: &str) -> bool {
    matches!(
        chromium_child_type(cmdline).as_deref(),
        Some("gpu-process" | "utility" | "crashpad-handler")
    )
}

fn is_system_or_shell_host(exe_name: &str) -> bool {
    let lower = exe_name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "explorer.exe"
            | "services.exe"
            | "svchost.exe"
            | "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "wt.exe"
            | "windowsterminal.exe"
            | "wininit.exe"
            | "winlogon.exe"
            | "smss.exe"
            | "csrss.exe"
            | "lsass.exe"
            | "conhost.exe"
            | "sihost.exe"
            | "taskhostw.exe"
            | "runtimebroker.exe"
    )
}

fn matches_blocked_exe(proc_info: &ProcessInfo, blocked_exes_lower: &[String]) -> bool {
    if blocked_exes_lower.is_empty() {
        return false;
    }
    let exe_lower = proc_info.exe_name.to_ascii_lowercase();
    blocked_exes_lower.iter().any(|b| {
        exe_lower == *b
            || proc_info
                .original_filename
                .as_deref()
                .map(|o| o.eq_ignore_ascii_case(b))
                .unwrap_or(false)
    })
}

fn find_app_root_parent<'a>(
    proc_info: &'a ProcessInfo,
    by_pid: &HashMap<u32, &'a ProcessInfo>,
) -> &'a ProcessInfo {
    let mut cur = proc_info;
    let mut visited = HashSet::new();
    visited.insert(cur.pid);

    while cur.parent_pid > 4 {
        let Some(&parent) = by_pid.get(&cur.parent_pid) else {
            break;
        };
        if !visited.insert(parent.pid) {
            break;
        }
        let same_exe = parent.exe_name.eq_ignore_ascii_case(&cur.exe_name);
        let cur_is_chromium_child = cur
            .cmdline
            .as_deref()
            .and_then(chromium_child_type)
            .is_some();
        if same_exe || (cur_is_chromium_child && !is_system_or_shell_host(&parent.exe_name)) {
            cur = parent;
        } else {
            break;
        }
    }

    cur
}

/// Evaluates all process, browser, CLI-arg, and window-title rules
/// against a snapshot of running processes and visible windows.
/// Pure and side-effect free so both live enforcement and `--dry-run` share the exact same logic.
pub fn evaluate_enforcement(
    rule: &EffectiveRule,
    processes: &[ProcessInfo],
    windows: &[WindowInfo],
    self_pid: u32,
) -> Vec<EnforcementAction> {
    if !rule.is_locked() {
        return Vec::new();
    }

    let mut actions = Vec::new();
    let mut terminated_pids = HashSet::new();
    let by_pid: HashMap<u32, &ProcessInfo> = processes.iter().map(|p| (p.pid, p)).collect();

    let blocked_exes_lower: Vec<String> = rule
        .blocked_exes
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let brave_is_locked = rule.has_browser_or_youtube_block()
        || blocked_exes_lower.iter().any(|e| e == "brave.exe");

    let browser_block_active = rule.has_browser_or_youtube_block();
    let mut browser_pids = HashSet::new();

    for proc_info in processes {
        if proc_info.pid <= 4 || proc_info.pid == self_pid {
            continue;
        }

        // 1. Direct blocked_exes match (by exe name OR PE OriginalFilename)
        if matches_blocked_exe(proc_info, &blocked_exes_lower) {
            terminated_pids.insert(proc_info.pid);
            actions.push(EnforcementAction::TerminateProcess {
                pid: proc_info.pid,
                exe: proc_info.exe_name.clone(),
                full_path: proc_info.full_path.clone(),
                reason: "matched blocked_exes".to_string(),
            });
            continue;
        }

        // 2. tor*.exe / brave_vpn* when Brave is locked
        if brave_is_locked && is_brave_companion_bypass(&proc_info.exe_name) {
            terminated_pids.insert(proc_info.pid);
            actions.push(EnforcementAction::TerminateProcess {
                pid: proc_info.pid,
                exe: proc_info.exe_name.clone(),
                full_path: proc_info.full_path.clone(),
                reason: "brave companion bypass (tor/brave_vpn)".to_string(),
            });
            continue;
        }

        // 3. Explicit known browser detection (strictly known browser exe / OriginalFilename)
        if let Some(sig) = identify_known_browser(proc_info) {
            browser_pids.insert(proc_info.pid);

            if browser_block_active && rule.restricts_browsers {
                let allowed_entry = rule.allowed_browsers.iter().find(|ab| {
                    ab.engine == sig.engine
                        && (ab.exe.eq_ignore_ascii_case(sig.canonical_exe)
                            || ab.exe.eq_ignore_ascii_case(&proc_info.exe_name))
                });

                match allowed_entry {
                    None => {
                        terminated_pids.insert(proc_info.pid);
                        actions.push(EnforcementAction::TerminateProcess {
                            pid: proc_info.pid,
                            exe: proc_info.exe_name.clone(),
                            full_path: proc_info.full_path.clone(),
                            reason: format!(
                                "browser '{}' ({:?}) not in allowed_browsers",
                                sig.canonical_exe, sig.engine
                            ),
                        });
                        continue;
                    }
                    Some(ab) => {
                        if let Some(cmdline) = &proc_info.cmdline {
                            if let Some(flag) = detect_bypass_flags(
                                ab.engine,
                                cmdline,
                                &ab.allowed_user_data_dirs,
                            ) {
                                terminated_pids.insert(proc_info.pid);
                                actions.push(EnforcementAction::TerminateProcess {
                                    pid: proc_info.pid,
                                    exe: proc_info.exe_name.clone(),
                                    full_path: proc_info.full_path.clone(),
                                    reason: format!("bypass CLI flag detected: {flag}"),
                                });
                                continue;
                            }
                        }
                    }
                }
            }
            continue;
        }

        // 4. Protect non-browser Electron/Chromium GPU, utility, and crashpad-handler child processes
        // unless their root parent executable is explicitly listed in `blocked_exes`.
        if proc_info
            .cmdline
            .as_deref()
            .is_some_and(is_protected_chromium_child)
        {
            let root = find_app_root_parent(proc_info, &by_pid);
            if matches_blocked_exe(root, &blocked_exes_lower)
                || matches_blocked_exe(proc_info, &blocked_exes_lower)
            {
                let reason =
                    if root.pid != proc_info.pid && matches_blocked_exe(root, &blocked_exes_lower) {
                        format!("root parent '{}' matched blocked_exes", root.exe_name)
                    } else {
                        "matched blocked_exes".to_string()
                    };
                terminated_pids.insert(proc_info.pid);
                actions.push(EnforcementAction::TerminateProcess {
                    pid: proc_info.pid,
                    exe: proc_info.exe_name.clone(),
                    full_path: proc_info.full_path.clone(),
                    reason,
                });
            }
            continue;
        }
    }

    // 5. Top-level window title & browser PiP window enforcement
    let blocked_titles_lower: Vec<String> = rule
        .blocked_window_titles
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    if !blocked_titles_lower.is_empty() || rule.block_pip {
        for win in windows {
            if win.pid == self_pid || terminated_pids.contains(&win.pid) {
                continue;
            }
            if by_pid
                .get(&win.pid)
                .map(|p| p.exe_name.eq_ignore_ascii_case("blocker-ui.exe"))
                .unwrap_or(false)
            {
                continue;
            }
            let title_lower = win.title.to_ascii_lowercase();
            if let Some(matched) = blocked_titles_lower.iter().find(|t| title_lower.contains(t.as_str())) {
                actions.push(EnforcementAction::CloseWindow {
                    hwnd: win.hwnd,
                    pid: win.pid,
                    title: win.title.clone(),
                    reason: format!("window title matched '{matched}'"),
                });
                continue;
            }
            if rule.block_pip
                && browser_pids.contains(&win.pid)
                && is_pip_window_title(&win.title)
            {
                actions.push(EnforcementAction::CloseWindow {
                    hwnd: win.hwnd,
                    pid: win.pid,
                    title: win.title.clone(),
                    reason: "picture-in-picture window blocked".to_string(),
                });
            }
        }
    }

    actions
}

/// Executes enforcement actions via `ProcessTerminator` and appends an audit record
/// for each kill or window close to `C:\ProgramData\Blocker\enforcer.log`.
pub fn execute_actions(terminator: &dyn ProcessTerminator, actions: &[EnforcementAction]) {
    if actions.is_empty() {
        return;
    }
    let logger = FileAuditLogger::default_system();
    execute_actions_with_audit(terminator, actions, None, &logger);
}

/// Executes enforcement actions via `ProcessTerminator` and logs each executed action
/// to the supplied `EnforcementAuditLogger` (using `proc_snapshot` when available or
/// best-effort live process inspection otherwise).
pub fn execute_actions_with_audit(
    terminator: &dyn ProcessTerminator,
    actions: &[EnforcementAction],
    proc_snapshot: Option<&[ProcessInfo]>,
    logger: &dyn EnforcementAuditLogger,
) {
    let proc_by_pid: Option<HashMap<u32, &ProcessInfo>> =
        proc_snapshot.map(|procs| procs.iter().map(|p| (p.pid, p)).collect());

    for action in actions {
        match action {
            EnforcementAction::TerminateProcess {
                pid,
                exe,
                full_path,
                reason,
            } => {
                let cmdline = proc_by_pid
                    .as_ref()
                    .and_then(|map| map.get(pid))
                    .and_then(|p| p.cmdline.clone())
                    .or_else(|| {
                        if proc_by_pid.is_none() {
                            crate::win_os::query_process_exe_and_cmdline(*pid).1
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| {
                        if full_path.is_empty() {
                            "-".to_string()
                        } else {
                            full_path.clone()
                        }
                    });

                if terminator.terminate_process(*pid).is_ok() {
                    let entry = EnforcementLogEntry {
                        timestamp: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
                        action: "KILL",
                        pid: *pid,
                        exe: exe.clone(),
                        cmdline,
                        title: None,
                        reason: reason.clone(),
                    };
                    let _ = logger.log_entry(&entry);
                }
            }
            EnforcementAction::CloseWindow {
                hwnd,
                pid,
                title,
                reason,
            } => {
                let (exe, cmdline) = if let Some(proc_info) =
                    proc_by_pid.as_ref().and_then(|map| map.get(pid))
                {
                    (
                        proc_info.exe_name.clone(),
                        proc_info
                            .cmdline
                            .clone()
                            .unwrap_or_else(|| "-".to_string()),
                    )
                } else if proc_by_pid.is_none() {
                    let (q_exe, q_cmd) = crate::win_os::query_process_exe_and_cmdline(*pid);
                    (
                        q_exe.unwrap_or_else(|| "-".to_string()),
                        q_cmd.unwrap_or_else(|| "-".to_string()),
                    )
                } else {
                    ("-".to_string(), "-".to_string())
                };

                if terminator.close_window(*hwnd).is_ok() {
                    let entry = EnforcementLogEntry {
                        timestamp: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
                        action: "CLOSE_WINDOW",
                        pid: *pid,
                        exe,
                        cmdline,
                        title: Some(title.clone()),
                        reason: reason.clone(),
                    };
                    let _ = logger.log_entry(&entry);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::schema::{AllowedBrowser, BlockMode, BlockRule, BrowserEngine, ExemptRenderer, YoutubeRule};
    use std::sync::Mutex;

    fn make_proc(
        pid: u32,
        parent_pid: u32,
        exe_name: &str,
        full_path: &str,
        cmdline: Option<&str>,
    ) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid,
            creation_time_100ns: 1,
            exe_name: exe_name.into(),
            full_path: full_path.into(),
            cmdline: cmdline.map(str::to_string),
            original_filename: None,
            product_name: None,
        }
    }

    #[derive(Default)]
    struct MockTerminator {
        killed_pids: Mutex<Vec<u32>>,
        closed_hwnds: Mutex<Vec<isize>>,
    }

    impl ProcessTerminator for MockTerminator {
        fn terminate_process(&self, pid: u32) -> io::Result<()> {
            self.killed_pids.lock().unwrap().push(pid);
            Ok(())
        }

        fn close_window(&self, hwnd: isize) -> io::Result<()> {
            self.closed_hwnds.lock().unwrap().push(hwnd);
            Ok(())
        }
    }

    #[test]
    fn enforces_renamed_browser_bypass_flags_without_killing_electron_renderers() {
        let rule = EffectiveRule::from_single_rule(
            &BlockRule {
                mode: BlockMode::Allowlist,
                blocked_exes: vec!["taskmgr.exe".into()],
                blocked_window_titles: vec!["Date & time".into()],
                allowed_browsers: vec![AllowedBrowser {
                    exe: "zen.exe".into(),
                    engine: BrowserEngine::Gecko,
                    allowed_user_data_dirs: vec![],
                }],
                exempt_renderer_exes: vec![ExemptRenderer {
                    exe: "Obsidian.exe".into(),
                    original_filename: Some("Obsidian.exe".into()),
                    path_contains: None,
                }],
                youtube: None,
                websites: None,
                block_pip: false,
            },
            3600,
        );

        let procs = vec![
            // Renamed chrome.exe should be caught by PE OriginalFilename
            ProcessInfo {
                pid: 100,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "stealth.exe".into(),
                full_path: r"C:\Temp\stealth.exe".into(),
                cmdline: Some(r#""C:\Temp\stealth.exe""#.into()),
                original_filename: Some("chrome.exe".into()),
                product_name: Some("Google Chrome".into()),
            },
            // Allowed zen.exe with -private-window should be terminated
            ProcessInfo {
                pid: 101,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "zen.exe".into(),
                full_path: r"C:\Program Files\Zen Browser\zen.exe".into(),
                cmdline: Some(r#""zen.exe" -private-window"#.into()),
                original_filename: Some("zen.exe".into()),
                product_name: Some("Zen".into()),
            },
            // Allowed zen.exe normal launch should NOT be terminated
            ProcessInfo {
                pid: 102,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "zen.exe".into(),
                full_path: r"C:\Program Files\Zen Browser\zen.exe".into(),
                cmdline: Some(r#""zen.exe""#.into()),
                original_filename: Some("zen.exe".into()),
                product_name: Some("Zen".into()),
            },
            // Obsidian.exe renderer should NOT be terminated
            ProcessInfo {
                pid: 103,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "Obsidian.exe".into(),
                full_path: r"C:\Users\U\AppData\Local\Programs\obsidian\Obsidian.exe".into(),
                cmdline: Some(r#""Obsidian.exe" --type=renderer"#.into()),
                original_filename: Some("Obsidian.exe".into()),
                product_name: Some("Obsidian".into()),
            },
            // Unlisted Electron renderer must NOT be terminated as an unverified browser
            ProcessInfo {
                pid: 104,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "rogue_electron.exe".into(),
                full_path: r"C:\Temp\rogue_electron.exe".into(),
                cmdline: Some(r#""rogue_electron.exe" --type=renderer"#.into()),
                original_filename: None,
                product_name: None,
            },
        ];

        let windows = vec![WindowInfo {
            hwnd: 999,
            pid: 500,
            title: "Date & time - Settings".into(),
        }];

        let actions = evaluate_enforcement(&rule, &procs, &windows, 9999);
        assert_eq!(actions.len(), 3);
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 100, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 101, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::CloseWindow { hwnd: 999, .. })));
        assert!(!actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 102 | 103 | 104, .. })));
    }

    #[test]
    fn does_not_classify_webview2_by_renderer_flag_and_enforces_renamed_firefox() {
        let rule = EffectiveRule::from_single_rule(
            &BlockRule {
                mode: BlockMode::Allowlist,
                blocked_exes: vec![],
                blocked_window_titles: vec!["Installed apps".into(), "Registry Editor".into()],
                allowed_browsers: vec![AllowedBrowser {
                    exe: "brave.exe".into(),
                    engine: BrowserEngine::Chromium,
                    allowed_user_data_dirs: vec![],
                }],
                exempt_renderer_exes: vec![],
                youtube: None,
                websites: None,
                block_pip: false,
            },
            3600,
        );

        let procs = vec![
            // Genuine system EdgeWebView2 -> never classified as browser
            ProcessInfo {
                pid: 200,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "msedgewebview2.exe".into(),
                full_path: r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\131.0\msedgewebview2.exe".into(),
                cmdline: Some(r#""msedgewebview2.exe" --type=renderer"#.into()),
                original_filename: Some("msedgewebview2.exe".into()),
                product_name: Some("Microsoft Edge WebView2".into()),
            },
            // WebView2 with --type=renderer is not classified as a browser by flags
            ProcessInfo {
                pid: 201,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "msedgewebview2.exe".into(),
                full_path: r"C:\Temp\msedgewebview2.exe".into(),
                cmdline: Some(r#""C:\Temp\msedgewebview2.exe" --type=renderer"#.into()),
                original_filename: Some("msedgewebview2.exe".into()),
                product_name: Some("Microsoft Edge WebView2".into()),
            },
            // Renamed Firefox -> caught by PE OriginalFilename
            ProcessInfo {
                pid: 202,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "calc_clone.exe".into(),
                full_path: r"C:\Users\U\Downloads\calc_clone.exe".into(),
                cmdline: Some(r#""calc_clone.exe""#.into()),
                original_filename: Some("firefox.exe".into()),
                product_name: None,
            },
        ];

        let wins = vec![
            WindowInfo {
                hwnd: 111,
                pid: 50,
                title: "Settings - Installed apps".into(),
            },
            WindowInfo {
                hwnd: 112,
                pid: 51,
                title: "Registry Editor".into(),
            },
        ];

        let actions = evaluate_enforcement(&rule, &procs, &wins, 9999);
        assert!(!actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 200 | 201, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 202, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::CloseWindow { hwnd: 111, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::CloseWindow { hwnd: 112, .. })));
    }

    #[test]
    fn antigravity_and_electron_children_not_killed_during_lock() {
        let rule = EffectiveRule::from_single_rule(
            &BlockRule {
                mode: BlockMode::Allowlist,
                blocked_exes: vec!["taskmgr.exe".into()],
                blocked_window_titles: vec![],
                allowed_browsers: vec![AllowedBrowser {
                    exe: "zen.exe".into(),
                    engine: BrowserEngine::Gecko,
                    allowed_user_data_dirs: vec![],
                }],
                exempt_renderer_exes: vec![],
                youtube: Some(YoutubeRule {
                    mode: BlockMode::Allowlist,
                    channel_ids: vec!["UC_allowed".into()],
                    handles: vec![],
                    block_home_feed: true,
                    block_shorts: true,
                    block_search: false,
                    block_embeds: true,
                    block_live: false,
                }),
                websites: None,
                block_pip: true,
            },
            3600,
        );

        let procs = vec![
            make_proc(10, 4, "explorer.exe", r"C:\Windows\explorer.exe", None),
            // Antigravity root + GPU, utility, crashpad, renderer children
            ProcessInfo {
                pid: 100,
                parent_pid: 10,
                creation_time_100ns: 1,
                exe_name: "antigravity.exe".into(),
                full_path: r"C:\Users\U\AppData\Local\Programs\Antigravity\antigravity.exe".into(),
                cmdline: Some(r#""C:\Users\U\AppData\Local\Programs\Antigravity\antigravity.exe""#.into()),
                original_filename: Some("electron.exe".into()),
                product_name: Some("Chromium".into()), // Must NOT be misclassified via ProductName
            },
            make_proc(
                101,
                100,
                "antigravity.exe",
                r"C:\Users\U\AppData\Local\Programs\Antigravity\antigravity.exe",
                Some(r#""antigravity.exe" --type=gpu-process --gpu-preferences=abc"#),
            ),
            make_proc(
                102,
                100,
                "antigravity.exe",
                r"C:\Users\U\AppData\Local\Programs\Antigravity\antigravity.exe",
                Some(r#""antigravity.exe" --type=utility --utility-sub-type=network.mojom.NetworkService"#),
            ),
            make_proc(
                103,
                100,
                "antigravity.exe",
                r"C:\Users\U\AppData\Local\Programs\Antigravity\antigravity.exe",
                Some(r#""antigravity.exe" --type=crashpad-handler --monitor-self"#),
            ),
            make_proc(
                104,
                100,
                "antigravity.exe",
                r"C:\Users\U\AppData\Local\Programs\Antigravity\antigravity.exe",
                Some(r#""antigravity.exe" --type=renderer --lang=en-US"#),
            ),
            // VS Code (Electron) root + children
            make_proc(
                110,
                10,
                "Code.exe",
                r"C:\Program Files\Microsoft VS Code\Code.exe",
                Some(r#""Code.exe""#),
            ),
            make_proc(
                111,
                110,
                "Code.exe",
                r"C:\Program Files\Microsoft VS Code\Code.exe",
                Some(r#""Code.exe" --type=gpu-process"#),
            ),
            make_proc(
                112,
                110,
                "Code.exe",
                r"C:\Program Files\Microsoft VS Code\Code.exe",
                Some(r#""Code.exe" --type=renderer"#),
            ),
            // Disallowed browser MUST still be caught
            make_proc(
                200,
                10,
                "chrome.exe",
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                Some(r#""chrome.exe""#),
            ),
        ];

        let wins = vec![
            WindowInfo {
                hwnd: 1,
                pid: 100,
                title: "Antigravity".into(),
            },
            // Even a "Picture in picture" titled window on a non-browser Electron app is not closed
            WindowInfo {
                hwnd: 2,
                pid: 104,
                title: "Picture in picture".into(),
            },
        ];

        let actions = evaluate_enforcement(&rule, &procs, &wins, 9999);
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            &actions[0],
            EnforcementAction::TerminateProcess { pid: 200, exe, .. } if exe == "chrome.exe"
        ));
    }

    #[test]
    fn protected_child_processes_terminated_only_when_root_parent_is_blocked() {
        let rule = EffectiveRule::from_single_rule(
            &BlockRule {
                mode: BlockMode::Blocklist,
                blocked_exes: vec!["discord.exe".into()],
                ..Default::default()
            },
            3600,
        );

        let procs = vec![
            make_proc(10, 4, "explorer.exe", r"C:\Windows\explorer.exe", None),
            // Blocked Electron app + GPU/utility/crashpad children
            make_proc(100, 10, "Discord.exe", r"C:\Apps\Discord.exe", Some(r#""Discord.exe""#)),
            make_proc(
                101,
                100,
                "Discord.exe",
                r"C:\Apps\Discord.exe",
                Some(r#""Discord.exe" --type=gpu-process"#),
            ),
            make_proc(
                102,
                100,
                "Discord.exe",
                r"C:\Apps\Discord.exe",
                Some(r#""Discord.exe" --type=utility"#),
            ),
            make_proc(
                103,
                101,
                "chrome_crashpad_handler.exe",
                r"C:\Apps\chrome_crashpad_handler.exe",
                Some(r#""chrome_crashpad_handler.exe" --type=crashpad-handler"#),
            ),
            // Unblocked Electron app + GPU/utility/crashpad children
            make_proc(200, 10, "antigravity.exe", r"C:\Apps\antigravity.exe", Some(r#""antigravity.exe""#)),
            make_proc(
                201,
                200,
                "antigravity.exe",
                r"C:\Apps\antigravity.exe",
                Some(r#""antigravity.exe" --type=gpu-process"#),
            ),
            make_proc(
                202,
                200,
                "antigravity.exe",
                r"C:\Apps\antigravity.exe",
                Some(r#""antigravity.exe" --type=utility"#),
            ),
            make_proc(
                203,
                200,
                "chrome_crashpad_handler.exe",
                r"C:\Apps\chrome_crashpad_handler.exe",
                Some(r#""chrome_crashpad_handler.exe" --type=crashpad-handler"#),
            ),
        ];

        let actions = evaluate_enforcement(&rule, &procs, &[], 9999);
        let killed: HashSet<u32> = actions
            .iter()
            .filter_map(|a| match a {
                EnforcementAction::TerminateProcess { pid, .. } => Some(*pid),
                _ => None,
            })
            .collect();
        assert_eq!(killed, HashSet::from([100, 101, 102, 103]));
    }

    #[test]
    fn explicit_browser_matching_covers_known_browsers_without_flags() {
        for exe in [
            "zen.exe",
            "firefox.exe",
            "librewolf.exe",
            "floorp.exe",
            "chrome.exe",
            "msedge.exe",
            "brave.exe",
            "vivaldi.exe",
            "opera.exe",
        ] {
            let p = make_proc(10, 1, exe, &format!(r"C:\Browsers\{exe}"), None);
            assert!(
                identify_known_browser(&p).is_some(),
                "expected known browser '{exe}' to match"
            );
        }

        // Electron/custom app with Chromium flags or browser-like ProductName must NOT match
        let electron = ProcessInfo {
            pid: 20,
            parent_pid: 1,
            creation_time_100ns: 1,
            exe_name: "antigravity.exe".into(),
            full_path: r"C:\Apps\antigravity.exe".into(),
            cmdline: Some(r#""antigravity.exe" --type=renderer --type=gpu-process"#.into()),
            original_filename: Some("electron.exe".into()),
            product_name: Some("Zen".into()),
        };
        assert!(identify_known_browser(&electron).is_none());
    }

    #[test]
    fn enforcement_audit_log_formats_and_rotates_at_max_bytes() {
        assert_eq!(ENFORCER_LOG_MAX_BYTES, 1024 * 1024);

        let temp_dir = std::env::temp_dir().join(format!(
            "deadbolt-audit-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let log_path = temp_dir.join("enforcer.log");
        let logger = FileAuditLogger::new(&log_path, 260);
        let terminator = MockTerminator::default();

        let procs = vec![
            make_proc(
                401,
                10,
                "chrome.exe",
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                Some(r#""chrome.exe" --incognito"#),
            ),
            make_proc(
                402,
                10,
                "ApplicationFrameHost.exe",
                r"C:\Windows\System32\ApplicationFrameHost.exe",
                Some(r#"C:\Windows\System32\ApplicationFrameHost.exe -Embedding"#),
            ),
        ];

        let actions = vec![
            EnforcementAction::TerminateProcess {
                pid: 401,
                exe: "chrome.exe".into(),
                full_path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                reason: "bypass CLI flag detected: --incognito".into(),
            },
            EnforcementAction::CloseWindow {
                hwnd: 0x1234,
                pid: 402,
                title: "Settings\nRegistry Editor".into(),
                reason: "window title matched 'registry editor'".into(),
            },
        ];

        execute_actions_with_audit(&terminator, &actions, Some(&procs), &logger);
        assert_eq!(*terminator.killed_pids.lock().unwrap(), vec![401]);
        assert_eq!(*terminator.closed_hwnds.lock().unwrap(), vec![0x1234]);

        // Second batch should trigger rotation since max_bytes = 260
        execute_actions_with_audit(&terminator, &actions, Some(&procs), &logger);

        let active = fs::read_to_string(&log_path).expect("active enforcer.log exists");
        let rotated =
            fs::read_to_string(logger.rotated_path()).expect("rotated enforcer.log.1 exists");
        let combined = format!("{rotated}{active}");

        assert!(active.len() <= 260, "active log should stay capped at max_bytes");
        assert!(combined.contains("KILL | pid=401 | exe=\"chrome.exe\""));
        assert!(combined.contains("--incognito"));
        assert!(combined.contains("CLOSE_WINDOW | pid=402 | exe=\"ApplicationFrameHost.exe\""));
        assert!(combined.contains("title=\"Settings Registry Editor\""));
        assert!(combined.contains("rule=\"window title matched 'registry editor'\""));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn closes_browser_pip_windows_when_block_pip_enabled() {
        let rule = EffectiveRule::from_single_rule(
            &BlockRule {
                mode: BlockMode::Blocklist,
                block_pip: true,
                ..Default::default()
            },
            3600,
        );
        let procs = vec![
            ProcessInfo {
                pid: 300,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "chrome.exe".into(),
                full_path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                cmdline: None,
                original_filename: Some("chrome.exe".into()),
                product_name: Some("Google Chrome".into()),
            },
            ProcessInfo {
                pid: 301,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "notepad.exe".into(),
                full_path: r"C:\Windows\notepad.exe".into(),
                cmdline: None,
                original_filename: Some("notepad.exe".into()),
                product_name: None,
            },
        ];
        let wins = vec![
            WindowInfo {
                hwnd: 1,
                pid: 300,
                title: "Picture in picture".into(),
            },
            WindowInfo {
                hwnd: 2,
                pid: 300,
                title: "Picture-in-Picture - Google Chrome".into(), // normal tab must NOT close
            },
            WindowInfo {
                hwnd: 3,
                pid: 301,
                title: "Picture in picture".into(), // non-browser app must NOT close
            },
        ];
        let actions = evaluate_enforcement(&rule, &procs, &wins, 9999);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], EnforcementAction::CloseWindow { hwnd: 1, .. }));
    }

    #[test]
    fn parses_and_reads_recent_activity_log_across_rotation() {
        let temp_dir =
            std::env::temp_dir().join(format!("deadbolt_log_read_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();
        let log_path = temp_dir.join("enforcer.log");
        let logger = FileAuditLogger::new(&log_path, 350);

        let e1 = EnforcementLogEntry {
            timestamp: "2026-12-12T08:00:00Z".into(),
            action: "KILL",
            pid: 100,
            exe: "steam.exe".into(),
            cmdline: "steam.exe".into(),
            title: None,
            reason: "blocked_exes matched 'steam.exe'".into(),
        };
        let e2 = EnforcementLogEntry {
            timestamp: "2026-12-12T08:01:00Z".into(),
            action: "CLOSE_WINDOW",
            pid: 200,
            exe: "zen.exe".into(),
            cmdline: "zen.exe".into(),
            title: Some("Picture in picture".into()),
            reason: "PiP window closed".into(),
        };
        logger.log_entry(&e1).unwrap();
        logger.log_entry(&e1).unwrap();
        logger.log_entry(&e2).unwrap();

        let recent = read_recent_activity_log(&log_path, &logger.rotated_path(), 10);
        assert!(recent.len() >= 2);
        assert_eq!(recent[0].action, "CLOSE_WINDOW");
        assert_eq!(recent[0].title.as_deref(), Some("Picture in picture"));
        assert_eq!(recent.last().unwrap().exe, "steam.exe");

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
