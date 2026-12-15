use std::cmp::Ordering;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use eframe::egui;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const GITHUB_OWNER: &str = "GZomeMain";
pub const GITHUB_REPO: &str = "Deadbolt";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = stripped.split('+').next()?.trim();
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some((c, _)) => (c, None),
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(pa), Some(pb)) => {
                let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => pa.cmp(pb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// Strips leading `v` and returns `true` if `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (SemVer::parse(current), SemVer::parse(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

pub fn normalized_version_tag(raw: &str) -> String {
    let t = raw.trim();
    t.strip_prefix('v')
        .or_else(|| t.strip_prefix('V'))
        .unwrap_or(t)
        .to_string()
}

/// Security invariant: installer download/launch MUST be blocked whenever any lock is active.
pub fn can_install_update(locked: bool) -> bool {
    !locked
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAssetJson {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubReleaseJson {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAssetJson>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub title: String,
    pub notes: String,
    pub html_url: String,
    pub installer_asset: Option<ReleaseAsset>,
    pub checksums_asset: Option<ReleaseAsset>,
}

#[derive(Debug)]
pub enum UpdateCheckResult {
    UpToDate { latest: String },
    NoReleasesYet,
    UpdateAvailable(ReleaseInfo),
    Error(String),
}

#[derive(Debug)]
pub enum InstallResult {
    LaunchedInstaller,
    Error(String),
}

pub fn user_agent() -> String {
    format!("Deadbolt/{CURRENT_VERSION}")
}

pub fn latest_release_api_url() -> String {
    format!("https://api.github.com/repos/{GITHUB_OWNER}/{GITHUB_REPO}/releases/latest")
}

pub fn releases_list_api_url() -> String {
    format!("https://api.github.com/repos/{GITHUB_OWNER}/{GITHUB_REPO}/releases?per_page=5")
}

fn select_installer_asset(assets: &[GithubAssetJson]) -> Option<ReleaseAsset> {
    assets
        .iter()
        .find(|a| a.name.starts_with("Deadbolt-Setup-") && a.name.ends_with(".exe"))
        .or_else(|| {
            assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case("Deadbolt-Setup.exe"))
        })
        .map(|a| ReleaseAsset {
            name: a.name.clone(),
            download_url: a.browser_download_url.clone(),
        })
}

pub fn is_repo_configured() -> bool {
    GITHUB_OWNER != "<YOUR_GITHUB_USERNAME>"
        && GITHUB_REPO != "<REPO_NAME>"
        && !GITHUB_OWNER.trim().is_empty()
        && !GITHUB_REPO.trim().is_empty()
}

pub fn spawn_update_check(
    repaint_ctx: egui::Context,
) -> Receiver<UpdateCheckResult> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = fetch_latest_release();
        let _ = tx.send(res);
        repaint_ctx.request_repaint();
    });
    rx
}

fn fetch_latest_release() -> UpdateCheckResult {
    if !is_repo_configured() {
        return UpdateCheckResult::Error(
            "Update repository is not configured in updater.rs yet.".to_string(),
        );
    }

    let url = latest_release_api_url();
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(6))
        .build();

    let resp = match agent
        .get(&url)
        .set("User-Agent", &user_agent())
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => {
            return check_releases_list_fallback(&agent);
        }
        Err(ureq::Error::Status(403, _)) => {
            return UpdateCheckResult::Error(
                "GitHub API rate limit reached; try again in a few minutes.".to_string(),
            );
        }
        Err(ureq::Error::Status(code, _)) => {
            return UpdateCheckResult::Error(format!("GitHub Releases returned HTTP {code}"));
        }
        Err(e) => {
            return UpdateCheckResult::Error(format!("Update check failed: {e}"));
        }
    };

    let body = match resp.into_string() {
        Ok(s) => s,
        Err(e) => return UpdateCheckResult::Error(format!("Failed reading release response: {e}")),
    };

    let parsed: GithubReleaseJson = match serde_json::from_str(&body) {
        Ok(p) => p,
        Err(e) => return UpdateCheckResult::Error(format!("Invalid release JSON: {e}")),
    };

    evaluate_release_json(parsed)
}

