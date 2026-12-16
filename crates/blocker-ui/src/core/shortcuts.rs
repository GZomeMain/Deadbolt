use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver};

use shared::browser::KNOWN_BROWSERS;
use shared::schema::BrowserEngine;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, MAX_PATH};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

use super::diagnostics::{collect_system_diagnostics, SystemDiagnostics};
use super::WakeupFn;

#[derive(Debug, Clone)]
pub struct StartupScanResult {
    pub diagnostics: SystemDiagnostics,
    pub installed_browsers: Vec<InstalledBrowser>,
    pub discovered_apps: Vec<DiscoveredApp>,
}

/// Runs cold-start diagnostics, browser detection, and Start Menu/process app discovery off the UI thread.
/// `discover_apps()` initializes and uninitializes STA COM (`CoInitializeEx` / `CoUninitialize`) on this worker thread.
pub fn spawn_startup_scan(
    browsers: Vec<(String, BrowserEngine)>,
    wakeup: WakeupFn,
) -> Receiver<StartupScanResult> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let browser_refs: Vec<(&str, BrowserEngine)> =
            browsers.iter().map(|(e, eng)| (e.as_str(), *eng)).collect();
        let diagnostics = collect_system_diagnostics(&browser_refs);
        let installed_browsers = detect_installed_browsers();
        let discovered_apps = discover_apps();
        let _ = tx.send(StartupScanResult {
            diagnostics,
            installed_browsers,
            discovered_apps,
        });
        wakeup();
    });
    rx
}

/// Runs `discover_apps()` on a background thread (with STA COM init/uninit per call).
pub fn spawn_apps_rescan(wakeup: WakeupFn) -> Receiver<Vec<DiscoveredApp>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let apps = discover_apps();
        let _ = tx.send(apps);
        wakeup();
    });
    rx
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredApp {
    pub display_name: String,
    pub exe: String,
    pub source: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledBrowser {
    pub display_name: String,
    pub exe: String,
    pub engine: BrowserEngine,
}

/// Discovers running user applications and Start Menu `*.lnk` executables.
pub fn discover_apps() -> Vec<DiscoveredApp> {
    let mut by_exe: BTreeMap<String, DiscoveredApp> = BTreeMap::new();

    for exe in enumerate_running_exes() {
        let lower = exe.to_ascii_lowercase();
        if is_noise_system_exe(&lower) {
            continue;
        }
        by_exe.entry(lower).or_insert_with(|| DiscoveredApp {
            display_name: exe.clone(),
            exe,
            source: "Running",
        });
    }

    for (name, target_exe) in enumerate_start_menu_shortcuts() {
        let lower = target_exe.to_ascii_lowercase();
        if is_noise_system_exe(&lower) {
            continue;
        }
        by_exe
            .entry(lower)
            .and_modify(|existing| {
                existing.display_name = name.clone();
                existing.source = "Running + Start Menu";
            })
            .or_insert(DiscoveredApp {
                display_name: name,
                exe: target_exe,
                source: "Start Menu",
            });
    }

    by_exe.into_values().collect()
}

/// Detects common desktop browsers installed on this Windows host for Dashboard heartbeat cards.
pub fn detect_installed_browsers() -> Vec<InstalledBrowser> {
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let candidates: &[(&str, &str, BrowserEngine, &[&str])] = &[
        (
            "Zen Browser",
            "zen.exe",
            BrowserEngine::Gecko,
            &[r"C:\Program Files\Zen Browser\zen.exe"],
        ),
        (
            "Firefox",
            "firefox.exe",
            BrowserEngine::Gecko,
            &[
                r"C:\Program Files\Mozilla Firefox\firefox.exe",
                r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe",
            ],
        ),
        (
            "LibreWolf",
            "librewolf.exe",
            BrowserEngine::Gecko,
            &[r"C:\Program Files\LibreWolf\librewolf.exe"],
        ),
        (
            "Floorp",
            "floorp.exe",
            BrowserEngine::Gecko,
            &[r"C:\Program Files\Ablaze Floorp\floorp.exe"],
        ),
        (
            "Brave",
            "brave.exe",
            BrowserEngine::Chromium,
            &[r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"],
        ),
        (
            "Chrome",
            "chrome.exe",
            BrowserEngine::Chromium,
            &[
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            ],
        ),
        (
            "Edge",
            "msedge.exe",
            BrowserEngine::Chromium,
            &[
                r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            ],
        ),
        (
            "Vivaldi",
            "vivaldi.exe",
            BrowserEngine::Chromium,
            &[r"C:\Program Files\Vivaldi\Application\vivaldi.exe"],
        ),
        (
            "Opera",
            "opera.exe",
            BrowserEngine::Chromium,
            &[r"C:\Program Files\Opera\opera.exe"],
        ),
    ];

    let mut out = Vec::new();
    for (name, exe, engine, paths) in candidates {
        let local_candidate = match *exe {
            "zen.exe" => format!(r"{local_app}\Programs\Zen Browser\zen.exe"),
            "brave.exe" => format!(r"{local_app}\BraveSoftware\Brave-Browser\Application\brave.exe"),
            "vivaldi.exe" => format!(r"{local_app}\Vivaldi\Application\vivaldi.exe"),
            "opera.exe" => format!(r"{local_app}\Programs\Opera\opera.exe"),
            _ => String::new(),
        };
        let installed = paths.iter().any(|p| Path::new(p).exists())
            || (!local_candidate.is_empty() && Path::new(&local_candidate).exists());
        if installed {
            out.push(InstalledBrowser {
                display_name: (*name).to_string(),
                exe: (*exe).to_string(),
                engine: *engine,
            });
        }
    }

    if out.is_empty() {
        // Show core supported browsers even if installed in custom portable folders
        for sig in KNOWN_BROWSERS.iter().take(5) {
            out.push(InstalledBrowser {
                display_name: sig.canonical_exe.to_string(),
                exe: sig.canonical_exe.to_string(),
                engine: sig.engine,
            });
        }
    }
    out
}

fn is_noise_system_exe(lower: &str) -> bool {
    matches!(
        lower,
        "system"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "svchost.exe"
            | "fontdrvhost.exe"
            | "dwm.exe"
            | "conhost.exe"
            | "sihost.exe"
            | "ctfmon.exe"
            | "runtimebroker.exe"
            | "dllhost.exe"
            | "blocker-svc.exe"
            | "blocker-watchdog.exe"
            | "blocker-ui.exe"
    )
}

fn enumerate_running_exes() -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return set;
    }
    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
    while ok != 0 {
        let end = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = OsString::from_wide(&entry.szExeFile[..end])
            .to_string_lossy()
            .into_owned();
        if name.to_ascii_lowercase().ends_with(".exe") {
            set.insert(name);
        }
        ok = unsafe { Process32NextW(snap, &mut entry) };
    }
    unsafe { CloseHandle(snap) };
    set
}

