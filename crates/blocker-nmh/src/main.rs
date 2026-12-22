use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use shared::browser::identify_browser;
use shared::os::{ProcessEnumerator, ProcessInfo};
use shared::pipe::WinPipeStream;
use shared::protocol::{
    build_sync_from_status, read_frame, write_frame, AdminRequest, AdminResponse, HbClientMessage,
    HbServerMessage,
};
use shared::{PIPE_ADMIN, PIPE_HEARTBEAT};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE, MAX_PATH};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserAncestor {
    pub root_pid: u32,
    pub browser_exe: String,
}

/// Walks the process parent chain upward from `nmh_pid` to locate the highest contiguous
/// verified browser ancestor process, guarding against PID reuse via creation timestamps.
pub fn resolve_root_browser_pid(
    nmh_pid: u32,
    processes: &[ProcessInfo],
) -> Option<BrowserAncestor> {
    let by_pid: HashMap<u32, &ProcessInfo> = processes.iter().map(|p| (p.pid, p)).collect();
    let self_proc = by_pid.get(&nmh_pid)?;

    let mut cur_pid = self_proc.parent_pid;
    let mut cur_child_ctime = self_proc.creation_time_100ns;
    let mut best_browser: Option<BrowserAncestor> = None;

    for _ in 0..16 {
        if cur_pid <= 4 {
            break;
        }
        let Some(parent) = by_pid.get(&cur_pid) else {
            break;
        };
        // Guard against PID reuse: parent must have been created at or before child
        if parent.creation_time_100ns != 0
            && cur_child_ctime != 0
            && parent.creation_time_100ns > cur_child_ctime
        {
            break;
        }

        if let Some(sig) = identify_browser(parent) {
            best_browser = Some(BrowserAncestor {
                root_pid: parent.pid,
                browser_exe: sig.canonical_exe.to_string(),
            });
            cur_child_ctime = parent.creation_time_100ns;
            cur_pid = parent.parent_pid;
        } else {
            // Reached a non-browser ancestor (e.g., explorer.exe or services.exe)
            break;
        }
    }

    best_browser
}

struct NmhProcessEnumerator;

fn utf16_to_string(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    OsString::from_wide(&slice[..end])
        .to_string_lossy()
        .into_owned()
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

impl ProcessEnumerator for NmhProcessEnumerator {
    fn enumerate_processes(&self) -> io::Result<Vec<ProcessInfo>> {
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut list = Vec::new();
        let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
        while ok != 0 {
            let pid = entry.th32ProcessID;
            let parent_pid = entry.th32ParentProcessID;
            let exe_name = utf16_to_string(&entry.szExeFile);
            let mut full_path = String::new();
            let mut creation_time_100ns = 0u64;

            if pid > 4 {
                let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if !h.is_null() {
                    let mut buf = vec![0u16; MAX_PATH as usize * 4];
                    let mut len = buf.len() as u32;
                    if unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } != 0
                    {
                        full_path = utf16_to_string(&buf[..len as usize]);
                    }
                    let mut c = unsafe { zeroed() };
                    let mut e = unsafe { zeroed() };
                    let mut k = unsafe { zeroed() };
                    let mut u = unsafe { zeroed() };
                    if unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) } != 0 {
                        creation_time_100ns = filetime_to_u64(c);
                    }
                    unsafe { CloseHandle(h) };
                }
            }

            list.push(ProcessInfo {
                pid,
                parent_pid,
                creation_time_100ns,
                exe_name,
                full_path,
                cmdline: None,
                original_filename: None,
                product_name: None,
            });
            ok = unsafe { Process32NextW(snap, &mut entry) };
        }
        unsafe { CloseHandle(snap) };
        Ok(list)
    }
}

