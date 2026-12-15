use std::ffi::OsStr;
use std::fs;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, OpenSCManagerW, OpenServiceW,
    QueryServiceConfig2W, QueryServiceStatusEx, StartServiceW, SC_ACTION, SC_ACTION_RESTART,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_CHANGE_CONFIG,
    SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_FAILURE_ACTIONSW, SERVICE_QUERY_CONFIG,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS_PROCESS,
    SERVICE_STOPPED, SERVICE_STOP_PENDING,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceRunState {
    Running,
    Stopped,
    StopPending,
    Other(u32),
}

/// Abstracts Windows SCM operations so watchdog and reciprocal monitoring run in unit tests.
pub trait ServiceController: Send + Sync {
    fn query_service_state(&self, service_name: &str) -> io::Result<ServiceRunState>;
    fn start_service(&self, service_name: &str) -> io::Result<()>;
    fn has_restart_failure_actions(&self, service_name: &str, delay_ms: u32) -> io::Result<bool>;
    fn set_restart_failure_actions(&self, service_name: &str, delay_ms: u32) -> io::Result<()>;
}

pub struct WinServiceController;

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

impl ServiceController for WinServiceController {
    fn query_service_state(&self, service_name: &str) -> io::Result<ServiceRunState> {
        let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
        if scm.is_null() {
            return Err(io::Error::last_os_error());
        }
        let svc_w = to_wide_null(service_name);
        let svc = unsafe { OpenServiceW(scm, svc_w.as_ptr(), SERVICE_QUERY_STATUS) };
        if svc.is_null() {
            let err = io::Error::last_os_error();
            unsafe { CloseServiceHandle(scm) };
            return Err(err);
        }

        let mut ssp: SERVICE_STATUS_PROCESS = unsafe { zeroed() };
        let mut needed: u32 = 0;
        let ok = unsafe {
            QueryServiceStatusEx(
                svc,
                SC_STATUS_PROCESS_INFO,
                &mut ssp as *mut _ as *mut u8,
                size_of::<SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            )
        };
        let err = io::Error::last_os_error();
        unsafe {
            CloseServiceHandle(svc);
            CloseServiceHandle(scm);
        }
        if ok == 0 {
            return Err(err);
        }

        if ssp.dwCurrentState == SERVICE_RUNNING {
            Ok(ServiceRunState::Running)
        } else if ssp.dwCurrentState == SERVICE_STOPPED {
            Ok(ServiceRunState::Stopped)
        } else if ssp.dwCurrentState == SERVICE_STOP_PENDING {
            Ok(ServiceRunState::StopPending)
        } else {
            Ok(ServiceRunState::Other(ssp.dwCurrentState))
        }
    }

    fn start_service(&self, service_name: &str) -> io::Result<()> {
        let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
        if scm.is_null() {
            return Err(io::Error::last_os_error());
        }
        let svc_w = to_wide_null(service_name);
        let svc = unsafe { OpenServiceW(scm, svc_w.as_ptr(), SERVICE_START) };
        if svc.is_null() {
            let err = io::Error::last_os_error();
            unsafe { CloseServiceHandle(scm) };
            return Err(err);
        }

        let ok = unsafe { StartServiceW(svc, 0, null()) };
        let err = io::Error::last_os_error();
        unsafe {
            CloseServiceHandle(svc);
            CloseServiceHandle(scm);
        }
        if ok == 0 {
            Err(err)
        } else {
            Ok(())
        }
    }