fn check_releases_list_fallback(agent: &ureq::Agent) -> UpdateCheckResult {
    let resp = match agent
        .get(&releases_list_api_url())
        .set("User-Agent", &user_agent())
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => return UpdateCheckResult::NoReleasesYet,
        Err(ureq::Error::Status(code, _)) => {
            return UpdateCheckResult::Error(format!("GitHub Releases returned HTTP {code}"));
        }
        Err(e) => {
            return UpdateCheckResult::Error(format!("Update check failed: {e}"));
        }
    };
    let Ok(body) = resp.into_string() else {
        return UpdateCheckResult::NoReleasesYet;
    };
    let Ok(list) = serde_json::from_str::<Vec<GithubReleaseJson>>(&body) else {
        return UpdateCheckResult::NoReleasesYet;
    };
    match list.into_iter().next() {
        Some(rel) => evaluate_release_json(rel),
        None => UpdateCheckResult::NoReleasesYet,
    }
}

fn evaluate_release_json(parsed: GithubReleaseJson) -> UpdateCheckResult {
    let version = normalized_version_tag(&parsed.tag_name);
    if !is_newer_version(CURRENT_VERSION, &parsed.tag_name) {
        return UpdateCheckResult::UpToDate { latest: version };
    }

    let installer_asset = select_installer_asset(&parsed.assets);
    let checksums_asset = parsed
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| ReleaseAsset {
            name: a.name.clone(),
            download_url: a.browser_download_url.clone(),
        });

    let title = parsed
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("Deadbolt {version}"));
    let notes = parsed.body.unwrap_or_default().trim().to_string();

    UpdateCheckResult::UpdateAvailable(ReleaseInfo {
        version,
        tag_name: parsed.tag_name,
        title,
        notes,
        html_url: parsed.html_url.unwrap_or_default(),
        installer_asset,
        checksums_asset,
    })
}