fn connect_hb_pipe(pipe_name: &str) -> io::Result<WinPipeStream> {
    for _ in 0..10 {
        if let Ok(pipe) = WinPipeStream::connect_client(pipe_name) {
            return Ok(pipe);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    WinPipeStream::connect_client(pipe_name)
}

trait HbPipe: Read + Write {
    fn peek_available(&self) -> io::Result<u32>;
}

impl HbPipe for WinPipeStream {
    fn peek_available(&self) -> io::Result<u32> {
        WinPipeStream::peek_available(self)
    }
}

trait AdminPipeClient: Send + Sync {
    fn send_request(&self, req: &AdminRequest) -> std::result::Result<AdminResponse, String>;
}

struct WinAdminPipeClient;

impl AdminPipeClient for WinAdminPipeClient {
    fn send_request(&self, req: &AdminRequest) -> std::result::Result<AdminResponse, String> {
        let mut stream = WinPipeStream::connect_client(PIPE_ADMIN)
            .map_err(|e| format!("failed to connect to {PIPE_ADMIN}: {e}"))?;
        write_frame(&mut stream, req).map_err(|e| format!("admin pipe write failed: {e}"))?;
        read_frame(&mut stream).map_err(|e| format!("admin pipe read failed: {e}"))
    }
}

fn attach_verified_browser(mut msg: HbClientMessage, ancestor: &BrowserAncestor) -> HbClientMessage {
    match &mut msg {
        HbClientMessage::Hello {
            root_browser_pid,
            browser_exe,
            ..
        }
        | HbClientMessage::Pong {
            root_browser_pid,
            browser_exe,
            ..
        } => {
            *root_browser_pid = ancestor.root_pid;
            *browser_exe = ancestor.browser_exe.clone();
        }
        HbClientMessage::StartBlock { .. }
        | HbClientMessage::StartQuickLock { .. }
        | HbClientMessage::RequestSync { .. }
        | HbClientMessage::ExtendBlock { .. }
        | HbClientMessage::BlockSite { .. }
        | HbClientMessage::BlockYoutubeChannel { .. }
        | HbClientMessage::OpenUi { .. } => {}
    }
    msg
}

fn launch_desktop_ui() -> std::result::Result<String, String> {
    let exe_path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("blocker-ui.exe")));
    let Some(ui_exe) = exe_path.filter(|p| p.exists()) else {
        return Err("blocker-ui.exe not found next to blocker-nmh.exe".to_string());
    };
    std::process::Command::new(&ui_exe)
        .spawn()
        .map(|_| "Launched Deadbolt desktop app".to_string())
        .map_err(|e| format!("Failed launching Deadbolt UI: {e}"))
}