    fn has_restart_failure_actions(&self, service_name: &str, delay_ms: u32) -> io::Result<bool> {
        let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
        if scm.is_null() {
            return Err(io::Error::last_os_error());
        }
        let svc_w = to_wide_null(service_name);
        let svc = unsafe { OpenServiceW(scm, svc_w.as_ptr(), SERVICE_QUERY_CONFIG) };
        if svc.is_null() {
            let err = io::Error::last_os_error();
            unsafe { CloseServiceHandle(scm) };
            return Err(err);
        }

        let mut needed: u32 = 0;
        unsafe {
            QueryServiceConfig2W(
                svc,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                null_mut(),
                0,
                &mut needed,
            );
        }
        if needed == 0 {
            unsafe {
                CloseServiceHandle(svc);
                CloseServiceHandle(scm);
            }
            return Ok(false);
        }

        let word_len = (needed as usize).div_ceil(size_of::<u64>());
        let mut buf = vec![0u64; word_len];
        let ok = unsafe {
            QueryServiceConfig2W(
                svc,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                buf.as_mut_ptr() as *mut u8,
                (buf.len() * size_of::<u64>()) as u32,
                &mut needed,
            )
        };
        unsafe {
            CloseServiceHandle(svc);
            CloseServiceHandle(scm);
        }
        let byte_len = buf.len() * size_of::<u64>();
        if ok == 0 || byte_len < size_of::<SERVICE_FAILURE_ACTIONSW>() {
            return Ok(false);
        }

        let fa = unsafe { &*(buf.as_ptr() as *const SERVICE_FAILURE_ACTIONSW) };
        if fa.cActions == 0 || fa.lpsaActions.is_null() {
            return Ok(false);
        }
        let buf_start = buf.as_ptr() as usize;
        let buf_end = buf_start + byte_len;
        let actions_ptr = fa.lpsaActions as usize;
        let actions_bytes = (fa.cActions as usize).saturating_mul(size_of::<SC_ACTION>());
        if actions_ptr < buf_start
            || actions_ptr.saturating_add(actions_bytes) > buf_end
            || actions_ptr % std::mem::align_of::<SC_ACTION>() != 0
        {
            return Ok(false);
        }
        let actions = unsafe { std::slice::from_raw_parts(fa.lpsaActions, fa.cActions as usize) };
        Ok(actions
            .iter()
            .all(|a| a.Type == SC_ACTION_RESTART && a.Delay <= delay_ms))
    }

    fn set_restart_failure_actions(&self, service_name: &str, delay_ms: u32) -> io::Result<()> {
        let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
        if scm.is_null() {
            return Err(io::Error::last_os_error());
        }
        let svc_w = to_wide_null(service_name);
        let svc = unsafe {
            OpenServiceW(scm, svc_w.as_ptr(), SERVICE_CHANGE_CONFIG | SERVICE_START)
        };
        if svc.is_null() {
            let err = io::Error::last_os_error();
            unsafe { CloseServiceHandle(scm) };
            return Err(err);
        }

        let mut actions = [
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: delay_ms,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: delay_ms,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: delay_ms,
            },
        ];
        let fa = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 0,
            lpRebootMsg: null_mut(),
            lpCommand: null_mut(),
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
        };

        let ok = unsafe {
            ChangeServiceConfig2W(
                svc,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                &fa as *const _ as *const _,
            )
        };
        let err = io::Error::last_os_error();
        unsafe {
            CloseServiceHandle(svc);
            CloseServiceHandle(scm);
        }
        if ok == 0 {
            Err(err)
        } else {
            Ok(())
        }
    }
}

/// Computes lowercase hex SHA-256 of a file on disk.
pub fn sha256_file_hex(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(hex::encode(Sha256::digest(&bytes)))
}

/// Reads a `REG_SZ` string value from `HKEY_LOCAL_MACHINE\<subkey>\<value_name>`.
pub fn read_hklm_string(subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let mut hkey: HKEY = null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return None;
    }

    let mut reg_type: u32 = 0;
    let mut byte_len: u32 = 0;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null(),
            &mut reg_type,
            null_mut(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS || reg_type != REG_SZ || byte_len == 0 {
        unsafe { RegCloseKey(hkey) };
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null(),
            &mut reg_type,
            buf.as_mut_ptr() as *mut u8,
            &mut byte_len,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if status != ERROR_SUCCESS {
        return None;
    }

    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s.to_ascii_lowercase())
    }
}

/// Marker files in `C:\ProgramData\Blocker\` created ONLY when SCM delivers an authorized
/// `ServiceControl::Stop` (possible only in non-hardened dev mode before `sc.exe sdset` strips `DC`).
/// Cleared on service startup; never writable by Administrators once hardened (`SYSTEM:F, BA:R`).
pub fn dev_clean_stop_marker(service_name: &str) -> std::path::PathBuf {
    std::path::Path::new(crate::STATE_DIR).join(format!(".dev-clean-stop-{service_name}"))
}

#[cfg(feature = "dev-bypass")]
pub fn mark_dev_clean_stop(service_name: &str) {
    let path = dev_clean_stop_marker(service_name);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, b"clean-stop");
}

#[cfg(not(feature = "dev-bypass"))]
pub fn mark_dev_clean_stop(_service_name: &str) {}

pub fn clear_dev_clean_stop(service_name: &str) {
    let _ = fs::remove_file(dev_clean_stop_marker(service_name));
}

#[cfg(feature = "dev-bypass")]
pub fn is_dev_clean_stop_marked(service_name: &str) -> bool {
    dev_clean_stop_marker(service_name).exists()
}

#[cfg(not(feature = "dev-bypass"))]
pub fn is_dev_clean_stop_marked(_service_name: &str) -> bool {
    false
}
