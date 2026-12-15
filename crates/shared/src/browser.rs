use crate::os::ProcessInfo;
use crate::schema::{BrowserEngine, ExemptRenderer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserSignature {
    pub canonical_exe: &'static str,
    pub engine: BrowserEngine,
    pub original_filenames: &'static [&'static str],
    pub product_names: &'static [&'static str],
}

pub const KNOWN_BROWSERS: &[BrowserSignature] = &[
    BrowserSignature {
        canonical_exe: "chrome.exe",
        engine: BrowserEngine::Chromium,
        original_filenames: &["chrome.exe"],
        product_names: &["google chrome"],
    },
    BrowserSignature {
        canonical_exe: "msedge.exe",
        engine: BrowserEngine::Chromium,
        original_filenames: &["msedge.exe"],
        product_names: &["microsoft edge"],
    },
    BrowserSignature {
        canonical_exe: "brave.exe",
        engine: BrowserEngine::Chromium,
        original_filenames: &["brave.exe"],
        product_names: &["brave browser", "brave"],
    },
    BrowserSignature {
        canonical_exe: "vivaldi.exe",
        engine: BrowserEngine::Chromium,
        original_filenames: &["vivaldi.exe"],
        product_names: &["vivaldi"],
    },
    BrowserSignature {
        canonical_exe: "opera.exe",
        engine: BrowserEngine::Chromium,
        original_filenames: &["opera.exe"],
        product_names: &["opera internet browser", "opera"],
    },
    BrowserSignature {
        canonical_exe: "chromium.exe",
        engine: BrowserEngine::Chromium,
        original_filenames: &["chromium.exe"],
        product_names: &["chromium"],
    },
    BrowserSignature {
        canonical_exe: "thorium.exe",
        engine: BrowserEngine::Chromium,
        original_filenames: &["thorium.exe", "chrome.exe"],
        product_names: &["thorium"],
    },
    BrowserSignature {
        canonical_exe: "firefox.exe",
        engine: BrowserEngine::Gecko,
        original_filenames: &["firefox.exe"],
        product_names: &["firefox", "mozilla firefox"],
    },
    BrowserSignature {
        canonical_exe: "zen.exe",
        engine: BrowserEngine::Gecko,
        original_filenames: &["zen.exe", "firefox.exe"],
        product_names: &["zen", "zen browser"],
    },
    BrowserSignature {
        canonical_exe: "librewolf.exe",
        engine: BrowserEngine::Gecko,
        original_filenames: &["librewolf.exe", "firefox.exe"],
        product_names: &["librewolf"],
    },
    BrowserSignature {
        canonical_exe: "floorp.exe",
        engine: BrowserEngine::Gecko,
        original_filenames: &["floorp.exe", "firefox.exe"],
        product_names: &["floorp"],
    },
    BrowserSignature {
        canonical_exe: "waterfox.exe",
        engine: BrowserEngine::Gecko,
        original_filenames: &["waterfox.exe", "firefox.exe"],
        product_names: &["waterfox"],
    },
];

fn split_words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

fn product_name_matches(prod_lower: &str, candidate: &str) -> bool {
    let prod_words = split_words(prod_lower);
    let cand_words = split_words(candidate);
    if cand_words.is_empty() || prod_words.len() < cand_words.len() {
        return false;
    }
    prod_words
        .windows(cand_words.len())
        .any(|window| window == cand_words.as_slice())
}