fn forward_admin_command<W: Write>(
    msg: HbClientMessage,
    admin: &dyn AdminPipeClient,
    stdout_w: &mut W,
) -> io::Result<()> {
    let (action, request_id, admin_req) = match msg {
        HbClientMessage::StartBlock {
            block_id,
            duration_secs,
            request_id,
        } => (
            "start_block",
            request_id,
            AdminRequest::StartBlock {
                block_id,
                duration_secs,
            },
        ),
        HbClientMessage::StartQuickLock {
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
            request_id,
        } => (
            "start_quick_lock",
            request_id,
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
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            },
        ),
        HbClientMessage::ExtendBlock {
            block_id,
            add_seconds,
            request_id,
        } => (
            "extend_block",
            request_id,
            AdminRequest::ExtendBlock {
                block_id,
                add_seconds,
            },
        ),
        HbClientMessage::BlockSite {
            domain,
            duration_secs,
            until_utc,
            request_id,
        } => (
            "block_site",
            request_id,
            AdminRequest::StartQuickLock {
                duration_secs,
                until_utc,
                name: None,
                domains: vec![domain],
                block_shorts: Some(false),
                block_home_feed: Some(false),
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: Vec::new(),
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: true,
            },
        ),
        HbClientMessage::BlockYoutubeChannel {
            channel_id,
            handle,
            duration_secs,
            until_utc,
            request_id,
        } => {
            let mut yt_channels = Vec::new();
            if let Some(id) = channel_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                yt_channels.push(id);
            }
            if let Some(h) = handle.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                yt_channels.push(h);
            }
            if yt_channels.is_empty() {
                let err_ack = HbServerMessage::CommandResult {
                    request_id,
                    action: "block_youtube_channel".to_string(),
                    ok: false,
                    message: "channel_id or handle is required".to_string(),
                    rules_version: None,
                };
                write_frame(stdout_w, &err_ack)?;
                return Ok(());
            }
            (
                "block_youtube_channel",
                request_id,
                AdminRequest::StartQuickLock {
                    duration_secs,
                    until_utc,
                    name: None,
                    domains: Vec::new(),
                    block_shorts: Some(false),
                    block_home_feed: Some(false),
                    block_search: None,
                    block_live: None,
                    block_pip: false,
                    yt_channels,
                    unlock_method: None,
                    block_taskmgr: None,
                    allow_zero_extend_when_locked: true,
                },
            )
        }
        HbClientMessage::OpenUi { request_id } => {
            let ack = match launch_desktop_ui() {
                Ok(message) => HbServerMessage::CommandResult {
                    request_id,
                    action: "open_ui".to_string(),
                    ok: true,
                    message,
                    rules_version: None,
                },
                Err(message) => HbServerMessage::CommandResult {
                    request_id,
                    action: "open_ui".to_string(),
                    ok: false,
                    message,
                    rules_version: None,
                },
            };
            write_frame(stdout_w, &ack)?;
            return Ok(());
        }
        HbClientMessage::RequestSync { request_id } => {
            ("request_sync", request_id, AdminRequest::GetStatus)
        }
        HbClientMessage::Hello { .. } | HbClientMessage::Pong { .. } => return Ok(()),
    };

    match admin.send_request(&admin_req) {
        Ok(AdminResponse::Ok { message, status }) => {
            let sync = build_sync_from_status(&status);
            write_frame(stdout_w, &sync)?;
            let ack = HbServerMessage::CommandResult {
                request_id,
                action: action.to_string(),
                ok: true,
                message,
                rules_version: Some(status.rules_version),
            };
            write_frame(stdout_w, &ack)?;
        }
        Ok(AdminResponse::Status { status }) => {
            let sync = build_sync_from_status(&status);
            write_frame(stdout_w, &sync)?;
            if action != "request_sync" {
                let ack = HbServerMessage::CommandResult {
                    request_id,
                    action: action.to_string(),
                    ok: true,
                    message: "ok".to_string(),
                    rules_version: Some(status.rules_version),
                };
                write_frame(stdout_w, &ack)?;
            }
        }
        Ok(AdminResponse::Error { message }) => {
            let err_ack = HbServerMessage::CommandResult {
                request_id,
                action: action.to_string(),
                ok: false,
                message,
                rules_version: None,
            };
            write_frame(stdout_w, &err_ack)?;
        }
        Ok(AdminResponse::UnlockChallenge { .. }) | Ok(AdminResponse::ActivityLog { .. }) => {
            let err_ack = HbServerMessage::CommandResult {
                request_id,
                action: action.to_string(),
                ok: false,
                message: "unexpected unlock challenge response".to_string(),
                rules_version: None,
            };
            write_frame(stdout_w, &err_ack)?;
        }
        Err(err) => {
            log_nmh(&format!("admin forward error ({action}): {err}"));
            let err_ack = HbServerMessage::CommandResult {
                request_id,
                action: action.to_string(),
                ok: false,
                message: err,
                rules_version: None,
            };
            write_frame(stdout_w, &err_ack)?;
        }
    }
    Ok(())
}

fn log_nmh(msg: &str) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{ts}] [blocker-nmh] {msg}");
    eprintln!("{line}");

    let primary = std::path::PathBuf::from(shared::STATE_DIR).join("nmh.log");
    let try_append = |p: &std::path::Path| -> io::Result<()> {
        const MAX_NMH_LOG_BYTES: u64 = 512 * 1024;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if let Ok(meta) = std::fs::metadata(p) {
            if meta.len() >= MAX_NMH_LOG_BYTES {
                let rotated = p.with_extension("log.1");
                let _ = std::fs::remove_file(&rotated);
                let _ = std::fs::rename(p, &rotated);
            }
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)?;
        writeln!(f, "{line}")
    };

    if try_append(&primary).is_err() {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let fallback = std::path::PathBuf::from(local)
                .join("Deadbolt")
                .join("nmh.log");
            let _ = try_append(&fallback);
        }
    }
}

