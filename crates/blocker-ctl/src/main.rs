use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use blocker_svc::enforcer::{evaluate_enforcement, EnforcementAction};
use blocker_svc::ipc::WinPipeStream;
use blocker_svc::win_os::{WinProcessEnumerator, WinWindowEnumerator};
use chrono::Utc;
use clap::{Parser, Subcommand};
use shared::os::{ProcessEnumerator, WindowEnumerator};
use shared::protocol::{
    read_frame, write_frame, AdminRequest, AdminResponse, UnlockChallengeInfo,
};
use shared::schema::{
    normalize_domain, BlockProfile, BlockRule, EffectiveRule, LockType, UnlockMethod,
};
use shared::PIPE_ADMIN;

#[derive(Parser)]
#[command(name = "blocker-ctl", about = "Deadbolt CLI controller & dry-run simulator")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Validate a Deadbolt BlockProfile JSON file without applying it
    Validate {
        #[arg(long, short)]
        file: PathBuf,
    },
    /// Query live status and blocks from blocker-svc over \\.\pipe\BlockerAdmin
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Apply or monotonically harden a BlockProfile via blocker-svc
    Apply {
        #[arg(long, short)]
        file: PathBuf,
    },
    /// Extend a locked block's duration by <seconds>
    Extend {
        #[arg(long)]
        block: Option<String>,
        #[arg(long, short)]
        seconds: u64,
    },
    /// Unlock a block using its server-side UnlockMethod challenge
    Unlock {
        #[arg(long)]
        block: String,
        #[arg(long)]
        response: Option<String>,
    },
    /// Delete an unlocked block by ID
    Delete {
        #[arg(long)]
        block: String,
    },
    /// Non-destructive simulation against currently running processes and windows
    DryRun {
        #[arg(long, short)]
        file: PathBuf,
    },
}

fn load_block_file(path: &PathBuf) -> Result<BlockProfile> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read block file {}", path.display()))?;
    let block: BlockProfile = serde_json::from_str(&raw)
        .with_context(|| format!("invalid Deadbolt BlockProfile JSON in {}", path.display()))?;
    validate_block_syntax(&block)?;
    Ok(block)
}

fn validate_rule_syntax(rule: &BlockRule) -> Result<()> {
    if let Some(yt) = &rule.youtube {
        for ch in &yt.channel_ids {
            if !ch.starts_with("UC") || ch.len() < 10 {
                bail!("invalid YouTube channel ID '{ch}' (expected canonical 'UC...' ID)");
            }
        }
        for handle in &yt.handles {
            if !handle.starts_with('@') || handle.len() < 2 {
                bail!("invalid YouTube handle '{handle}' (expected '@handle')");
            }
        }
    }
    if let Some(web) = &rule.websites {
        for d in &web.domains {
            if normalize_domain(d).is_none() {
                bail!("invalid website domain '{d}' (expected e.g. 'reddit.com')");
            }
        }
    }
    Ok(())
}

fn validate_block_syntax(block: &BlockProfile) -> Result<()> {
    if block.id.trim().is_empty() {
        bail!("block.id must not be empty");
    }
    validate_rule_syntax(&block.rule)
}

fn send_admin_request(req: &AdminRequest) -> Result<AdminResponse> {
    let mut stream = WinPipeStream::connect_client(PIPE_ADMIN)
        .context("failed to connect to \\\\.\\pipe\\BlockerAdmin (is blocker-svc running?)")?;
    write_frame(&mut stream, req)?;
    let resp: AdminResponse = read_frame(&mut stream)?;
    Ok(resp)
}

fn format_lock_type(lt: &LockType, now: chrono::DateTime<Utc>) -> String {
    match lt {
        LockType::Timer {
            remaining_monotonic_secs,
        } => format!("Timer({remaining_monotonic_secs}s left)"),
        LockType::Schedule {
            windows,
            lock_end_utc,
        } => {
            let rem = (*lock_end_utc - now).num_seconds().max(0);
            format!("Schedule({} windows, {rem}s until end)", windows.len())
        }
        LockType::Allowance {
            daily_budget_secs,
            used_today_secs,
            last_reset_day,
        } => format!(
            "Allowance({used_today_secs}s/{daily_budget_secs}s used, day={last_reset_day})"
        ),
        LockType::Routine {
            remaining_cycles,
            in_break,
            phase_remaining_secs,
            ..
        } => {
            let phase = if *in_break { "Break" } else { "Work" };
            format!("Routine({phase} {phase_remaining_secs}s left, {remaining_cycles} cycles)")
        }
    }
}

fn format_unlock_method(um: &UnlockMethod) -> String {
    match um {
        UnlockMethod::Unbreakable => "Unbreakable".into(),
        UnlockMethod::RandomText { char_count } => format!("RandomText({char_count} chars)"),
        UnlockMethod::Passcode { .. } => "Passcode".into(),
        UnlockMethod::Cooldown { wait_secs } => format!("Cooldown({wait_secs}s)"),
    }
}

