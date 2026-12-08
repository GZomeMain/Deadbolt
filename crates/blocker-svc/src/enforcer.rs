use std::collections::HashSet;

use shared::browser::{
    detect_bypass_flags, detect_heuristic_renderer, identify_browser, is_brave_companion_bypass,
    is_exempt_renderer,
};
use shared::os::{ProcessInfo, ProcessTerminator, WindowInfo};
use shared::schema::{BlockProfile, EffectiveRule, LockType};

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

/// Returns the IDs of enabled `Allowance` blocks that currently have matching activity
/// (running blocked app, matching window title, or active YouTube tab).
pub fn detect_active_allowances(
    blocks: &[BlockProfile],
    processes: &[ProcessInfo],
    windows: &[WindowInfo],
    youtube_active_from_ext: bool,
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

        if app_running || win_matching || yt_matching {
            active_ids.insert(block.id.clone());
        }
    }

    active_ids
}

/// Evaluates all process, browser, CLI-arg, heuristic renderer, and window-title rules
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

    let blocked_exes_lower: Vec<String> = rule
        .blocked_exes
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();

    let brave_is_locked = rule.has_browser_or_youtube_block()
        || blocked_exes_lower.iter().any(|e| e == "brave.exe");

    let browser_block_active = rule.has_browser_or_youtube_block();

    for proc_info in processes {
        if proc_info.pid <= 4 || proc_info.pid == self_pid {
            continue;
        }

        let exe_lower = proc_info.exe_name.to_ascii_lowercase();

        // 1. Direct blocked_exes match (by exe name OR PE OriginalFilename)
        if !blocked_exes_lower.is_empty() {
            let matches_blocked_exe = blocked_exes_lower.iter().any(|b| {
                exe_lower == *b
                    || proc_info
                        .original_filename
                        .as_deref()
                        .map(|o| o.eq_ignore_ascii_case(b))
                        .unwrap_or(false)
            });
            if matches_blocked_exe {
                terminated_pids.insert(proc_info.pid);
                actions.push(EnforcementAction::TerminateProcess {
                    pid: proc_info.pid,
                    exe: proc_info.exe_name.clone(),
                    full_path: proc_info.full_path.clone(),
                    reason: "matched blocked_exes".to_string(),
                });
                continue;
            }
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

        if browser_block_active {
            // 3. Known browser detection (exe + PE OriginalFilename / ProductName)
            if let Some(sig) = identify_browser(proc_info) {
                if rule.restricts_browsers {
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
            } else if rule.restricts_browsers {
                if let Some(cmdline) = &proc_info.cmdline {
                    // 4. Heuristic renderer enforcement (--type=renderer / -contentproc) for unlisted exes
                    if let Some(engine) = detect_heuristic_renderer(cmdline) {
                        if !is_exempt_renderer(proc_info, &rule.exempt_renderer_exes) {
                            terminated_pids.insert(proc_info.pid);
                            actions.push(EnforcementAction::TerminateProcess {
                                pid: proc_info.pid,
                                exe: proc_info.exe_name.clone(),
                                full_path: proc_info.full_path.clone(),
                                reason: format!(
                                    "unlisted {:?} renderer process (--type=renderer / -contentproc)",
                                    engine
                                ),
                            });
                            continue;
                        }
                    }
                }
            }
        }
    }

    // 5. Top-level window title enforcement (uses WM_CLOSE so generic hosts like Settings close cleanly)
    let blocked_titles_lower: Vec<String> = rule
        .blocked_window_titles
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    if !blocked_titles_lower.is_empty() {
        for win in windows {
            if win.pid == self_pid || terminated_pids.contains(&win.pid) {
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
            }
        }
    }

    actions
}

/// Executes enforcement actions via `ProcessTerminator`.
pub fn execute_actions(terminator: &dyn ProcessTerminator, actions: &[EnforcementAction]) {
    for action in actions {
        match action {
            EnforcementAction::TerminateProcess { pid, .. } => {
                let _ = terminator.terminate_process(*pid);
            }
            EnforcementAction::CloseWindow { hwnd, .. } => {
                let _ = terminator.close_window(*hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::schema::{AllowedBrowser, BlockMode, BlockRule, BrowserEngine, ExemptRenderer};

    #[test]
    fn enforces_renamed_browser_bypass_flags_and_exempt_renderer() {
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
            // Exempt Obsidian.exe renderer should NOT be terminated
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
            // Unlisted Electron renderer should be terminated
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
        assert_eq!(actions.len(), 4);
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 100, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 101, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 104, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::CloseWindow { hwnd: 999, .. })));
        assert!(!actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 102 | 103, .. })));
    }

    #[test]
    fn enforces_webview2_path_check_and_blocks_spoofed_webview() {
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
            },
            3600,
        );

        let procs = vec![
            // Genuine system EdgeWebView2 -> exempted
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
            // Spoofed msedgewebview2.exe in C:\Temp -> terminated!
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
        assert!(!actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 200, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 201, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::TerminateProcess { pid: 202, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::CloseWindow { hwnd: 111, .. })));
        assert!(actions.iter().any(|a| matches!(a, EnforcementAction::CloseWindow { hwnd: 112, .. })));
    }
}
