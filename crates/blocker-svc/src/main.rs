use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use blocker_svc::enforcer::{detect_active_allowances, evaluate_enforcement, execute_actions};
use blocker_svc::heartbeat::{HeartbeatCoordinator, WinPipeClientVerifier};
use blocker_svc::ipc::{
    run_admin_pipe_server, run_heartbeat_pipe_server, SharedServiceState, UnlockCoordinator,
};
use blocker_svc::session::{ensure_session_agent_running, run_session_agent_loop};
use blocker_svc::win_os::{
    WinDpapiProtector, WinProcessEnumerator, WinProcessTerminator, WinWindowEnumerator,
};
use shared::clock::{ClockSource, LockClockTracker, WinClockSource};
use shared::os::{ProcessEnumerator, WindowEnumerator};
use shared::schema::{
    BlockMode, BlockProfile, BlockRule, LockType, PersistedState, StateLoadOutcome, StateStore,
    UnlockMethod,
};
use shared::scm::{
    clear_dev_clean_stop, is_dev_clean_stop_marked, mark_dev_clean_stop, ServiceController,
    ServiceRunState, WinServiceController,
};
use shared::{PIPE_ADMIN, PIPE_HEARTBEAT, STATE_FILE, STATE_KEY_FILE, WATCHDOG_SVC_NAME};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
use windows_service::{define_windows_service, service_dispatcher};

const SERVICE_NAME: &str = "BlockerSvc";

define_windows_service!(ffi_service_main, my_service_main);

fn my_service_main(_arguments: Vec<OsString>) {
    if let Err(e) = run_service() {
        eprintln!("BlockerSvc error: {e}");
    }
}

fn run_service() -> windows_service::Result<()> {
    clear_dev_clean_stop(SERVICE_NAME);

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_for_handler = Arc::clone(&stop_flag);
    let handle_slot: Arc<OnceLock<ServiceStatusHandle>> = Arc::new(OnceLock::new());
    let handle_for_cb = Arc::clone(&handle_slot);

    let status_handle =
        service_control_handler::register(SERVICE_NAME, move |control_event| match control_event {
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if matches!(control_event, ServiceControl::Stop) {
                    mark_dev_clean_stop(SERVICE_NAME);
                }
                if let Some(h) = handle_for_cb.get() {
                    let _ = h.set_service_status(ServiceStatus {
                        service_type: ServiceType::OWN_PROCESS,
                        current_state: ServiceState::StopPending,
                        controls_accepted: ServiceControlAccept::empty(),
                        exit_code: ServiceExitCode::Win32(0),
                        checkpoint: 1,
                        wait_hint: Duration::from_secs(5),
                        process_id: None,
                    });
                }
                stop_for_handler.store(true, Ordering::SeqCst);
                ServiceControlHandlerResult::NoError
            }
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;

    let _ = handle_slot.set(status_handle);

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    })?;

    run_core_loop(stop_flag, true);

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    })?;

    Ok(())
}

fn load_initial_state<P: shared::os::DataProtector>(
    store: &StateStore<P>,
    clock: &dyn ClockSource,
) -> PersistedState {
    match store.load() {
        StateLoadOutcome::Loaded(s) => s,
        StateLoadOutcome::NotInitialized => PersistedState {
            rules_version: 1,
            blocks: Vec::new(),
            last_checkpoint_utc: clock.wall_utc(),
            last_checkpoint_monotonic_ms: clock.monotonic_ms(),
            last_sntp_verified_utc: None,
            wall_clock_tampered: false,
            fail_closed_tamper: false,
            active_cooldowns: BTreeMap::new(),
            bypass_tokens: shared::schema::BYPASS_TOKEN_CAP,
            last_bypass_token_mint_utc: None,
        },
        StateLoadOutcome::Tampered(reason) => {
            eprintln!("CRITICAL: state tamper detected ({reason}); failing closed");
            PersistedState {
                rules_version: 1,
                blocks: vec![BlockProfile {
                    id: "tamper-fail-closed".into(),
                    name: "Tamper Fail-Closed".into(),
                    enabled: true,
                    rule: BlockRule {
                        mode: BlockMode::Allowlist,
                        blocked_exes: vec!["taskmgr.exe".into(), "regedit.exe".into()],
                        blocked_window_titles: vec![
                            "Registry Editor".into(),
                            "Date & time".into(),
                            "Installed apps".into(),
                        ],
                        allowed_browsers: vec![],
                        exempt_renderer_exes: vec![],
                        youtube: None,
                        websites: None,
                        block_pip: false,
                    },
                    lock_type: LockType::Timer {
                        remaining_monotonic_secs: 365 * 24 * 3600,
                    },
                    unlock_method: UnlockMethod::Unbreakable,
                }],
                last_checkpoint_utc: clock.wall_utc(),
                last_checkpoint_monotonic_ms: clock.monotonic_ms(),
                last_sntp_verified_utc: None,
                wall_clock_tampered: true,
                fail_closed_tamper: true,
                active_cooldowns: BTreeMap::new(),
                bypass_tokens: 0,
                last_bypass_token_mint_utc: None,
            }
        }
    }
}