fn run_bridge<R, W, P>(
    mut stdin_r: R,
    mut stdout_w: W,
    mut pipe: P,
    admin: &dyn AdminPipeClient,
    ancestor: Arc<BrowserAncestor>,
) -> Result<()>
where
    R: Read + Send + 'static,
    W: Write,
    P: HbPipe,
{
    let (stdin_tx, stdin_rx) = std::sync::mpsc::channel::<HbClientMessage>();
    let stdin_reader = std::thread::spawn(move || loop {
        match read_frame::<_, HbClientMessage>(&mut stdin_r) {
            Ok(msg) => {
                if stdin_tx.send(msg).is_err() {
                    break;
                }
            }
            Err(e) => {
                log_nmh(&format!("stdin read_frame ended: {e}"));
                break;
            }
        }
    });

    // Single-threaded PeekNamedPipe loop owning `pipe` exclusively so writes never block behind ReadFile.
    loop {
        while let Ok(msg) = stdin_rx.try_recv() {
            match msg {
                HbClientMessage::StartBlock { .. }
                | HbClientMessage::StartQuickLock { .. }
                | HbClientMessage::RequestSync { .. }
                | HbClientMessage::ExtendBlock { .. }
                | HbClientMessage::BlockSite { .. }
                | HbClientMessage::BlockYoutubeChannel { .. }
                | HbClientMessage::OpenUi { .. } => {
                    if let Err(e) = forward_admin_command(msg, admin, &mut stdout_w) {
                        log_nmh(&format!("stdout write_frame error on admin command: {e}"));
                        return Ok(());
                    }
                }
                other => {
                    let is_hello = matches!(other, HbClientMessage::Hello { .. });
                    let bound = attach_verified_browser(other, &ancestor);
                    if is_hello {
                        log_nmh(&format!(
                            "forwarding initial hello for root_pid={} browser_exe={}",
                            ancestor.root_pid, ancestor.browser_exe
                        ));
                    }
                    if let Err(e) = write_frame(&mut pipe, &bound) {
                        log_nmh(&format!("pipe write error: {e}"));
                        return Ok(());
                    }
                }
            }
        }

        match pipe.peek_available() {
            Ok(avail) if avail >= 4 => match read_frame::<_, HbServerMessage>(&mut pipe) {
                Ok(msg) => {
                    if let Err(e) = write_frame(&mut stdout_w, &msg) {
                        log_nmh(&format!("stdout write_frame error: {e}"));
                        break;
                    }
                }
                Err(e) => {
                    log_nmh(&format!("pipe read_frame ended: {e}"));
                    break;
                }
            },
            Ok(_) => {
                if stdin_reader.is_finished() && stdin_rx.try_recv().is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                log_nmh(&format!("PeekNamedPipe disconnected: {e}"));
                break;
            }
        }
    }

    Ok(())
}