/// Identifies a known browser by executable name OR PE `OriginalFilename` / `ProductName`
/// so renamed executables cannot bypass enforcement.
pub fn identify_browser(proc_info: &ProcessInfo) -> Option<BrowserSignature> {
    let exe_lower = proc_info.exe_name.to_ascii_lowercase();
    let orig_lower = proc_info
        .original_filename
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    let prod_lower = proc_info
        .product_name
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    // WebView2 is handled by the heuristic renderer exemption check (path-verified), not as msedge.exe.
    if exe_lower == "msedgewebview2.exe" || orig_lower.as_deref() == Some("msedgewebview2.exe") {
        return None;
    }

    // 1. Prefer whole-word ProductName match first (distinguishes Zen/Floorp/Thorium if OriginalFilename is firefox.exe/chrome.exe)
    if let Some(prod) = &prod_lower {
        for sig in KNOWN_BROWSERS {
            if sig
                .product_names
                .iter()
                .any(|p| product_name_matches(prod, p))
            {
                return Some(*sig);
            }
        }
    }

    // 2. Match executable name
    for sig in KNOWN_BROWSERS {
        if exe_lower == sig.canonical_exe {
            return Some(*sig);
        }
    }

    // 3. Match exact PE OriginalFilename (catches renamed browser binaries like my_secret_browser.exe)
    if let Some(orig) = &orig_lower {
        for sig in KNOWN_BROWSERS {
            if sig.original_filenames.iter().any(|o| orig == o) {
                return Some(*sig);
            }
        }
    }

    None
}