fn run_core_loop(stop_flag: Arc<AtomicBool>, is_service_mode: bool) {
    let clock: Arc<dyn ClockSource> = Arc::new(WinClockSource);
    let store = StateStore::new(STATE_FILE, STATE_KEY_FILE, WinDpapiProtector);
    let mut initial_state = load_initial_state(&store, clock.as_ref());
    let tracker = LockClockTracker::from_persisted(clock.as_ref(), &mut initial_state);

    let shared = Arc::new(Mutex::new((
        SharedServiceState {
            state: initial_state,
            store,
            heartbeat: HeartbeatCoordinator::new(),
            hb_writers: HashMap::new(),
            unlocks: UnlockCoordinator::default(),
        },
        tracker,
    )));

    // Spawn \\.\pipe\BlockerAdmin IPC server thread
    let ipc_shared = Arc::clone(&shared);
    let ipc_clock = Arc::clone(&clock);
    let ipc_stop = Arc::clone(&stop_flag);
    let admin_handle = std::thread::spawn(move || {
        if let Err(e) = run_admin_pipe_server(PIPE_ADMIN, ipc_shared, ipc_clock, ipc_stop) {
            eprintln!("Admin IPC server exited: {e}");
        }
    });

    // Spawn \\.\pipe\BlockerHB heartbeat server thread
    let hb_shared = Arc::clone(&shared);
    let hb_clock = Arc::clone(&clock);
    let hb_stop = Arc::clone(&stop_flag);
    let verifier = Arc::new(WinPipeClientVerifier::from_current_exe());
    let hb_handle = std::thread::spawn(move || {
        if let Err(e) = run_heartbeat_pipe_server(PIPE_HEARTBEAT, hb_shared, hb_clock, verifier, hb_stop) {
            eprintln!("Heartbeat IPC server exited: {e}");
        }
    });

    let proc_enum = WinProcessEnumerator::new();
    let win_enum = WinWindowEnumerator;
    let terminator = WinProcessTerminator;
    let self_pid = std::process::id();
    let self_exe = std::env::current_exe().ok();
    let mut last_sntp_check = Instant::now() - Duration::from_secs(300);
    let mut last_session_check = Instant::now() - Duration::from_secs(2);
    let mut prev_loop_mono_ms = clock.monotonic_ms();

    while !stop_flag.load(Ordering::SeqCst) {
        if is_service_mode && last_session_check.elapsed() >= Duration::from_secs(2) {
            last_session_check = Instant::now();
            if let Some(exe) = &self_exe {
                ensure_session_agent_running(exe, &proc_enum);
            }
            // Reciprocal watchdog monitor: restart BlockerWatchdog only if Stopped (never StopPending or clean dev stop)
            let scm = WinServiceController;
            if let Ok(ServiceRunState::Stopped) = scm.query_service_state(WATCHDOG_SVC_NAME) {
                if !is_dev_clean_stop_marked(WATCHDOG_SVC_NAME) {
                    let _ = scm.start_service(WATCHDOG_SVC_NAME);
                }
            }
        }

        let try_sntp = last_sntp_check.elapsed() >= Duration::from_secs(300);
        if try_sntp {
            last_sntp_check = Instant::now();
        }
        // Perform blocking SNTP network I/O outside `shared` mutex.
        let sntp_utc = if try_sntp { clock.query_sntp() } else { None };

        let now_mono = clock.monotonic_ms();
        let wake_jumped = now_mono.saturating_sub(prev_loop_mono_ms) > 5_000;
        prev_loop_mono_ms = now_mono;

        let (has_active_or_allowance, blocks_snapshot, yt_active, active_hosts) = {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let (ref mut svc_state, _) = *guard;
            if wake_jumped {
                svc_state.heartbeat.on_system_wake(now_mono);
            }
            let any_enabled = svc_state.state.fail_closed_tamper
                || svc_state.state.blocks.iter().any(|b| b.enabled);
            let yt_active = svc_state.heartbeat.any_youtube_active(now_mono);
            let active_hosts = svc_state.heartbeat.active_hosts(now_mono);
            (
                any_enabled,
                if any_enabled {
                    svc_state.state.blocks.clone()
                } else {
                    Vec::new()
                },
                yt_active,
                active_hosts,
            )
        };

        let snapshot = if has_active_or_allowance {
            proc_enum
                .enumerate_processes()
                .ok()
                .map(|procs| (procs, win_enum.enumerate_windows().unwrap_or_default()))
        } else {
            None
        };

        let active_allowances = if let Some((ref procs, ref wins)) = snapshot {
            detect_active_allowances(&blocks_snapshot, procs, wins, yt_active, &active_hosts)
        } else {
            HashSet::new()
        };

        let effective_rule = {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let (ref mut svc_state, ref mut clock_tracker) = *guard;
            svc_state.apply_clock_tick_with_sntp(
                clock.as_ref(),
                clock_tracker,
                sntp_utc,
                &active_allowances,
            );

            // Issue 3-second HMAC ping challenges to connected extensions
            let pings = svc_state
                .heartbeat
                .next_pings(now_mono, svc_state.state.rules_version);
            for (pid, ping_msg) in pings {
                if let Some((_conn_id, tx)) = svc_state.hb_writers.get(&pid) {
                    let _ = tx.send(ping_msg);
                }
            }

            svc_state.effective_rule(clock_tracker.trusted_utc())
        };

        if effective_rule.is_locked() {
            if let Some((procs, wins)) = snapshot {
                let mut actions = evaluate_enforcement(&effective_rule, &procs, &wins, self_pid);
                let hb_actions = {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .0
                        .heartbeat
                        .evaluate_timeouts(&effective_rule, &procs, now_mono)
                };
                actions.extend(hb_actions);
                execute_actions(&terminator, &actions);
            }
        }

        for _ in 0..5 {
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    let _ = admin_handle.join();
    let _ = hb_handle.join();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--session-agent") {
        let stop_flag = Arc::new(AtomicBool::new(false));
        run_session_agent_loop(stop_flag);
        return;
    }
    if args.iter().any(|a| a == "--console") {
        let stop_flag = Arc::new(AtomicBool::new(false));
        println!("Deadbolt blocker-svc running in console mode (Ctrl+C to exit)");
        run_core_loop(stop_flag, false);
        return;
    }

    if let Err(e) = service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
        eprintln!("Failed to start service dispatcher (use --console for interactive mode): {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, TimeZone, Utc};
    use shared::os::DataProtector;
    use std::fs;
    use std::io;

    struct MockProtector;
    impl DataProtector for MockProtector {
        fn protect(&self, plaintext: &[u8]) -> io::Result<Vec<u8>> {
            Ok(plaintext.iter().map(|b| b ^ 0x5A).collect())
        }
        fn unprotect(&self, ciphertext: &[u8]) -> io::Result<Vec<u8>> {
            Ok(ciphertext.iter().map(|b| b ^ 0x5A).collect())
        }
    }

    struct FixedClock(DateTime<Utc>);
    impl ClockSource for FixedClock {
        fn monotonic_ms(&self) -> u64 {
            10_000
        }
        fn wall_utc(&self) -> DateTime<Utc> {
            self.0
        }
        fn query_sntp(&self) -> Option<DateTime<Utc>> {
            None
        }
    }

    #[test]
    fn tamper_on_state_json_fails_closed_into_locked_state() {
        let dir = std::env::temp_dir().join(format!("deadbolt_svc_tamper_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        let key_path = dir.join("state.key.dpapi");

        // Write invalid/tampered state.json without valid HMAC
        fs::write(&state_path, r#"{"version":1,"state":{},"hmac_hex":"deadbeef"}"#).unwrap();
        fs::write(&key_path, vec![1u8; 32]).unwrap();

        let store = StateStore::new(&state_path, &key_path, MockProtector);
        let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 8, 0, 0, 0).unwrap());
        let loaded = load_initial_state(&store, &clock);

        assert!(loaded.fail_closed_tamper);
        let eff = shared::schema::EffectiveRule::compute_union(
            &loaded.blocks,
            clock.wall_utc(),
            loaded.fail_closed_tamper,
        );
        assert!(eff.is_locked());
        assert!(eff.remaining_monotonic_secs > 0);
        assert!(eff.blocked_exes.iter().any(|e| e == "taskmgr.exe"));

        let _ = fs::remove_dir_all(&dir);
    }
}
