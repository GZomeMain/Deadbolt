use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use shared::scm::{
    clear_dev_clean_stop, is_dev_clean_stop_marked, mark_dev_clean_stop, read_hklm_string,
    sha256_file_hex, ServiceController, ServiceRunState, WinServiceController,
};
use shared::{INTEGRITY_REG_PATH, SVC_NAME, WATCHDOG_SVC_NAME};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
use windows_service::{define_windows_service, service_dispatcher};

const RECOVERY_DELAY_MS: u32 = 1000;

pub trait BinaryIntegrityChecker: Send + Sync {
    fn verify_svc_binary(&self) -> Result<(), String>;
}

pub struct WinSvcIntegrityChecker {
    svc_exe_path: Option<PathBuf>,
    expected_sha256: Option<String>,
}

impl WinSvcIntegrityChecker {
    pub fn from_current_exe() -> Self {
        let svc_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("blocker-svc.exe")));
        let expected_sha = read_hklm_string(INTEGRITY_REG_PATH, "SvcSha256")
            .or_else(|| svc_path.as_deref().and_then(sha256_file_hex));
        Self {
            svc_exe_path: svc_path,
            expected_sha256: expected_sha,
        }
    }
}

impl BinaryIntegrityChecker for WinSvcIntegrityChecker {
    fn verify_svc_binary(&self) -> Result<(), String> {
        let Some(path) = &self.svc_exe_path else {
            return Err("blocker-svc.exe path unavailable".to_string());
        };
        let Some(expected) = &self.expected_sha256 else {
            return Err("expected blocker-svc.exe SHA-256 unavailable".to_string());
        };
        let actual = sha256_file_hex(path)
            .ok_or_else(|| format!("failed to read {}", path.display()))?;
        if actual != *expected {
            return Err(format!(
                "blocker-svc.exe SHA-256 mismatch (expected {expected}, got {actual})"
            ));
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum WatchdogStepOutcome {
    Healthy,
    RestartedService,
    RestoredRecoveryAndHealthy,
    RestoredRecoveryAndRestarted,
    IntegrityTampered(String),
}

pub struct WatchdogEngine<'a> {
    scm: &'a dyn ServiceController,
    integrity: &'a dyn BinaryIntegrityChecker,
}

impl<'a> WatchdogEngine<'a> {
    pub fn new(scm: &'a dyn ServiceController, integrity: &'a dyn BinaryIntegrityChecker) -> Self {
        Self { scm, integrity }
    }

    pub fn step(&self) -> WatchdogStepOutcome {
        if let Err(reason) = self.integrity.verify_svc_binary() {
            return WatchdogStepOutcome::IntegrityTampered(reason);
        }

        let mut restored_recovery = false;
        if let Ok(false) = self.scm.has_restart_failure_actions(SVC_NAME, RECOVERY_DELAY_MS) {
            if self
                .scm
                .set_restart_failure_actions(SVC_NAME, RECOVERY_DELAY_MS)
                .is_ok()
            {
                restored_recovery = true;
            }
        }

        let restarted = match self.scm.query_service_state(SVC_NAME) {
            Ok(ServiceRunState::Running) | Ok(ServiceRunState::StopPending) => false,
            Ok(ServiceRunState::Stopped) if is_dev_clean_stop_marked(SVC_NAME) => false,
            Ok(_) => self.scm.start_service(SVC_NAME).is_ok(),
            Err(_) => false,
        };

        match (restored_recovery, restarted) {
            (false, false) => WatchdogStepOutcome::Healthy,
            (false, true) => WatchdogStepOutcome::RestartedService,
            (true, false) => WatchdogStepOutcome::RestoredRecoveryAndHealthy,
            (true, true) => WatchdogStepOutcome::RestoredRecoveryAndRestarted,
        }
    }
}

define_windows_service!(ffi_watchdog_main, my_watchdog_main);

fn my_watchdog_main(_arguments: Vec<OsString>) {
    if let Err(e) = run_watchdog_service() {
        eprintln!("BlockerWatchdog error: {e}");
    }
}

fn run_watchdog_service() -> windows_service::Result<()> {
    clear_dev_clean_stop(WATCHDOG_SVC_NAME);

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_for_handler = Arc::clone(&stop_flag);
    let handle_slot: Arc<OnceLock<ServiceStatusHandle>> = Arc::new(OnceLock::new());
    let handle_for_cb = Arc::clone(&handle_slot);

    let status_handle =
        service_control_handler::register(WATCHDOG_SVC_NAME, move |event| match event {
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if matches!(event, ServiceControl::Stop) {
                    mark_dev_clean_stop(WATCHDOG_SVC_NAME);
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

    run_watchdog_loop(stop_flag);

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

fn run_watchdog_loop(stop_flag: Arc<AtomicBool>) {
    let scm = WinServiceController;
    let integrity = WinSvcIntegrityChecker::from_current_exe();
    let engine = WatchdogEngine::new(&scm, &integrity);

    while !stop_flag.load(Ordering::SeqCst) {
        let outcome = engine.step();
        if let WatchdogStepOutcome::IntegrityTampered(msg) = outcome {
            eprintln!("CRITICAL: {msg}");
        }
        // Sleep in 100ms increments so ServiceControl::Stop exits promptly
        for _ in 0..20 {
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--console") {
        let stop_flag = Arc::new(AtomicBool::new(false));
        println!("Deadbolt blocker-watchdog running in console mode");
        run_watchdog_loop(stop_flag);
        return;
    }

    if let Err(e) = service_dispatcher::start(WATCHDOG_SVC_NAME, ffi_watchdog_main) {
        eprintln!("Failed to start watchdog service dispatcher (use --console for dev mode): {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::Mutex;

    struct MockScm {
        state: Mutex<ServiceRunState>,
        has_recovery: Mutex<bool>,
        start_calls: Mutex<u32>,
    }

    impl ServiceController for MockScm {
        fn query_service_state(&self, _service_name: &str) -> io::Result<ServiceRunState> {
            Ok(*self.state.lock().unwrap())
        }
        fn start_service(&self, _service_name: &str) -> io::Result<()> {
            *self.start_calls.lock().unwrap() += 1;
            *self.state.lock().unwrap() = ServiceRunState::Running;
            Ok(())
        }
        fn has_restart_failure_actions(&self, _service_name: &str, _delay_ms: u32) -> io::Result<bool> {
            Ok(*self.has_recovery.lock().unwrap())
        }
        fn set_restart_failure_actions(&self, _service_name: &str, _delay_ms: u32) -> io::Result<()> {
            *self.has_recovery.lock().unwrap() = true;
            Ok(())
        }
    }

    struct MockIntegrity(Result<(), String>);
    impl BinaryIntegrityChecker for MockIntegrity {
        fn verify_svc_binary(&self) -> Result<(), String> {
            self.0.clone()
        }
    }

    #[test]
    fn watchdog_restarts_stopped_service_and_restores_recovery() {
        let scm = MockScm {
            state: Mutex::new(ServiceRunState::Stopped),
            has_recovery: Mutex::new(false),
            start_calls: Mutex::new(0),
        };
        let integrity = MockIntegrity(Ok(()));
        let engine = WatchdogEngine::new(&scm, &integrity);

        let out = engine.step();
        assert_eq!(out, WatchdogStepOutcome::RestoredRecoveryAndRestarted);
        assert_eq!(*scm.start_calls.lock().unwrap(), 1);
        assert_eq!(*scm.state.lock().unwrap(), ServiceRunState::Running);
        assert!(*scm.has_recovery.lock().unwrap());

        // Subsequent poll is healthy
        assert_eq!(engine.step(), WatchdogStepOutcome::Healthy);
    }

    #[test]
    fn watchdog_detects_binary_tamper_before_restarting() {
        let scm = MockScm {
            state: Mutex::new(ServiceRunState::Stopped),
            has_recovery: Mutex::new(true),
            start_calls: Mutex::new(0),
        };
        let integrity = MockIntegrity(Err("SHA-256 mismatch".into()));
        let engine = WatchdogEngine::new(&scm, &integrity);

        let out = engine.step();
        assert!(matches!(out, WatchdogStepOutcome::IntegrityTampered(_)));
        assert_eq!(*scm.start_calls.lock().unwrap(), 0);
    }
}
