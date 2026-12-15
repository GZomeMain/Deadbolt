use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use shared::os::{
    DataProtector, ProcessEnumerator, ProcessInfo, ProcessTerminator, WindowEnumerator,
    WindowInfo,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, BOOL, FALSE, FILETIME, HANDLE, HWND,
    INVALID_HANDLE_VALUE, LPARAM, MAX_PATH, TRUE,
};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN,
    CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, WM_CLOSE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedProcMeta {
    full_path: String,
    cmdline: Option<String>,
    original_filename: Option<String>,
    product_name: Option<String>,
}

#[derive(Default)]
struct ProcMetaCache {
    entries: HashMap<(u32, u64), CachedProcMeta>,
}

impl ProcMetaCache {
    fn get_or_insert_with<F>(&mut self, key: (u32, u64), populate: F) -> CachedProcMeta
    where
        F: FnOnce() -> CachedProcMeta,
    {
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        let meta = populate();
        self.entries.insert(key, meta.clone());
        meta
    }

    fn retain_alive(&mut self, alive_keys: &HashSet<(u32, u64)>) {
        self.entries.retain(|k, _| alive_keys.contains(k));
    }
}

#[derive(Default)]
pub struct WinProcessEnumerator {
    cache: Mutex<ProcMetaCache>,
}

impl WinProcessEnumerator {
    pub fn new() -> Self {
        Self::default()
    }
}

pub struct WinWindowEnumerator;
pub struct WinProcessTerminator;
pub struct WinDpapiProtector;