pub fn spawn_download_and_install(
    release: ReleaseInfo,
    locked_at_start: bool,
    repaint_ctx: egui::Context,
) -> Receiver<InstallResult> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = if !can_install_update(locked_at_start) {
            InstallResult::Error(
                "Finish active locks before installing an update.".to_string(),
            )
        } else {
            download_verify_and_launch(&release)
        };
        let _ = tx.send(res);
        repaint_ctx.request_repaint();
    });
    rx
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Launches an elevated installer or HTTPS URL via Windows `ShellExecuteW`
/// so UAC elevation prompts work cleanly from an unprivileged `blocker-ui` process.
fn is_trusted_github_url(url: &str) -> bool {
    url.starts_with("https://github.com/")
        || url.starts_with("https://objects.githubusercontent.com/")
        || url.starts_with("https://api.github.com/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
}

pub fn shell_open_target(target: &str, verb: &str) -> Result<(), String> {
    let verb_w = to_wide_null(verb);
    let target_w = to_wide_null(target);
    let hinst = unsafe {
        ShellExecuteW(
            null_mut(),
            verb_w.as_ptr(),
            target_w.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    let code = hinst as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("Windows ShellExecuteW failed (code {code})"))
    }
}

fn sanitize_asset_filename(name: &str) -> Option<String> {
    let file_name = Path::new(name).file_name()?.to_str()?;
    if file_name == name && !file_name.is_empty() && !file_name.contains(['/', '\\']) {
        Some(file_name.to_string())
    } else {
        None
    }
}

fn download_verify_and_launch(release: &ReleaseInfo) -> InstallResult {
    let Some(asset) = &release.installer_asset else {
        return InstallResult::Error(
            "No Deadbolt-Setup-*.exe installer asset found in this release.".into(),
        );
    };
    let Some(safe_name) = sanitize_asset_filename(&asset.name) else {
        return InstallResult::Error("Invalid installer asset filename.".into());
    };

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .build();

    if !is_trusted_github_url(&asset.download_url) {
        return InstallResult::Error(
            "Refusing update: installer URL is not an allowed HTTPS GitHub origin.".to_string(),
        );
    }

    let Some(sums_asset) = &release.checksums_asset else {
        return InstallResult::Error(
            "Refusing update: release is missing required SHA256SUMS.txt checksum asset."
                .to_string(),
        );
    };
    if !is_trusted_github_url(&sums_asset.download_url) {
        return InstallResult::Error(
            "Refusing update: checksums URL is not an allowed HTTPS GitHub origin.".to_string(),
        );
    }

    let sums_resp = match agent
        .get(&sums_asset.download_url)
        .set("User-Agent", &user_agent())
        .call()
    {
        Ok(r) => r,
        Err(e) => {
            return InstallResult::Error(format!(
                "Failed downloading SHA256SUMS.txt: {e}"
            ))
        }
    };
    let sums_text = match sums_resp.into_string() {
        Ok(s) => s,
        Err(e) => {
            return InstallResult::Error(format!(
                "Failed reading SHA256SUMS.txt: {e}"
            ))
        }
    };
    let expected_sha256 = match parse_sha256_for_asset(&sums_text, &safe_name) {
        Some(hash) => hash,
        None => {
            return InstallResult::Error(format!(
                "SHA256SUMS.txt did not contain a valid checksum for {safe_name}"
            ))
        }
    };

    let resp = match agent
        .get(&asset.download_url)
        .set("User-Agent", &user_agent())
        .call()
    {
        Ok(r) => r,
        Err(e) => return InstallResult::Error(format!("Installer download failed: {e}")),
    };

    let staging_base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Deadbolt")
        .join("Updates")
        .join(format!("{}-{}", std::process::id(), chrono::Utc::now().timestamp_millis()));
    if let Err(e) = fs::create_dir_all(&staging_base) {
        return InstallResult::Error(format!("Failed creating update staging directory: {e}"));
    }
    let dest_path = staging_base.join(&safe_name);
    let mut reader = resp.into_reader();
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest_path)
    {
        Ok(f) => f,
        Err(e) => return InstallResult::Error(format!("Failed creating staged installer: {e}")),
    };

    const MAX_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;
    let mut total_bytes: u64 = 0;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total_bytes = total_bytes.saturating_add(n as u64);
                if total_bytes > MAX_INSTALLER_BYTES {
                    drop(file);
                    let _ = fs::remove_file(&dest_path);
                    return InstallResult::Error(
                        "Refusing update: installer exceeds 256 MiB size limit.".to_string(),
                    );
                }
                hasher.update(&buf[..n]);
                if let Err(e) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = fs::remove_file(&dest_path);
                    return InstallResult::Error(format!("Failed writing installer: {e}"));
                }
            }
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(&dest_path);
                return InstallResult::Error(format!("Download stream interrupted: {e}"));
            }
        }
    }
    let _ = file.flush();
    drop(file);

    let actual_sha256 = hex::encode(hasher.finalize());
    if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
        let _ = fs::remove_file(&dest_path);
        return InstallResult::Error(format!(
            "SHA-256 verification failed for {safe_name} (expected {expected_sha256}, got {actual_sha256})."
        ));
    }

    // Re-verify lock status right before UAC elevation so a lock started during download cannot be bypassed.
    if let Ok(mut pipe) = shared::pipe::WinPipeStream::connect_client(shared::PIPE_ADMIN) {
        if shared::protocol::write_frame(&mut pipe, &shared::protocol::AdminRequest::GetStatus)
            .is_ok()
        {
            if let Ok(shared::protocol::AdminResponse::Status { status }) =
                shared::protocol::read_frame::<_, shared::protocol::AdminResponse>(&mut pipe)
            {
                if status.locked || status.fail_closed_tamper {
                    let _ = fs::remove_file(&dest_path);
                    return InstallResult::Error(
                        "Update aborted: a lock became active during download.".to_string(),
                    );
                }
            }
        }
    }

    match shell_open_target(&dest_path.to_string_lossy(), "runas") {
        Ok(()) => InstallResult::LaunchedInstaller,
        Err(e) => InstallResult::Error(format!("Failed launching installer (UAC cancelled or blocked): {e}")),
    }
}