fn read_line_prompt(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim_end_matches(&['\r', '\n'][..]).to_string())
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Validate { file } => {
            let block = load_block_file(&file)?;
            println!(
                "VALID: block '{}' (name='{}', mode={:?}, allowed_browsers={}, exempt_renderers={})",
                block.id,
                block.name,
                block.rule.mode,
                block.rule.allowed_browsers.len(),
                block.rule.exempt_renderer_exes.len()
            );
        }
        Commands::Status { json } => {
            let resp = send_admin_request(&AdminRequest::GetStatus)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&resp)?);
                if let AdminResponse::Error { message } = resp {
                    bail!("service error: {message}");
                }
            } else {
                match resp {
                    AdminResponse::Status { status } | AdminResponse::Ok { status, .. } => {
                        let now = Utc::now();
                        println!("Deadbolt Status:");
                        println!("  Locked:              {}", status.locked);
                        println!("  Effective Active:    {}", status.effective_rule.locked);
                        println!("  Rules Version:       {}", status.rules_version);
                        println!(
                            "  Remaining Monotonic: {}s",
                            status.effective_rule.remaining_monotonic_secs
                        );
                        println!("  Wall Clock Tampered: {}", status.wall_clock_tampered);
                        println!("  Fail-Closed Tamper:  {}", status.fail_closed_tamper);
                        if status.blocks.is_empty() {
                            println!("  Blocks:              (none)");
                        } else {
                            println!("  Blocks ({}):", status.blocks.len());
                            for b in &status.blocks {
                                println!(
                                    "    - [{}] {} (enabled={}, locked={}, blocking={}, lock={}, unlock={})",
                                    b.id,
                                    b.name,
                                    b.enabled,
                                    b.is_locked_at(now),
                                    b.is_actively_blocking(now),
                                    format_lock_type(&b.lock_type, now),
                                    format_unlock_method(&b.unlock_method),
                                );
                            }
                        }
                        if status.browser_heartbeats.is_empty() {
                            println!("  Browser Heartbeats:  (none connected)");
                        } else {
                            println!("  Browser Heartbeats:");
                            for hb in status.browser_heartbeats {
                                println!(
                                    "    - {} (pid={}, connected={}, verified={}, ext_id={}, last_pong={})",
                                    hb.browser_exe,
                                    hb.root_pid,
                                    hb.connected,
                                    hb.verified,
                                    hb.ext_id.as_deref().unwrap_or("-"),
                                    hb.last_pong_age_secs
                                        .map(|s| format!("{s}s ago"))
                                        .unwrap_or_else(|| "pending".into())
                                );
                            }
                        }
                    }
                    AdminResponse::Error { message } => {
                        bail!("service error: {message}");
                    }
                    AdminResponse::UnlockChallenge { .. } | AdminResponse::ActivityLog { .. } => {}
                }
            }
        }
        Commands::Apply { file } => {
            let block = load_block_file(&file)?;
            match send_admin_request(&AdminRequest::UpsertBlock { block })? {
                AdminResponse::Ok { message, status } => {
                    println!(
                        "OK: {message} (rules_version={}, blocks={}, remaining={}s)",
                        status.rules_version,
                        status.blocks.len(),
                        status.effective_rule.remaining_monotonic_secs
                    );
                }
                AdminResponse::Error { message } => bail!("rejected by blocker-svc: {message}"),
                AdminResponse::Status { .. }
                | AdminResponse::UnlockChallenge { .. }
                | AdminResponse::ActivityLog { .. } => {}
            }
        }
        Commands::Extend { block, seconds } => {
            let block_id = match block {
                Some(id) => id,
                None => match send_admin_request(&AdminRequest::GetStatus)? {
                    AdminResponse::Status { status } | AdminResponse::Ok { status, .. } => {
                        let now = Utc::now();
                        status
                            .blocks
                            .into_iter()
                            .find(|b| b.is_locked_at(now))
                            .map(|b| b.id)
                            .context("no locked block found; specify --block <id>")?
                    }
                    AdminResponse::Error { message } => bail!("service error: {message}"),
                    AdminResponse::UnlockChallenge { .. }
                    | AdminResponse::ActivityLog { .. } => bail!("unexpected response"),
                },
            };
            match send_admin_request(&AdminRequest::ExtendBlock {
                block_id,
                add_seconds: seconds,
            })? {
                AdminResponse::Ok { message, status } => {
                    println!(
                        "OK: {message} (new remaining={}s)",
                        status.effective_rule.remaining_monotonic_secs
                    );
                }
                AdminResponse::Error { message } => bail!("rejected by blocker-svc: {message}"),
                AdminResponse::Status { .. }
                | AdminResponse::UnlockChallenge { .. }
                | AdminResponse::ActivityLog { .. } => {}
            }
        }
        Commands::Unlock { block, response } => {
            let answer = match response {
                Some(r) => r,
                None => match send_admin_request(&AdminRequest::RequestUnlockChallenge {
                    block_id: block.clone(),
                })? {
                    AdminResponse::UnlockChallenge { challenge, .. } => match challenge {
                        UnlockChallengeInfo::RandomText { prompt } => {
                            println!("Type the exact challenge text below to unlock '{block}':");
                            println!("  {prompt}");
                            read_line_prompt("Response: ")?
                        }
                        UnlockChallengeInfo::Passcode => read_line_prompt("Enter passcode: ")?,
                        UnlockChallengeInfo::Cooldown {
                            wait_secs,
                            remaining_secs,
                        } => {
                            if remaining_secs > 0 {
                                println!(
                                    "Cooldown started for '{block}' ({remaining_secs}s / {wait_secs}s remaining). Re-run unlock once cooldown elapses."
                                );
                                return Ok(());
                            }
                            String::new()
                        }
                    },
                    AdminResponse::Error { message } => bail!("unlock rejected: {message}"),
                    _ => bail!("unexpected response to RequestUnlockChallenge"),
                },
            };

            match send_admin_request(&AdminRequest::SubmitUnlockChallenge {
                block_id: block,
                response: answer,
            })? {
                AdminResponse::Ok { message, status } => {
                    println!(
                        "OK: {message} (rules_version={}, locked={})",
                        status.rules_version, status.locked
                    );
                }
                AdminResponse::Error { message } => bail!("unlock rejected: {message}"),
                _ => {}
            }
        }
        Commands::Delete { block } => {
            match send_admin_request(&AdminRequest::DeleteBlock { block_id: block })? {
                AdminResponse::Ok { message, status } => {
                    println!(
                        "OK: {message} (rules_version={}, blocks={})",
                        status.rules_version,
                        status.blocks.len()
                    );
                }
                AdminResponse::Error { message } => bail!("rejected by blocker-svc: {message}"),
                _ => {}
            }
        }
        Commands::DryRun { file } => {
            let block = load_block_file(&file)?;
            let eff = EffectiveRule::from_single_rule(
                &block.rule,
                block.display_remaining_secs(Utc::now()),
            );
            let procs = WinProcessEnumerator::new().enumerate_processes()?;
            let wins = WinWindowEnumerator.enumerate_windows()?;
            let actions = evaluate_enforcement(&eff, &procs, &wins, std::process::id());

            println!(
                "Deadbolt Dry-Run for block '{}' ({} processes, {} visible windows scanned):",
                block.id,
                procs.len(),
                wins.len()
            );
            if actions.is_empty() {
                println!("  No processes or windows would be terminated/closed.");
            } else {
                let proc_map: std::collections::HashMap<u32, &shared::os::ProcessInfo> =
                    procs.iter().map(|p| (p.pid, p)).collect();
                for action in &actions {
                    match action {
                        EnforcementAction::TerminateProcess {
                            pid,
                            exe,
                            full_path,
                            reason,
                        } => {
                            let orig = proc_map
                                .get(pid)
                                .and_then(|p| p.original_filename.as_deref())
                                .unwrap_or("-");
                            let cmd = proc_map
                                .get(pid)
                                .and_then(|p| p.cmdline.as_deref())
                                .unwrap_or("-");
                            let cmd_short: String = cmd.chars().take(120).collect();
                            println!(
                                "  [WOULD TERMINATE] pid={pid} exe={exe} orig=\"{orig}\" path=\"{full_path}\" cmd=\"{cmd_short}\" reason=\"{reason}\""
                            );
                        }
                        EnforcementAction::CloseWindow {
                            hwnd,
                            pid,
                            title,
                            reason,
                        } => {
                            println!(
                                "  [WOULD CLOSE WINDOW] hwnd=0x{hwnd:X} pid={pid} title=\"{title}\" reason=\"{reason}\""
                            );
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::schema::{BlockMode, YoutubeRule};

    #[test]
    fn validates_youtube_channel_id_format() {
        let mut block = BlockProfile {
            id: "study-lock".into(),
            name: "Study Lock".into(),
            enabled: true,
            rule: BlockRule {
                mode: BlockMode::Allowlist,
                blocked_exes: vec![],
                blocked_window_titles: vec![],
                allowed_browsers: vec![],
                exempt_renderer_exes: vec![],
                youtube: Some(YoutubeRule {
                    mode: BlockMode::Allowlist,
                    channel_ids: vec!["bad_channel_name".into()],
                    handles: vec![],
                    block_home_feed: true,
                    block_shorts: true,
                    block_search: true,
                    block_embeds: true,
                    block_live: false,
                }),
                websites: None,
                block_pip: false,
            },
            lock_type: LockType::Timer {
                remaining_monotonic_secs: 3600,
            },
            unlock_method: UnlockMethod::Unbreakable,
        };
        assert!(validate_block_syntax(&block).is_err());

        block.rule.youtube.as_mut().unwrap().channel_ids =
            vec!["UCxxxxxxxxxxxxxxxxxxxxxx".into()];
        assert!(validate_block_syntax(&block).is_ok());
    }
}
