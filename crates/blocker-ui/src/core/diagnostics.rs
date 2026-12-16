use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use shared::schema::BrowserEngine;
use shared::scm::{ServiceController, ServiceRunState, WinServiceController};
use shared::{NMH_HOST_NAME, SVC_NAME, WATCHDOG_SVC_NAME};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NmhHostCheck {
    pub browser_exe: String,
    pub registry_found: bool,
    pub manifest_exists: bool,
    pub manifest_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SvcHealthState {
    Running,
    Stopped,
    StopPending,
    #[default]
    NotInstalledOrDenied,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemDiagnostics {
    pub svc_state: SvcHealthState,
    pub watchdog_state: SvcHealthState,
    pub nmh_checks: HashMap<String, NmhHostCheck>,
    pub extension_dir: Option<PathBuf>,
    pub chromium_ext_dir: Option<PathBuf>,
    pub autostart_enabled: bool,
}

/// Abstracts Windows registry operations for NMH checks and user autostart toggle.
pub trait RegistryDiagnosticsStore: Send + Sync {
    fn read_default_string(&self, hklm: bool, subkey: &str) -> Option<String>;
    fn read_named_string(&self, hklm: bool, subkey: &str, value_name: &str) -> Option<String>;
    fn write_hkcu_string(&self, subkey: &str, value_name: &str, value: &str) -> Result<(), String>;
    fn delete_hkcu_value(&self, subkey: &str, value_name: &str) -> Result<(), String>;
    fn file_exists(&self, path: &Path) -> bool;
}

pub struct WinRegistryStore;

fn to_wide_null(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn reg_root(hklm: bool) -> HKEY {
    if hklm {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    }
}

impl RegistryDiagnosticsStore for WinRegistryStore {
    fn read_default_string(&self, hklm: bool, subkey: &str) -> Option<String> {
        self.read_named_string(hklm, subkey, "")
    }

    fn read_named_string(&self, hklm: bool, subkey: &str, value_name: &str) -> Option<String> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey: HKEY = null_mut();
        let rc = unsafe { RegOpenKeyExW(reg_root(hklm), subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let val_w = to_wide_null(value_name);
        let val_ptr = if value_name.is_empty() {
            null()
        } else {
            val_w.as_ptr()
        };
        let mut val_type: u32 = 0;
        let mut buf_bytes = vec![0u8; 2048];
        let mut size = buf_bytes.len() as u32;
        let rc_q = unsafe {
            RegQueryValueExW(
                hkey,
                val_ptr,
                null_mut(),
                &mut val_type,
                buf_bytes.as_mut_ptr(),
                &mut size,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc_q != ERROR_SUCCESS || val_type != REG_SZ || size < 2 {
            return None;
        }
        let words: Vec<u16> = buf_bytes[..size as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let end = words.iter().position(|&c| c == 0).unwrap_or(words.len());
        let s = OsString::from_wide(&words[..end])
            .to_string_lossy()
            .into_owned();
        (!s.is_empty()).then_some(s)
    }

    fn write_hkcu_string(&self, subkey: &str, value_name: &str, value: &str) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey: HKEY = null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                null(),
                &mut hkey,
                null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW failed with code {rc}"));
        }
        let name_w = to_wide_null(value_name);
        let val_w = to_wide_null(value);
        let rc_set = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc_set != ERROR_SUCCESS {
            Err(format!("RegSetValueExW failed with code {rc_set}"))
        } else {
            Ok(())
        }
    }

    fn delete_hkcu_value(&self, subkey: &str, value_name: &str) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey: HKEY = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if rc != ERROR_SUCCESS {
            return Ok(());
        }
        let name_w = to_wide_null(value_name);
        let rc_del = unsafe { RegDeleteValueW(hkey, name_w.as_ptr()) };
        unsafe { RegCloseKey(hkey) };
        if rc_del == ERROR_SUCCESS || rc_del == 2 {
            Ok(())
        } else {
            Err(format!("RegDeleteValueW failed with code {rc_del}"))
        }
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }
}

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "Deadbolt";

fn nmh_subkeys_for_browser(exe: &str, engine: BrowserEngine) -> Vec<String> {
    match engine {
        BrowserEngine::Gecko => vec![format!(r"SOFTWARE\Mozilla\NativeMessagingHosts\{NMH_HOST_NAME}")],
        BrowserEngine::Chromium => match exe.to_ascii_lowercase().as_str() {
            "chrome.exe" => vec![
                format!(r"SOFTWARE\Google\Chrome\NativeMessagingHosts\{NMH_HOST_NAME}"),
                format!(r"SOFTWARE\Chromium\NativeMessagingHosts\{NMH_HOST_NAME}"),
            ],
            "msedge.exe" => vec![
                format!(r"SOFTWARE\Microsoft\Edge\NativeMessagingHosts\{NMH_HOST_NAME}"),
            ],
            "brave.exe" => vec![
                format!(r"SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\{NMH_HOST_NAME}"),
            ],
            "vivaldi.exe" => vec![
                format!(r"SOFTWARE\Vivaldi\NativeMessagingHosts\{NMH_HOST_NAME}"),
                format!(r"SOFTWARE\Google\Chrome\NativeMessagingHosts\{NMH_HOST_NAME}"),
            ],
            "opera.exe" => vec![
                format!(r"SOFTWARE\Google\Chrome\NativeMessagingHosts\{NMH_HOST_NAME}"),
            ],
            _ => vec![format!(r"SOFTWARE\Chromium\NativeMessagingHosts\{NMH_HOST_NAME}")],
        },
    }
}

/// Checks NMH registry registration for one browser across HKLM and HKCU.
pub fn check_browser_nmh(
    store: &dyn RegistryDiagnosticsStore,
    exe: &str,
    engine: BrowserEngine,
) -> NmhHostCheck {
    for subkey in nmh_subkeys_for_browser(exe, engine) {
        for hklm in [true, false] {
            if let Some(path) = store.read_default_string(hklm, &subkey) {
                let exists = store.file_exists(Path::new(&path));
                return NmhHostCheck {
                    browser_exe: exe.to_string(),
                    registry_found: true,
                    manifest_exists: exists,
                    manifest_path: Some(path),
                };
            }
        }
    }
    NmhHostCheck {
        browser_exe: exe.to_string(),
        registry_found: false,
        manifest_exists: false,
        manifest_path: None,
    }
}

pub fn query_service_health(scm: &dyn ServiceController, name: &str) -> SvcHealthState {
    match scm.query_service_state(name) {
        Ok(ServiceRunState::Running) => SvcHealthState::Running,
        Ok(ServiceRunState::Stopped) => SvcHealthState::Stopped,
        Ok(ServiceRunState::StopPending) => SvcHealthState::StopPending,
        _ => SvcHealthState::NotInstalledOrDenied,
    }
}

pub fn is_autostart_enabled(store: &dyn RegistryDiagnosticsStore) -> bool {
    store.read_named_string(false, RUN_SUBKEY, RUN_VALUE_NAME).is_some()
}

pub fn set_autostart_enabled(
    store: &dyn RegistryDiagnosticsStore,
    enable: bool,
    exe_path: &Path,
) -> Result<(), String> {
    if enable {
        let cmd = format!("\"{}\" --minimized", exe_path.display());
        store.write_hkcu_string(RUN_SUBKEY, RUN_VALUE_NAME, &cmd)
    } else {
        store.delete_hkcu_value(RUN_SUBKEY, RUN_VALUE_NAME)
    }
}

/// Discovers local extension distribution folder (`C:\Program Files\Blocker\extension` or repo `extension/dist`).
pub fn discover_extension_dirs() -> (Option<PathBuf>, Option<PathBuf>) {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("extension"));
            candidates.push(dir.join("chrome-ext"));
            if let Some(root) = dir.parent().and_then(|p| p.parent()) {
                candidates.push(root.join("extension").join("dist"));
            }
        }
    }
    candidates.push(PathBuf::from(r"C:\Program Files\Blocker\extension"));
    candidates.push(PathBuf::from(r"C:\Program Files\Blocker\chrome-ext"));

    let mut ext_root = None;
    let mut chromium_dir = None;
    for cand in candidates {
        if !cand.exists() {
            continue;
        }
        if cand.join("manifest.json").exists() && chromium_dir.is_none() {
            chromium_dir = Some(cand.clone());
        } else if cand.join("chromium-mv3").join("manifest.json").exists() {
            if ext_root.is_none() {
                ext_root = Some(cand.clone());
            }
            if chromium_dir.is_none() {
                chromium_dir = Some(cand.join("chromium-mv3"));
            }
        }
    }
    if ext_root.is_none() {
        ext_root = chromium_dir.clone();
    }
    (ext_root, chromium_dir)
}

/// Collects live SCM, NMH registry, extension path, and autostart diagnostics.
pub fn collect_system_diagnostics(browsers: &[(&str, BrowserEngine)]) -> SystemDiagnostics {
    let store = WinRegistryStore;
    let scm = WinServiceController;
    collect_system_diagnostics_with(&store, &scm, browsers)
}

pub fn collect_system_diagnostics_with(
    store: &dyn RegistryDiagnosticsStore,
    scm: &dyn ServiceController,
    browsers: &[(&str, BrowserEngine)],
) -> SystemDiagnostics {
    let svc_state = query_service_health(scm, SVC_NAME);
    let watchdog_state = query_service_health(scm, WATCHDOG_SVC_NAME);
    let mut nmh_checks = HashMap::new();
    for &(exe, engine) in browsers {
        nmh_checks.insert(
            exe.to_ascii_lowercase(),
            check_browser_nmh(store, exe, engine),
        );
    }
    let (extension_dir, chromium_ext_dir) = discover_extension_dirs();
    let autostart_enabled = is_autostart_enabled(store);
    SystemDiagnostics {
        svc_state,
        watchdog_state,
        nmh_checks,
        extension_dir,
        chromium_ext_dir,
        autostart_enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::io;
    use std::sync::Mutex;

    struct MockRegStore {
        entries: Mutex<HashMap<(bool, String, String), String>>,
        files: Mutex<BTreeSet<String>>,
    }

    impl MockRegStore {
        fn new() -> Self {
            Self {
                entries: Mutex::new(HashMap::new()),
                files: Mutex::new(BTreeSet::new()),
            }
        }
    }

    impl RegistryDiagnosticsStore for MockRegStore {
        fn read_default_string(&self, hklm: bool, subkey: &str) -> Option<String> {
            self.read_named_string(hklm, subkey, "")
        }

        fn read_named_string(&self, hklm: bool, subkey: &str, value_name: &str) -> Option<String> {
            self.entries
                .lock()
                .unwrap()
                .get(&(
                    hklm,
                    subkey.to_ascii_lowercase(),
                    value_name.to_ascii_lowercase(),
                ))
                .cloned()
        }

        fn write_hkcu_string(
            &self,
            subkey: &str,
            value_name: &str,
            value: &str,
        ) -> Result<(), String> {
            self.entries.lock().unwrap().insert(
                (
                    false,
                    subkey.to_ascii_lowercase(),
                    value_name.to_ascii_lowercase(),
                ),
                value.to_string(),
            );
            Ok(())
        }

        fn delete_hkcu_value(&self, subkey: &str, value_name: &str) -> Result<(), String> {
            self.entries.lock().unwrap().remove(&(
                false,
                subkey.to_ascii_lowercase(),
                value_name.to_ascii_lowercase(),
            ));
            Ok(())
        }

        fn file_exists(&self, path: &Path) -> bool {
            self.files
                .lock()
                .unwrap()
                .contains(&path.to_string_lossy().to_ascii_lowercase())
        }
    }

    struct MockScm;
    impl ServiceController for MockScm {
        fn query_service_state(&self, name: &str) -> io::Result<ServiceRunState> {
            if name == SVC_NAME {
                Ok(ServiceRunState::Running)
            } else {
                Ok(ServiceRunState::Stopped)
            }
        }
        fn start_service(&self, _: &str) -> io::Result<()> {
            Ok(())
        }
        fn has_restart_failure_actions(&self, _: &str, _: u32) -> io::Result<bool> {
            Ok(true)
        }
        fn set_restart_failure_actions(&self, _: &str, _: u32) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn nmh_diagnostics_and_autostart_toggle_work_without_privileges() {
        let store = MockRegStore::new();
        let mozilla_manifest = r"C:\Program Files\Blocker\nmh-mozilla.json";
        store.entries.lock().unwrap().insert(
            (
                true,
                format!(r"software\mozilla\nativemessaginghosts\{NMH_HOST_NAME}"),
                String::new(),
            ),
            mozilla_manifest.to_string(),
        );
        store
            .files
            .lock()
            .unwrap()
            .insert(mozilla_manifest.to_ascii_lowercase());

        let diag = collect_system_diagnostics_with(
            &store,
            &MockScm,
            &[
                ("zen.exe", BrowserEngine::Gecko),
                ("chrome.exe", BrowserEngine::Chromium),
            ],
        );
        assert_eq!(diag.svc_state, SvcHealthState::Running);
        assert_eq!(diag.watchdog_state, SvcHealthState::Stopped);
        let zen = diag.nmh_checks.get("zen.exe").unwrap();
        assert!(zen.registry_found && zen.manifest_exists);
        let chrome = diag.nmh_checks.get("chrome.exe").unwrap();
        assert!(!chrome.registry_found);
        assert!(!diag.autostart_enabled);

        set_autostart_enabled(&store, true, Path::new(r"C:\Program Files\Blocker\blocker-ui.exe"))
            .unwrap();
        assert!(is_autostart_enabled(&store));
        set_autostart_enabled(&store, false, Path::new(r"C:\Program Files\Blocker\blocker-ui.exe"))
            .unwrap();
        assert!(!is_autostart_enabled(&store));
    }
}