fn main() -> Result<()> {
    let my_pid = unsafe { GetCurrentProcessId() };
    let procs = match NmhProcessEnumerator.enumerate_processes() {
        Ok(p) => p,
        Err(e) => {
            log_nmh(&format!("enumerate_processes failed (pid={my_pid}): {e}"));
            return Err(e).context("failed to enumerate processes");
        }
    };

    let ancestor = resolve_root_browser_pid(my_pid, &procs);
    let ancestor = match ancestor {
        Some(a) => {
            log_nmh(&format!(
                "started pid={my_pid}, resolved root_pid={} browser_exe={}",
                a.root_pid, a.browser_exe
            ));
            a
        }
        None => {
            #[cfg(feature = "dev-bypass")]
            {
                log_nmh(&format!("dev-bypass active for pid={my_pid}"));
                BrowserAncestor {
                    root_pid: my_pid,
                    browser_exe: "dev-bypass.exe".to_string(),
                }
            }
            #[cfg(not(feature = "dev-bypass"))]
            {
                let err_msg = format!(
                    "refusing to run pid={my_pid}: not spawned by a recognized browser process"
                );
                log_nmh(&err_msg);
                bail!("{err_msg}");
            }
        }
    };

    let pipe = match connect_hb_pipe(PIPE_HEARTBEAT) {
        Ok(p) => {
            log_nmh("connected to \\\\.\\pipe\\BlockerHB");
            p
        }
        Err(e) => {
            log_nmh(&format!("failed to connect to BlockerHB pipe: {e}"));
            return Err(e).context("failed to connect to BlockerHB pipe");
        }
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    run_bridge(stdin, stdout, pipe, &WinAdminPipeClient, Arc::new(ancestor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_entry(pid: u32, ppid: u32, ctime: u64, exe: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: ppid,
            creation_time_100ns: ctime,
            exe_name: exe.into(),
            full_path: format!(r"C:\Program Files\Browser\{exe}"),
            cmdline: None,
            original_filename: Some(exe.into()),
            product_name: None,
        }
    }

    #[test]
    fn resolves_root_browser_ancestor_across_helpers() {
        let procs = vec![
            proc_entry(10, 4, 100, "explorer.exe"),
            proc_entry(100, 10, 200, "zen.exe"),
            proc_entry(200, 100, 250, "zen.exe"), // helper/broker process
            proc_entry(300, 200, 300, "blocker-nmh.exe"),
        ];
        let anc = resolve_root_browser_pid(300, &procs).expect("must find root zen.exe");
        assert_eq!(anc.root_pid, 100);
        assert_eq!(anc.browser_exe, "zen.exe");

        // Direct Zen.exe -> blocker-nmh.exe without PE OriginalFilename
        let zen_direct = vec![
            ProcessInfo {
                pid: 10,
                parent_pid: 4,
                creation_time_100ns: 100,
                exe_name: "explorer.exe".into(),
                full_path: r"C:\Windows\explorer.exe".into(),
                cmdline: None,
                original_filename: None,
                product_name: None,
            },
            ProcessInfo {
                pid: 400,
                parent_pid: 10,
                creation_time_100ns: 200,
                exe_name: "Zen.exe".into(),
                full_path: r"C:\Program Files\Zen Browser\zen.exe".into(),
                cmdline: None,
                original_filename: None,
                product_name: None,
            },
            ProcessInfo {
                pid: 401,
                parent_pid: 400,
                creation_time_100ns: 250,
                exe_name: "blocker-nmh.exe".into(),
                full_path: r"C:\Program Files\Blocker\blocker-nmh.exe".into(),
                cmdline: None,
                original_filename: None,
                product_name: None,
            },
        ];
        let zen_anc = resolve_root_browser_pid(401, &zen_direct).expect("must resolve Zen.exe");
        assert_eq!(zen_anc.root_pid, 400);
        assert_eq!(zen_anc.browser_exe, "zen.exe");
    }

    #[test]
    fn rejects_pid_reuse_and_non_browser_parent() {
        // Parent PID 100 has creation time AFTER child PID 200 (PID reuse!)
        let reused = vec![
            proc_entry(100, 10, 999, "zen.exe"),
            proc_entry(200, 100, 250, "zen.exe"),
            proc_entry(300, 200, 300, "blocker-nmh.exe"),
        ];
        // Stops before PID 100 because ctime 999 > 250; resolves 200 (not spoofed 100)
        let anc = resolve_root_browser_pid(300, &reused).unwrap();
        assert_eq!(anc.root_pid, 200);

        // Non-browser direct parent -> None
        let non_browser = vec![
            proc_entry(50, 10, 100, "pwsh.exe"),
            proc_entry(300, 50, 200, "blocker-nmh.exe"),
        ];
        assert!(resolve_root_browser_pid(300, &non_browser).is_none());
    }

    struct MockAdminClient {
        requests: std::sync::Mutex<Vec<AdminRequest>>,
        response: std::sync::Mutex<std::result::Result<AdminResponse, String>>,
    }

    impl AdminPipeClient for MockAdminClient {
        fn send_request(&self, req: &AdminRequest) -> std::result::Result<AdminResponse, String> {
            self.requests.lock().unwrap().push(req.clone());
            self.response.lock().unwrap().clone()
        }
    }

    struct MockHbPipe {
        written: Vec<u8>,
    }

    impl Read for MockHbPipe {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for MockHbPipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl HbPipe for MockHbPipe {
        fn peek_available(&self) -> io::Result<u32> {
            Ok(0)
        }
    }

    fn sample_status() -> shared::protocol::ServiceStatus {
        use shared::schema::{BlockProfile, BlockRule, EffectiveRule, LockType, UnlockMethod};
        let block = BlockProfile {
            id: "quick-lock".into(),
            name: "Quick Lock".into(),
            enabled: true,
            rule: BlockRule::default(),
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 1800,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };
        shared::protocol::ServiceStatus {
            rules_version: 5,
            locked: true,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            blocks: vec![block],
            effective_rule: EffectiveRule {
                locked: true,
                remaining_monotonic_secs: 1800,
                ..Default::default()
            },
            browser_heartbeats: Vec::new(),
            bypass_tokens: 1,
            next_bypass_token_in_secs: None,
        }
    }

    #[test]
    fn forwards_start_block_and_quick_lock_and_emits_sync_plus_ack() {
        let admin = MockAdminClient {
            requests: std::sync::Mutex::new(Vec::new()),
            response: std::sync::Mutex::new(Ok(AdminResponse::Ok {
                message: "started quick lock for 1800s".into(),
                status: sample_status(),
            })),
        };

        let mut stdin_bytes = Vec::new();
        write_frame(
            &mut stdin_bytes,
            &HbClientMessage::Hello {
                ext_id: shared::GECKO_EXT_ID.into(),
                rules_version: 1,
                root_browser_pid: 0,
                browser_exe: String::new(),
            },
        )
        .unwrap();
        write_frame(
            &mut stdin_bytes,
            &HbClientMessage::StartQuickLock {
                duration_secs: 1800,
                until_utc: None,
                name: Some("Sprint".into()),
                domains: vec!["reddit.com".into()],
                block_shorts: Some(true),
                block_home_feed: None,
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: Vec::new(),
                request_id: Some("req-ql".into()),
            },
        )
        .unwrap();
        write_frame(
            &mut stdin_bytes,
            &HbClientMessage::StartBlock {
                block_id: "study".into(),
                duration_secs: None,
                request_id: Some("req-sb".into()),
            },
        )
        .unwrap();

        let mut stdout_bytes = Vec::new();
        let pipe = MockHbPipe {
            written: Vec::new(),
        };
        let ancestor = Arc::new(BrowserAncestor {
            root_pid: 4242,
            browser_exe: "zen.exe".into(),
        });

        // Use run_bridge via a pipe wrapper we can inspect? Actually MockHbPipe is moved into run_bridge,
        // so test run_bridge directly for stdin->stdout and forward_admin_command for error paths.
        run_bridge(
            io::Cursor::new(stdin_bytes),
            &mut stdout_bytes,
            pipe,
            &admin,
            ancestor,
        )
        .unwrap();

        let sent = admin.requests.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(matches!(
            &sent[0],
            AdminRequest::StartQuickLock {
                duration_secs: 1800,
                ..
            }
        ));
        assert!(matches!(
            &sent[1],
            AdminRequest::StartBlock { block_id, .. } if block_id == "study"
        ));

        // stdout should contain: Sync + CommandResult (for StartQuickLock), then Sync + CommandResult (for StartBlock)
        let mut cur = io::Cursor::new(stdout_bytes);
        let m1: HbServerMessage = read_frame(&mut cur).unwrap();
        let m2: HbServerMessage = read_frame(&mut cur).unwrap();
        let m3: HbServerMessage = read_frame(&mut cur).unwrap();
        let m4: HbServerMessage = read_frame(&mut cur).unwrap();

        assert!(matches!(
            m1,
            HbServerMessage::Sync {
                rules_version: 5,
                ref profiles,
                ..
            } if profiles.len() == 1 && profiles[0].id == "quick-lock"
        ));
        assert_eq!(
            m2,
            HbServerMessage::CommandResult {
                request_id: Some("req-ql".into()),
                action: "start_quick_lock".into(),
                ok: true,
                message: "started quick lock for 1800s".into(),
                rules_version: Some(5),
            }
        );
        assert!(matches!(m3, HbServerMessage::Sync { rules_version: 5, .. }));
        assert_eq!(
            m4,
            HbServerMessage::CommandResult {
                request_id: Some("req-sb".into()),
                action: "start_block".into(),
                ok: true,
                message: "started quick lock for 1800s".into(),
                rules_version: Some(5),
            }
        );
    }

    #[test]
    fn forward_admin_command_returns_clean_error_ack_and_handles_request_sync() {
        let admin_err = MockAdminClient {
            requests: std::sync::Mutex::new(Vec::new()),
            response: std::sync::Mutex::new(Ok(AdminResponse::Error {
                message: "block 'missing' not found".into(),
            })),
        };
        let mut out = Vec::new();
        forward_admin_command(
            HbClientMessage::StartBlock {
                block_id: "missing".into(),
                duration_secs: None,
                request_id: Some("r-err".into()),
            },
            &admin_err,
            &mut out,
        )
        .unwrap();
        let mut cur = io::Cursor::new(out);
        let msg: HbServerMessage = read_frame(&mut cur).unwrap();
        assert_eq!(
            msg,
            HbServerMessage::CommandResult {
                request_id: Some("r-err".into()),
                action: "start_block".into(),
                ok: false,
                message: "block 'missing' not found".into(),
                rules_version: None,
            }
        );

        let admin_sync = MockAdminClient {
            requests: std::sync::Mutex::new(Vec::new()),
            response: std::sync::Mutex::new(Ok(AdminResponse::Status {
                status: sample_status(),
            })),
        };
        let mut out_sync = Vec::new();
        forward_admin_command(
            HbClientMessage::RequestSync {
                request_id: Some("r-sync".into()),
            },
            &admin_sync,
            &mut out_sync,
        )
        .unwrap();
        let mut cur_sync = io::Cursor::new(out_sync);
        let sync_msg: HbServerMessage = read_frame(&mut cur_sync).unwrap();
        assert!(matches!(
            sync_msg,
            HbServerMessage::Sync {
                rules_version: 5,
                ref profiles,
                ..
            } if profiles.len() == 1
        ));

        // ExtendBlock and BlockSite forward cleanly to AdminRequest
        let mut out_ext = Vec::new();
        forward_admin_command(
            HbClientMessage::ExtendBlock {
                block_id: "quick-lock".into(),
                add_seconds: 900,
                request_id: Some("r-ext".into()),
            },
            &admin_sync,
            &mut out_ext,
        )
        .unwrap();
        let mut out_site = Vec::new();
        forward_admin_command(
            HbClientMessage::BlockSite {
                domain: "reddit.com".into(),
                duration_secs: 1800,
                until_utc: None,
                request_id: Some("r-site".into()),
            },
            &admin_sync,
            &mut out_site,
        )
        .unwrap();
        let reqs = admin_sync.requests.lock().unwrap();
        assert!(matches!(
            &reqs[1],
            AdminRequest::ExtendBlock {
                block_id,
                add_seconds: 900
            } if block_id == "quick-lock"
        ));
        assert!(matches!(
            &reqs[2],
            AdminRequest::StartQuickLock {
                duration_secs: 1800,
                allow_zero_extend_when_locked: true,
                domains,
                ..
            } if domains == &vec!["reddit.com".to_string()]
        ));
    }

    #[test]
    fn forwards_youtube_channel_and_until_date_quick_lock_and_block_site() {
        let decode_json_msg = |json: &str| -> HbClientMessage {
            let bytes = json.as_bytes();
            let mut framed = Vec::with_capacity(4 + bytes.len());
            framed.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            framed.extend_from_slice(bytes);
            read_frame(&mut io::Cursor::new(framed)).unwrap()
        };

        let msg_yt = decode_json_msg(
            r#"{"type":"block_youtube_channel","channel_id":"UC1234567890123456789012","handle":"@distracting","duration_secs":0,"until_utc":"2026-12-22T23:59:00Z","request_id":"req-yt"}"#,
        );
        let target_utc = match &msg_yt {
            HbClientMessage::BlockYoutubeChannel { until_utc, .. } => *until_utc,
            other => panic!("unexpected msg: {other:?}"),
        };
        assert!(target_utc.is_some());

        let msg_ql = HbClientMessage::StartQuickLock {
            duration_secs: 0,
            until_utc: target_utc,
            name: Some("Deep Focus".into()),
            domains: vec!["reddit.com".into()],
            block_shorts: Some(false),
            block_home_feed: Some(false),
            block_search: Some(true),
            block_live: Some(true),
            block_pip: true,
            yt_channels: vec!["@test".into()],
            request_id: Some("req-ql".into()),
        };
        let msg_site = HbClientMessage::BlockSite {
            domain: "x.com".into(),
            duration_secs: 0,
            until_utc: target_utc,
            request_id: Some("req-site".into()),
        };

        let admin = MockAdminClient {
            requests: std::sync::Mutex::new(Vec::new()),
            response: std::sync::Mutex::new(Ok(AdminResponse::Ok {
                message: "ok".into(),
                status: sample_status(),
            })),
        };

        let mut stdin_bytes = Vec::new();
        write_frame(&mut stdin_bytes, &msg_yt).unwrap();
        write_frame(&mut stdin_bytes, &msg_ql).unwrap();
        write_frame(&mut stdin_bytes, &msg_site).unwrap();

        let mut stdout_bytes = Vec::new();
        let pipe = MockHbPipe {
            written: Vec::new(),
        };
        let ancestor = Arc::new(BrowserAncestor {
            root_pid: 4242,
            browser_exe: "zen.exe".into(),
        });

        run_bridge(
            io::Cursor::new(stdin_bytes),
            &mut stdout_bytes,
            pipe,
            &admin,
            ancestor,
        )
        .unwrap();

        let reqs = admin.requests.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        assert_eq!(
            reqs[0],
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                until_utc: target_utc,
                name: None,
                domains: Vec::new(),
                block_shorts: Some(false),
                block_home_feed: Some(false),
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: vec![
                    "UC1234567890123456789012".to_string(),
                    "@distracting".to_string(),
                ],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: true,
            }
        );
        assert_eq!(
            reqs[1],
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                until_utc: target_utc,
                name: Some("Deep Focus".into()),
                domains: vec!["reddit.com".into()],
                block_shorts: Some(false),
                block_home_feed: Some(false),
                block_search: Some(true),
                block_live: Some(true),
                block_pip: true,
                yt_channels: vec!["@test".into()],
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: false,
            }
        );
        assert_eq!(
            reqs[2],
            AdminRequest::StartQuickLock {
                duration_secs: 0,
                until_utc: target_utc,
                name: None,
                domains: vec!["x.com".into()],
                block_shorts: Some(false),
                block_home_feed: Some(false),
                block_search: None,
                block_live: None,
                block_pip: false,
                yt_channels: Vec::new(),
                unlock_method: None,
                block_taskmgr: None,
                allow_zero_extend_when_locked: true,
            }
        );

        let mut cur = io::Cursor::new(stdout_bytes);
        let _sync1: HbServerMessage = read_frame(&mut cur).unwrap();
        let ack1: HbServerMessage = read_frame(&mut cur).unwrap();
        assert_eq!(
            ack1,
            HbServerMessage::CommandResult {
                request_id: Some("req-yt".into()),
                action: "block_youtube_channel".into(),
                ok: true,
                message: "ok".into(),
                rules_version: Some(5),
            }
        );
    }
}