pub fn parse_sha256_for_asset(sums_text: &str, asset_name: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let is_hex64 = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        if !is_hex64 {
            continue;
        }
        if let Some(file_part) = parts.next() {
            let clean_name = file_part.trim_start_matches('*');
            let base = Path::new(clean_name)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(clean_name);
            if base.eq_ignore_ascii_case(asset_name) {
                return Some(hash.to_ascii_lowercase());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering_and_v_prefix_stripping() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.9", "0.1.10"));
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("v0.1.9", "v0.1.10"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(is_newer_version("0.1.0", "v0.2.0-rc.1"));
        assert!(!is_newer_version("0.2.0", "v0.2.0-rc.1"));
        assert!(is_newer_version("0.2.0-rc.1", "v0.2.0"));
    }

    #[test]
    fn update_installation_is_blocked_while_locked() {
        assert!(!can_install_update(true));
        assert!(can_install_update(false));
    }

    #[test]
    fn parses_sha256sums_formats() {
        let sums = "\
# comment
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Deadbolt-Setup-v0.2.0.exe
abcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcd *other.zip
";
        assert_eq!(
            parse_sha256_for_asset(sums, "Deadbolt-Setup-v0.2.0.exe").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(parse_sha256_for_asset(sums, "missing.exe"), None);
    }

    #[test]
    fn selects_versioned_and_fallback_installer_assets() {
        let versioned = vec![
            GithubAssetJson {
                name: "Deadbolt-Setup.exe".into(),
                browser_download_url: "https://example.com/fallback.exe".into(),
            },
            GithubAssetJson {
                name: "Deadbolt-Setup-v0.2.0.exe".into(),
                browser_download_url: "https://example.com/v0.2.0.exe".into(),
            },
        ];
        assert_eq!(
            select_installer_asset(&versioned).unwrap().name,
            "Deadbolt-Setup-v0.2.0.exe"
        );

        let fallback_only = vec![GithubAssetJson {
            name: "Deadbolt-Setup.exe".into(),
            browser_download_url: "https://example.com/fallback.exe".into(),
        }];
        assert_eq!(
            select_installer_asset(&fallback_only).unwrap().name,
            "Deadbolt-Setup.exe"
        );
    }

    #[test]
    fn evaluates_release_json_for_newer_and_current_versions() {
        let up_to_date = GithubReleaseJson {
            tag_name: format!("v{CURRENT_VERSION}"),
            name: None,
            body: None,
            html_url: None,
            assets: vec![],
        };
        assert!(matches!(
            evaluate_release_json(up_to_date),
            UpdateCheckResult::UpToDate { .. }
        ));

        let newer = GithubReleaseJson {
            tag_name: "v99.0.0".into(),
            name: Some("Deadbolt v99.0.0".into()),
            body: Some("Bug fixes".into()),
            html_url: Some("https://github.com/GZomeMain/Deadbolt/releases/tag/v99.0.0".into()),
            assets: vec![GithubAssetJson {
                name: "Deadbolt-Setup-v99.0.0.exe".into(),
                browser_download_url: "https://example.com/Deadbolt-Setup-v99.0.0.exe".into(),
            }],
        };
        match evaluate_release_json(newer) {
            UpdateCheckResult::UpdateAvailable(info) => {
                assert_eq!(info.version, "99.0.0");
                assert_eq!(info.installer_asset.unwrap().name, "Deadbolt-Setup-v99.0.0.exe");
            }
            other => panic!("expected UpdateAvailable, got {other:?}"),
        }
    }
}