/// Tokenizes a Windows command line respecting double quotes.
pub fn split_windows_cmdline(cmdline: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = cmdline.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            '\\' => {
                let mut slash_count = 1usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    slash_count += 1;
                }
                if chars.peek() == Some(&'"') {
                    for _ in 0..(slash_count / 2) {
                        current.push('\\');
                    }
                    if slash_count % 2 == 1 {
                        current.push('"');
                        chars.next();
                    }
                } else {
                    for _ in 0..slash_count {
                        current.push('\\');
                    }
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

fn normalize_cli_flag(lower: &str) -> String {
    if let Some(rest) = lower.strip_prefix('/') {
        format!("--{rest}")
    } else if lower.starts_with('-') && !lower.starts_with("--") {
        format!("-{lower}")
    } else {
        lower.to_string()
    }
}

/// Detects bypass CLI flags on Chromium or Gecko browsers.
/// Returns the offending flag description if a bypass is detected.
pub fn detect_bypass_flags(
    engine: BrowserEngine,
    cmdline: &str,
    allowed_user_data_dirs: &[String],
) -> Option<String> {
    let args = split_windows_cmdline(cmdline);
    if args.is_empty() {
        return None;
    }

    // Skip argv[0] (executable path)
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        let lower = arg.to_ascii_lowercase();
        let norm_flag = normalize_cli_flag(&lower);

        match engine {
            BrowserEngine::Chromium => {
                const CHROMIUM_FLAGS: &[&str] = &[
                    "--incognito",
                    "--inprivate",
                    "--guest",
                    "--tor",
                    "--disable-extensions",
                    "--load-extension",
                    "--profile-directory",
                    "--remote-debugging-port",
                    "--headless",
                ];
                for flag in CHROMIUM_FLAGS {
                    if norm_flag == *flag || norm_flag.starts_with(&format!("{flag}=")) {
                        return Some(arg.clone());
                    }
                }
                if norm_flag == "--user-data-dir" || norm_flag.starts_with("--user-data-dir=") {
                    let dir_val = if let Some((_, val)) = arg.split_once('=') {
                        Some(val.to_string())
                    } else {
                        args.get(i + 1).cloned()
                    };

                    if allowed_user_data_dirs.is_empty() {
                        return Some(arg.clone());
                    }
                    let Some(dir_val) = dir_val else {
                        return Some(arg.clone());
                    };
                    let norm_val = normalize_path(&dir_val);
                    let permitted = allowed_user_data_dirs
                        .iter()
                        .any(|allowed| normalize_path(allowed) == norm_val);
                    if !permitted {
                        return Some(format!("--user-data-dir={dir_val}"));
                    }
                    if !lower.contains('=') {
                        i += 1;
                    }
                }
            }
            BrowserEngine::Gecko => {
                const GECKO_FLAGS: &[&str] = &[
                    "--private",
                    "--private-window",
                    "--safe-mode",
                    "--p",
                    "--profile",
                    "--allow-downgrade",
                ];
                for flag in GECKO_FLAGS {
                    if norm_flag == *flag || norm_flag.starts_with(&format!("{flag}=")) {
                        return Some(arg.clone());
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn normalize_path(p: &str) -> String {
    p.trim()
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if h.len() < n.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Heuristically detects Chromium (`--type=renderer`) or Gecko (`-contentproc`) child processes.
pub fn detect_heuristic_renderer(cmdline: &str) -> Option<BrowserEngine> {
    if !contains_ascii_case_insensitive(cmdline, "--type=renderer")
        && !contains_ascii_case_insensitive(cmdline, "-contentproc")
    {
        return None;
    }
    let args = split_windows_cmdline(cmdline);
    for arg in args.iter().skip(1) {
        let lower = arg.to_ascii_lowercase();
        if lower == "--type=renderer" {
            return Some(BrowserEngine::Chromium);
        }
        if lower == "-contentproc" {
            return Some(BrowserEngine::Gecko);
        }
    }
    None
}

/// Checks if a process is an exempted renderer (verified system `msedgewebview2.exe` or
/// configured in `exempt_renderer_exes`).
pub fn is_exempt_renderer(proc_info: &ProcessInfo, exemptions: &[ExemptRenderer]) -> bool {
    let exe_lower = proc_info.exe_name.to_ascii_lowercase();
    let path_lower = proc_info.full_path.to_ascii_lowercase();
    let orig_lower = proc_info
        .original_filename
        .as_deref()
        .map(str::to_ascii_lowercase);

    // Built-in exemption for Windows system EdgeWebView2
    if exe_lower == "msedgewebview2.exe"
        && orig_lower.as_deref() == Some("msedgewebview2.exe")
        && (path_lower.contains(r"\microsoft\edgewebview\"))
    {
        return true;
    }

    for ex in exemptions {
        if exe_lower != ex.exe.trim().to_ascii_lowercase() {
            continue;
        }
        if let Some(expected_orig) = &ex.original_filename {
            if orig_lower.as_deref() != Some(expected_orig.trim().to_ascii_lowercase().as_str()) {
                continue;
            }
        }
        if let Some(expected_path) = &ex.path_contains {
            if !path_lower.contains(&expected_path.trim().to_ascii_lowercase()) {
                continue;
            }
        }
        return true;
    }

    false
}

/// Checks if a process is a Brave Tor/VPN companion (always blocked when Brave/web is locked).
pub fn is_brave_companion_bypass(exe_name: &str) -> bool {
    let lower = exe_name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "tor.exe" | "tor-gencert.exe" | "snowflake-client.exe" | "obfs4proxy.exe"
    ) || lower.starts_with("brave_vpn")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renamed_pe_original_filename_is_detected() {
        let proc_info = ProcessInfo {
            pid: 4242,
            parent_pid: 100,
            creation_time_100ns: 1,
            exe_name: "definitely_not_chrome.exe".into(),
            full_path: r"C:\Temp\definitely_not_chrome.exe".into(),
            cmdline: None,
            original_filename: Some("chrome.exe".into()),
            product_name: Some("Google Chrome".into()),
        };
        let sig = identify_browser(&proc_info).expect("must detect renamed chrome");
        assert_eq!(sig.canonical_exe, "chrome.exe");
        assert_eq!(sig.engine, BrowserEngine::Chromium);

        let svchost = ProcessInfo {
            pid: 500,
            parent_pid: 1,
            creation_time_100ns: 1,
            exe_name: "svchost.exe".into(),
            full_path: r"C:\Windows\System32\svchost.exe".into(),
            cmdline: None,
            original_filename: Some("svchost.exe.mui".into()),
            product_name: Some("Microsoft® Windows® Operating System".into()),
        };
        assert!(identify_browser(&svchost).is_none());

        for deceptive in ["Knowledge Base", "Citizen App", "Operating System"] {
            let p = ProcessInfo {
                pid: 501,
                parent_pid: 1,
                creation_time_100ns: 1,
                exe_name: "unrelated.exe".into(),
                full_path: r"C:\Program Files\App\unrelated.exe".into(),
                cmdline: None,
                original_filename: Some("unrelated.exe".into()),
                product_name: Some(deceptive.into()),
            };
            assert!(
                identify_browser(&p).is_none(),
                "false positive on deceptive ProductName '{deceptive}'"
            );
        }
    }

    #[test]
    fn bypass_cli_flags_detected_for_chromium_and_gecko() {
        assert!(detect_bypass_flags(
            BrowserEngine::Chromium,
            r#""C:\Program Files\Brave\brave.exe" --incognito"#,
            &[]
        )
        .is_some());

        assert!(detect_bypass_flags(
            BrowserEngine::Chromium,
            r#""chrome.exe" --load-extension=C:\tmp\ext"#,
            &[]
        )
        .is_some());

        // Empty allowed_user_data_dirs blocks explicit --user-data-dir
        assert!(detect_bypass_flags(
            BrowserEngine::Chromium,
            r#""brave.exe" --user-data-dir="C:\Temp\CleanProfile""#,
            &[]
        )
        .is_some());

        // Default launch without --user-data-dir is allowed
        assert!(detect_bypass_flags(
            BrowserEngine::Chromium,
            r#""brave.exe" https://youtube.com"#,
            &[]
        )
        .is_none());

        // Allowed user-data-dir passes
        assert!(detect_bypass_flags(
            BrowserEngine::Chromium,
            r#""brave.exe" --user-data-dir="C:\Users\Me\AppData\Local\BraveSoftware\Brave-Browser\User Data""#,
            &[r"C:\Users\Me\AppData\Local\BraveSoftware\Brave-Browser\User Data".into()]
        )
        .is_none());

        // Gecko flags
        assert!(detect_bypass_flags(
            BrowserEngine::Gecko,
            r#""zen.exe" -private-window"#,
            &[]
        )
        .is_some());
        assert!(detect_bypass_flags(
            BrowserEngine::Gecko,
            r#""firefox.exe" -P WorkProfile"#,
            &[]
        )
        .is_some());
        assert!(detect_bypass_flags(
            BrowserEngine::Gecko,
            r#""zen.exe" --safe-mode"#,
            &[]
        )
        .is_some());
    }

    #[test]
    fn heuristic_renderer_and_exemptions() {
        assert_eq!(
            detect_heuristic_renderer(r#""foo.exe" --type=renderer --lang=en-US"#),
            Some(BrowserEngine::Chromium)
        );
        assert_eq!(
            detect_heuristic_renderer(r#""bar.exe" -contentproc --channel=1"#),
            Some(BrowserEngine::Gecko)
        );

        let webview = ProcessInfo {
            pid: 10,
            parent_pid: 1,
            creation_time_100ns: 1,
            exe_name: "msedgewebview2.exe".into(),
            full_path: r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\130.0\msedgewebview2.exe".into(),
            cmdline: Some(r#""msedgewebview2.exe" --type=renderer"#.into()),
            original_filename: Some("msedgewebview2.exe".into()),
            product_name: Some("Microsoft Edge WebView2".into()),
        };
        assert!(is_exempt_renderer(&webview, &[]));

        let obsidian = ProcessInfo {
            pid: 11,
            parent_pid: 1,
            creation_time_100ns: 1,
            exe_name: "Obsidian.exe".into(),
            full_path: r"C:\Users\User\AppData\Local\Programs\obsidian\Obsidian.exe".into(),
            cmdline: Some(r#""Obsidian.exe" --type=renderer"#.into()),
            original_filename: Some("Obsidian.exe".into()),
            product_name: Some("Obsidian".into()),
        };
        assert!(!is_exempt_renderer(&obsidian, &[]));
        assert!(is_exempt_renderer(
            &obsidian,
            &[ExemptRenderer {
                exe: "obsidian.exe".into(),
                original_filename: Some("Obsidian.exe".into()),
                path_contains: None,
            }]
        ));
    }
}