fn utf16_to_string(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    OsString::from_wide(&slice[..end])
        .to_string_lossy()
        .into_owned()
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

type NtQueryInformationProcessFn = unsafe extern "system" fn(
    process_handle: HANDLE,
    process_information_class: u32,
    process_information: *mut u8,
    process_information_length: u32,
    return_length: *mut u32,
) -> i32;

fn nt_query_information_process_fn() -> Option<NtQueryInformationProcessFn> {
    static NT_QUERY_FN: OnceLock<Option<NtQueryInformationProcessFn>> = OnceLock::new();
    *NT_QUERY_FN.get_or_init(|| {
        let ntdll_name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let h_ntdll = unsafe { GetModuleHandleW(ntdll_name.as_ptr()) };
        if h_ntdll.is_null() {
            return None;
        }
        let proc_addr =
            unsafe { GetProcAddress(h_ntdll, b"NtQueryInformationProcess\0".as_ptr()) }?;
        Some(unsafe { std::mem::transmute(proc_addr) })
    })
}

fn query_process_cmdline(handle: HANDLE) -> Option<String> {
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    let nt_query = nt_query_information_process_fn()?;

    let mut needed: u32 = 0;
    let status = unsafe {
        nt_query(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            null_mut(),
            0,
            &mut needed,
        )
    };
    // STATUS_INFO_LENGTH_MISMATCH (0xC0000004) or STATUS_BUFFER_TOO_SMALL (0xC0000023)
    if needed == 0 && status < 0 {
        return None;
    }
    let buf_len = needed.max(512) as usize;
    let word_len = buf_len.div_ceil(size_of::<u64>());
    let mut buf = vec![0u64; word_len];
    let mut ret_len: u32 = 0;
    let status = unsafe {
        nt_query(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr() as *mut u8,
            (buf.len() * size_of::<u64>()) as u32,
            &mut ret_len,
        )
    };
    if status < 0 {
        return None;
    }
    let byte_len = buf.len() * size_of::<u64>();
    if byte_len < size_of::<UnicodeString>() {
        return None;
    }
    let us = unsafe { &*(buf.as_ptr() as *const UnicodeString) };
    if us.buffer.is_null() || us.length == 0 {
        return None;
    }
    let buf_start = buf.as_ptr() as usize;
    let buf_end = buf_start + byte_len;
    let str_ptr = us.buffer as usize;
    let str_bytes = us.length as usize;
    if str_ptr < buf_start
        || str_ptr.saturating_add(str_bytes) > buf_end
        || str_ptr % std::mem::align_of::<u16>() != 0
    {
        return None;
    }
    let char_len = (us.length / 2) as usize;
    let slice = unsafe { std::slice::from_raw_parts(us.buffer, char_len) };
    Some(OsString::from_wide(slice).to_string_lossy().into_owned())
}

fn query_pe_version_strings(path: &str) -> (Option<String>, Option<String>) {
    let wide_path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut handle: u32 = 0;
    let size = unsafe { GetFileVersionInfoSizeW(wide_path.as_ptr(), &mut handle) };
    if size == 0 {
        return (None, None);
    }

    let mut data = vec![0u8; size as usize];
    let ok = unsafe { GetFileVersionInfoW(wide_path.as_ptr(), 0, size, data.as_mut_ptr() as *mut _) };
    if ok == 0 {
        return (None, None);
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct LangCodePage {
        language: u16,
        code_page: u16,
    }

    let trans_query: Vec<u16> = "\\VarFileInfo\\Translation\0".encode_utf16().collect();
    let mut lptr: *mut std::ffi::c_void = null_mut();
    let mut lsize: u32 = 0;
    let ok = unsafe {
        VerQueryValueW(
            data.as_ptr() as *const _,
            trans_query.as_ptr(),
            &mut lptr,
            &mut lsize,
        )
    };

    let (lang, cp) = if ok != 0 && !lptr.is_null() && lsize >= size_of::<LangCodePage>() as u32 {
        let lc = unsafe { *(lptr as *const LangCodePage) };
        (lc.language, lc.code_page)
    } else {
        (0x0409, 0x04B0) // US English Unicode fallback
    };

    let read_field = |field: &str| -> Option<String> {
        let sub: Vec<u16> = format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{field}\0")
            .encode_utf16()
            .collect();
        let mut vptr: *mut std::ffi::c_void = null_mut();
        let mut vsize: u32 = 0;
        let ok = unsafe {
            VerQueryValueW(
                data.as_ptr() as *const _,
                sub.as_ptr(),
                &mut vptr,
                &mut vsize,
            )
        };
        if ok == 0 || vptr.is_null() || vsize == 0 {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(vptr as *const u16, vsize as usize) };
        let s = utf16_to_string(slice).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };

    (read_field("OriginalFilename"), read_field("ProductName"))
}

fn query_uncached_proc_meta(handle: HANDLE) -> CachedProcMeta {
    let mut full_path = String::new();
    let mut path_buf = vec![0u16; MAX_PATH as usize * 4];
    let mut len = path_buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(handle, 0, path_buf.as_mut_ptr(), &mut len) } != 0 {
        full_path = utf16_to_string(&path_buf[..len as usize]);
    }

    let cmdline = query_process_cmdline(handle);
    let (original_filename, product_name) = if !full_path.is_empty() {
        query_pe_version_strings(&full_path)
    } else {
        (None, None)
    };

    CachedProcMeta {
        full_path,
        cmdline,
        original_filename,
        product_name,
    }
}

/// Best-effort lookup of a live process's executable name and command line by PID.
/// Returns `(None, None)` if the process is a system pseudo-PID, exited, or inaccessible.
pub fn query_process_exe_and_cmdline(pid: u32) -> (Option<String>, Option<String>) {
    if pid <= 4 {
        return (None, None);
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if h.is_null() {
        return (None, None);
    }

    let mut path_buf = vec![0u16; MAX_PATH as usize * 4];
    let mut len = path_buf.len() as u32;
    let exe_name = if unsafe { QueryFullProcessImageNameW(h, 0, path_buf.as_mut_ptr(), &mut len) }
        != 0
    {
        let full_path = utf16_to_string(&path_buf[..len as usize]);
        Path::new(&full_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let cmdline = query_process_cmdline(h);
    unsafe { CloseHandle(h) };
    (exe_name, cmdline)
}

impl ProcessEnumerator for WinProcessEnumerator {
    fn enumerate_processes(&self) -> io::Result<Vec<ProcessInfo>> {
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }

        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut raw_entries = Vec::new();
        let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
        while ok != 0 {
            raw_entries.push((
                entry.th32ProcessID,
                entry.th32ParentProcessID,
                utf16_to_string(&entry.szExeFile),
            ));
            ok = unsafe { Process32NextW(snap, &mut entry) };
        }
        unsafe { CloseHandle(snap) };

        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut alive_keys = HashSet::with_capacity(raw_entries.len());
        let mut result = Vec::with_capacity(raw_entries.len());

        for (pid, parent_pid, exe_name) in raw_entries {
            let mut creation_time_100ns = 0u64;
            let mut meta = CachedProcMeta {
                full_path: String::new(),
                cmdline: None,
                original_filename: None,
                product_name: None,
            };

            if pid > 4 {
                let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
                if !h.is_null() {
                    let mut create_ft: FILETIME = unsafe { zeroed() };
                    let mut exit_ft: FILETIME = unsafe { zeroed() };
                    let mut kernel_ft: FILETIME = unsafe { zeroed() };
                    let mut user_ft: FILETIME = unsafe { zeroed() };
                    if unsafe {
                        GetProcessTimes(
                            h,
                            &mut create_ft,
                            &mut exit_ft,
                            &mut kernel_ft,
                            &mut user_ft,
                        )
                    } != 0
                    {
                        creation_time_100ns = filetime_to_u64(create_ft);
                    }

                    if creation_time_100ns != 0 {
                        let key = (pid, creation_time_100ns);
                        alive_keys.insert(key);
                        meta = cache.get_or_insert_with(key, || query_uncached_proc_meta(h));
                    } else {
                        meta = query_uncached_proc_meta(h);
                    }

                    unsafe { CloseHandle(h) };
                }
            }

            result.push(ProcessInfo {
                pid,
                parent_pid,
                creation_time_100ns,
                exe_name,
                full_path: meta.full_path,
                cmdline: meta.cmdline,
                original_filename: meta.original_filename,
                product_name: meta.product_name,
            });
        }

        cache.retain_alive(&alive_keys);
        Ok(result)
    }
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd) == 0 {
        return TRUE;
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return TRUE;
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if copied <= 0 {
        return TRUE;
    }
    let title = utf16_to_string(&buf[..copied as usize]);
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);

    let list = &mut *(lparam as *mut Vec<WindowInfo>);
    list.push(WindowInfo {
        hwnd: hwnd as isize,
        pid,
        title,
    });
    TRUE
}

impl WindowEnumerator for WinWindowEnumerator {
    fn enumerate_windows(&self) -> io::Result<Vec<WindowInfo>> {
        let mut list: Vec<WindowInfo> = Vec::new();
        let ptr = (&mut list as *mut Vec<WindowInfo>) as LPARAM;
        let ok = unsafe { EnumWindows(Some(enum_windows_cb), ptr) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err != 0 {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
        }
        Ok(list)
    }
}

impl ProcessTerminator for WinProcessTerminator {
    fn terminate_process(&self, pid: u32) -> io::Result<()> {
        let h = unsafe { OpenProcess(PROCESS_TERMINATE, FALSE, pid) };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let ok = unsafe { TerminateProcess(h, 1) };
        let err = io::Error::last_os_error();
        unsafe { CloseHandle(h) };
        if ok == 0 {
            Err(err)
        } else {
            Ok(())
        }
    }

    fn close_window(&self, hwnd: isize) -> io::Result<()> {
        let ok = unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl DataProtector for WinDpapiProtector {
    fn protect(&self, plaintext: &[u8]) -> io::Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: plaintext.len() as u32,
            pbData: plaintext.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                null(),
                null(),
                null_mut(),
                null_mut(),
                CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let slice = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
        let vec = slice.to_vec();
        unsafe { LocalFree(output.pbData as *mut _) };
        Ok(vec)
    }

    fn unprotect(&self, ciphertext: &[u8]) -> io::Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: ciphertext.len() as u32,
            pbData: ciphertext.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null_mut(),
                null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let slice = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
        let vec = slice.to_vec();
        unsafe { LocalFree(output.pbData as *mut _) };
        Ok(vec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_meta_cache_hits_reused_pids_and_prunes_exited() {
        let mut cache = ProcMetaCache::default();
        let mut queries = 0usize;

        let m1 = cache.get_or_insert_with((100, 1111), || {
            queries += 1;
            CachedProcMeta {
                full_path: r"C:\App\a.exe".into(),
                cmdline: Some(r#""C:\App\a.exe" --flag"#.into()),
                original_filename: Some("a.exe".into()),
                product_name: Some("App A".into()),
            }
        });
        assert_eq!(queries, 1);

        // Same (pid, creation_time) hits cache without re-querying
        let m1_hit = cache.get_or_insert_with((100, 1111), || {
            queries += 1;
            unreachable!("should use cached metadata")
        });
        assert_eq!(m1_hit, m1);
        assert_eq!(queries, 1);

        // Recycled PID with a different creation_time triggers a fresh query
        let m2 = cache.get_or_insert_with((100, 2222), || {
            queries += 1;
            CachedProcMeta {
                full_path: r"C:\App\b.exe".into(),
                cmdline: Some(r#""C:\App\b.exe""#.into()),
                original_filename: Some("b.exe".into()),
                product_name: Some("App B".into()),
            }
        });
        assert_eq!(queries, 2);
        assert_eq!(m2.full_path, r"C:\App\b.exe");

        // Prune exited keys
        let alive = HashSet::from([(100, 2222)]);
        cache.retain_alive(&alive);
        assert!(!cache.entries.contains_key(&(100, 1111)));
        assert!(cache.entries.contains_key(&(100, 2222)));
    }
}
