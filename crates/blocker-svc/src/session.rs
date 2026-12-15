use std::ffi::OsStr;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shared::os::{ProcessEnumerator, WindowEnumerator};
use shared::protocol::{read_frame, write_frame, AdminRequest, AdminResponse};
use shared::PIPE_ADMIN;
use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, SecurityIdentification, TokenPrimary, TOKEN_ALL_ACCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTSGetActiveConsoleSessionId, WTSQueryUserToken,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
    PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::enforcer::{evaluate_enforcement, execute_actions};
use crate::ipc::WinPipeStream;
use crate::win_os::{WinProcessEnumerator, WinProcessTerminator, WinWindowEnumerator};

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Interactive user-session (`--session-agent`) loop:
/// Runs in Session 1+ (WinSta0\Default) so `EnumWindows` can inspect visible interactive windows
/// and issue `WM_CLOSE` when `blocker-svc` (Session 0) enforces `blocked_window_titles`.
pub fn run_session_agent_loop(stop_flag: Arc<AtomicBool>) {
    let proc_enum = WinProcessEnumerator::new();
    let win_enum = WinWindowEnumerator;
    let terminator = WinProcessTerminator;
    let self_pid = std::process::id();

    while !stop_flag.load(Ordering::SeqCst) {
        if let Ok(mut stream) = WinPipeStream::connect_client(PIPE_ADMIN) {
            if write_frame(&mut stream, &AdminRequest::GetStatus).is_ok() {
                if let Ok(AdminResponse::Status { status }) =
                    read_frame::<_, AdminResponse>(&mut stream)
                {
                    let eff = status.effective_rule;
                    if eff.is_locked() && (!eff.blocked_window_titles.is_empty() || eff.block_pip) {
                        if let Ok(wins) = win_enum.enumerate_windows() {
                            let procs = if eff.block_pip {
                                proc_enum.enumerate_processes().unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            let actions = evaluate_enforcement(&eff, &procs, &wins, self_pid);
                            execute_actions(&terminator, &actions);
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Supervises the `--session-agent` child process inside an anonymous Win32 Job Object
/// configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// Closing/dropping this supervisor immediately terminates any assigned child process.
pub struct SessionSupervisor {
    job_handle: HANDLE,
}

unsafe impl Send for SessionSupervisor {}
unsafe impl Sync for SessionSupervisor {}

impl SessionSupervisor {
    pub fn new() -> io::Result<Self> {
        let job_handle = unsafe { CreateJobObjectW(null(), null()) };
        if job_handle.is_null() {
            return Err(io::Error::last_os_error());
        }

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        let ok = unsafe {
            SetInformationJobObject(
                job_handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            unsafe { CloseHandle(job_handle) };
            return Err(err);
        }

        Ok(Self { job_handle })
    }

    /// # Safety
    /// `primary_token` must be a valid primary token handle from `DuplicateTokenEx`.
    pub unsafe fn spawn_session_agent(&self, self_exe: &Path, primary_token: HANDLE) -> io::Result<()> {
        let mut desktop = to_wide_null(r"winsta0\default");
        let mut cmdline = to_wide_null(&format!("\"{}\" --session-agent", self_exe.display()));

        let mut si: STARTUPINFOW = unsafe { zeroed() };
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop.as_mut_ptr();

        let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };
        let created = unsafe {
            CreateProcessAsUserW(
                primary_token,
                null(),
                cmdline.as_mut_ptr(),
                null(),
                null(),
                FALSE,
                CREATE_NO_WINDOW | CREATE_SUSPENDED,
                null(),
                null(),
                &si,
                &mut pi,
            )
        };
        if created == 0 {
            return Err(io::Error::last_os_error());
        }

        let assigned = unsafe { AssignProcessToJobObject(self.job_handle, pi.hProcess) };
        if assigned == 0 {
            let err = io::Error::last_os_error();
            unsafe {
                TerminateProcess(pi.hProcess, 1);
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
            }
            return Err(err);
        }

        unsafe {
            ResumeThread(pi.hThread);
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
        Ok(())
    }
}

impl Drop for SessionSupervisor {
    fn drop(&mut self) {
        if !self.job_handle.is_null() {
            unsafe { CloseHandle(self.job_handle) };
            self.job_handle = null_mut();
        }
    }
}

static SESSION_SUPERVISOR: Mutex<Option<SessionSupervisor>> = Mutex::new(None);

/// Closes and drops the supervised Job Object handle during `BlockerSvc` shutdown so any
/// assigned `--session-agent` child process terminates immediately.
#[allow(dead_code)]
pub fn shutdown_session_supervisor() {
    if let Ok(mut guard) = SESSION_SUPERVISOR.lock() {
        *guard = None;
    }
}

/// Ensures a `blocker-svc.exe --session-agent` process is running inside the active console
/// session (`WTSGetActiveConsoleSessionId`), respawning it if closed.
pub fn ensure_session_agent_running(self_exe: &Path, proc_enum: &dyn ProcessEnumerator) {
    let procs = match proc_enum.enumerate_processes() {
        Ok(p) => p,
        Err(_) => return,
    };

    let expected_exe = self_exe.to_string_lossy();
    let already_running = procs.iter().any(|p| {
        p.exe_name.eq_ignore_ascii_case("blocker-svc.exe")
            && p.full_path.eq_ignore_ascii_case(&expected_exe)
            && p.cmdline
                .as_deref()
                .map(|c| c.contains("--session-agent"))
                .unwrap_or(false)
    });
    if already_running {
        return;
    }

    let session_id = unsafe { WTSGetActiveConsoleSessionId() };
    if session_id == 0xFFFF_FFFF {
        return;
    }

    let mut user_token: HANDLE = null_mut();
    if unsafe { WTSQueryUserToken(session_id, &mut user_token) } == 0 {
        return;
    }

    let mut primary_token: HANDLE = null_mut();
    let dup_ok = unsafe {
        DuplicateTokenEx(
            user_token,
            TOKEN_ALL_ACCESS,
            null(),
            SecurityIdentification,
            TokenPrimary,
            &mut primary_token,
        )
    };
    unsafe { CloseHandle(user_token) };
    if dup_ok == 0 {
        return;
    }

    if let Ok(mut guard) = SESSION_SUPERVISOR.lock() {
        if guard.is_none() {
            if let Ok(sup) = SessionSupervisor::new() {
                *guard = Some(sup);
            }
        }
        if let Some(sup) = guard.as_ref() {
            let _ = unsafe { sup.spawn_session_agent(self_exe, primary_token) };
        }
    }

    unsafe { CloseHandle(primary_token) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::time::Instant;

    #[test]
    fn job_object_kills_assigned_child_on_drop() {
        let supervisor = SessionSupervisor::new().expect("CreateJobObjectW + SetInformationJobObject");

        let mut child = Command::new("cmd.exe")
            .args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn cmd.exe");

        let assigned = unsafe {
            AssignProcessToJobObject(supervisor.job_handle, child.as_raw_handle() as HANDLE)
        };
        if assigned == 0 {
            let err = io::Error::last_os_error();
            let _ = child.kill();
            panic!("AssignProcessToJobObject failed: {err}");
        }

        let start = Instant::now();
        drop(supervisor);

        let status = child.wait().expect("wait for job-terminated child");
        assert!(status.code().is_some());
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "child should terminate immediately when Job Object handle is closed"
        );
    }
}
