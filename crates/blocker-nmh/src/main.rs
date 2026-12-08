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
use shared::protocol::{read_frame, write_frame, HbClientMessage, HbServerMessage};
use shared::PIPE_HEARTBEAT;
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
    }
    msg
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
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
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

fn run_bridge<R, W>(
    mut stdin_r: R,
    mut stdout_w: W,
    mut pipe: WinPipeStream,
    ancestor: Arc<BrowserAncestor>,
) -> Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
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
            let is_hello = matches!(msg, HbClientMessage::Hello { .. });
            let bound = attach_verified_browser(msg, &ancestor);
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
    run_bridge(stdin, stdout, pipe, Arc::new(ancestor))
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
}
