# Deadbolt — Standing Engineering Rules & Architecture Invariants

## Project Identity
- **App Name**: Deadbolt — Cold Turkey-grade Windows desktop app blocker and YouTube channel allowlist/blocklist enforcer.
- **Technical Identifiers** (must remain consistent across crates, manifests, and scripts):
  - Services: `BlockerSvc` (`blocker-svc.exe`), `BlockerWatchdog` (`blocker-watchdog.exe`)
  - Named Pipes: `\\.\pipe\BlockerHB` (heartbeat/sync), `\\.\pipe\BlockerAdmin` (CLI/UI admin IPC)
  - State Directory: `C:\ProgramData\Blocker\` (`state.json`, DPAPI-sealed HMAC key)
  - Install Directory: `C:\Program Files\Blocker\`
  - Native Messaging Host: `com.blocker.host` (`blocker-nmh.exe`)
  - Gecko Extension ID: `deadbolt@deadbolt.invalid`

## Standing Engineering Rules
1. **Native Rust Core**: All core services (`blocker-svc`, `blocker-watchdog`), native messaging host (`blocker-nmh`), CLI (`blocker-ctl`), and optional desktop GUI (`blocker-ui`) must be written in stable Rust targeting `x86_64-pc-windows-msvc`. No Electron, WebView, Python runtime, or external database server.
2. **Plain TypeScript Extension**: The browser extension (`extension/src/`) must be written in plain TypeScript compiled into three manifest targets (`chromium-mv3`, `chromium-mv2`, `gecko-mv2`) with zero runtime UI frameworks or external runtime JS dependencies.
3. **No Release Backdoors**: Release builds must contain NO backdoor, unlock command, master password, or debug override flag. The **only** permitted release-build exception is the single-use **Biweekly Bypass Token** defined under Lock Immutability. Any dev-only helper must be gated behind `#[cfg(feature = "dev-bypass")]`, which is disabled by default.
4. **No Automatic Lockdown Execution**: NEVER run `sc.exe sdset`, `icacls` lockdown rules, `bcdedit`, or registry/browser policy lockdowns automatically during coding or tests. All hardening actions belong strictly in `scripts/harden.ps1` gated behind `-ConfirmLockdown`.
5. **Unprivileged Testability**: Abstract all OS primitives (process enumeration, window titles, PE metadata, command-line inspection, monotonic/wall clock, DPAPI sealing, named pipes) behind Rust traits so `cargo test --workspace` runs cleanly without Administrator privileges.

## Architecture Invariants
- **Lock Immutability**: Once a lock is active (`remaining_monotonic_secs > 0`), `blocker-svc` must reject any IPC request to shorten duration, pause, disable, or delete the lock, remove `blocked_exes` / `blocked_window_titles`, add `allowed_browsers`, or add channels in YouTube `allowlist` mode. Only extending duration and strictly stricter additions are allowed.
  - **Exception — Biweekly Bypass Token**: `blocker-svc` grants **1 bypass token every 14 days (1,209,600 s)** tracked exclusively via verified SNTP UTC time and monotonic checkpoints inside HMAC-authenticated `state.json`. Tokens are capped at **1** (no hoarding) and do not mint on offline wall-clock jumps. Spending the token via an explicit IPC command is the sole authorized way to disable or break an active unbreakable lock; consumption must be persisted atomically to `state.json` before releasing the lock.
- **State Tamper Defense**: `state.json` is written atomically and authenticated with HMAC-SHA256 keyed by a secret protected via Windows DPAPI (`CRYPTPROTECT_LOCAL_MACHINE`). Verification failure fails closed.
- **Clock-Tamper Defense**: `blocker-svc` tracks `GetTickCount64()` monotonic uptime alongside periodic SNTP (`time.windows.com` / `pool.ntp.org`) with 30 s checkpoints. Offline forward wall-clock jumps are ignored until SNTP verifies real UTC time.
- **Fail-Closed Heartbeat & Renderer Heuristic**: Allowed browsers must respond to 3 s HMAC `ping` challenges within 2 s via `blocker-nmh` (verified by canonical pipe client path + SHA-256 in release builds + root ancestor PID). Missing heartbeats beyond 12 s (20 s cold-start grace) terminate the entire browser process tree. Unlisted `--type=renderer` / `-contentproc` processes are terminated when a browser/YouTube block is active, except verified system `msedgewebview2.exe` (`Microsoft\EdgeWebView\`) and configured `exempt_renderer_exes`.