fn enumerate_start_menu_shortcuts() -> Vec<(String, String)> {
    let mut dirs = vec![PathBuf::from(
        r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs",
    )];
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs.push(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"));
    }

    let mut lnk_files = Vec::new();
    for dir in dirs {
        collect_lnk_files(&dir, &mut lnk_files, 0);
    }

    let mut resolved = Vec::new();
    let co_init = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    for lnk in lnk_files {
        if let Some(target) = resolve_lnk_target_exe(&lnk) {
            let label = lnk
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&target)
                .to_string();
            resolved.push((label, target));
        }
    }
    if co_init >= 0 {
        unsafe { CoUninitialize() };
    }
    resolved
}

fn collect_lnk_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lnk_files(&path, out, depth + 1);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
}

// Raw COM vtable bindings for IShellLinkW and IPersistFile (avoids heavy windows crate)
const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

#[repr(C)]
struct ComObject {
    vtbl: *const *const usize,
}

unsafe fn com_query_interface(
    obj: *mut ComObject,
    iid: &GUID,
    out: *mut *mut ComObject,
) -> i32 {
    let qi: unsafe extern "system" fn(*mut ComObject, *const GUID, *mut *mut ComObject) -> i32 =
        std::mem::transmute(*(*obj).vtbl.add(0));
    qi(obj, iid, out)
}

unsafe fn com_release(obj: *mut ComObject) {
    let release: unsafe extern "system" fn(*mut ComObject) -> u32 =
        std::mem::transmute(*(*obj).vtbl.add(2));
    release(obj);
}

fn resolve_lnk_target_exe(lnk_path: &Path) -> Option<String> {
    let mut shell_link: *mut ComObject = null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut shell_link as *mut _ as *mut _,
        )
    };
    if hr < 0 || shell_link.is_null() {
        return None;
    }

    let mut persist_file: *mut ComObject = null_mut();
    let hr_qi = unsafe { com_query_interface(shell_link, &IID_IPERSIST_FILE, &mut persist_file) };
    if hr_qi < 0 || persist_file.is_null() {
        unsafe { com_release(shell_link) };
        return None;
    }

    let wide_lnk: Vec<u16> = lnk_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // IPersistFile::Load is vtable index 5
    let load_fn: unsafe extern "system" fn(*mut ComObject, *const u16, u32) -> i32 =
        unsafe { std::mem::transmute(*(*persist_file).vtbl.add(5)) };
    let hr_load = unsafe { load_fn(persist_file, wide_lnk.as_ptr(), 0) };
    unsafe { com_release(persist_file) };
    if hr_load < 0 {
        unsafe { com_release(shell_link) };
        return None;
    }

    // IShellLinkW::GetPath is vtable index 3
    let mut target_buf = vec![0u16; MAX_PATH as usize * 2];
    let get_path_fn: unsafe extern "system" fn(
        *mut ComObject,
        *mut u16,
        i32,
        *mut u8,
        u32,
    ) -> i32 = unsafe { std::mem::transmute(*(*shell_link).vtbl.add(3)) };
    let hr_path = unsafe {
        get_path_fn(
            shell_link,
            target_buf.as_mut_ptr(),
            target_buf.len() as i32,
            null_mut(),
            0,
        )
    };
    unsafe { com_release(shell_link) };

    if hr_path < 0 {
        return None;
    }

    let end = target_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(target_buf.len());
    let full = OsString::from_wide(&target_buf[..end])
        .to_string_lossy()
        .into_owned();
    let path = Path::new(&full);
    let file_name = path.file_name()?.to_str()?;
    if file_name.to_ascii_lowercase().ends_with(".exe") {
        Some(file_name.to_string())
    } else {
        None
    }
}
