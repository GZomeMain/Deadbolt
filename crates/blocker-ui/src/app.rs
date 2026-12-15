use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use eframe::egui::{self, Color32, FontFamily, FontId, RichText, Rounding, Stroke, Vec2};
use shared::hmac_auth::{generate_nonce_hex, hash_passcode};
use shared::protocol::{ActivityLogEntry, ServiceStatus, UnlockChallengeInfo};
use shared::schema::{
    format_target_summary, normalize_domain, AllowedBrowser, BlockMode, BlockProfile, BlockRule,
    BrowserEngine, ExemptRenderer, LockType, UnlockMethod, WebsiteRule, YoutubeRule,
};

use crate::activity::{ActivityFilter, DryRunRow};
use crate::diagnostics::{
    collect_system_diagnostics, set_autostart_enabled, SvcHealthState, SystemDiagnostics,
    WinRegistryStore,
};
use crate::guards::RandomTextInputGuard;
use crate::ipc_client::{AdminIpcClient, IpcCommand, IpcEvent};
use crate::prefs::{
    format_zoom_pct, normalize_zoom, step_zoom_down, step_zoom_up, UiPrefs, ZOOM_PRESETS,
};
use crate::shortcuts::{detect_installed_browsers, discover_apps, DiscoveredApp, InstalledBrowser};
use crate::theme::{
    self, ACCENT_CRIMSON, ACCENT_OCHRE, ACCENT_SAGE, ACCENT_VERMILION, BG_CANVAS, BG_PANEL,
    BG_ROW, BG_TOPBAR, BORDER_PANEL, DIVIDER, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::tray::{
    acquire_single_instance, play_alert_chime, SingleInstanceGuard, TrayAction, TrayController,
};
use crate::updater::{
    self, can_install_update, InstallResult, ReleaseInfo, UpdateCheckResult, CURRENT_VERSION,
};
use crate::youtube_resolve::{resolve_youtube_input, ResolvedChannel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavView {
    Home,
    Blocks,
    Activity,
    Browsers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorSubTab {
    Apps,
    Websites,
    YouTube,
    ScheduleAndTimer,
    Unlock,
}

#[derive(Debug, Clone)]
enum UnlockModalState {
    Loading {
        block_name: String,
    },
    RandomText {
        block_id: String,
        block_name: String,
        guard: RandomTextInputGuard,
        error: Option<String>,
        submitting: bool,
    },
    Passcode {
        block_id: String,
        block_name: String,
        input: String,
        error: Option<String>,
        backoff_until: Option<Instant>,
        submitting: bool,
    },
    Cooldown {
        block_id: String,
        block_name: String,
        wait_secs: u64,
        remaining_secs: u64,
        last_poll: Instant,
        error: Option<String>,
        submitting: bool,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct BlockEditorState {
    pub is_new: bool,
    pub profile: BlockProfile,
    pub live_baseline: Option<BlockProfile>,
    pub sub_tab: EditorSubTab,
    pub timer_hours: u64,
    pub timer_mins: u64,
    pub sched_days: u64,
    pub sched_hours: u64,
    pub new_win_days: [bool; 7],
    pub new_win_start: String,
    pub new_win_end: String,
    pub allowance_mins: u64,
    pub routine_work_mins: u64,
    pub routine_break_mins: u64,
    pub routine_cycles: u32,
    pub passcode_new: String,
    pub passcode_confirm: String,
}

impl BlockEditorState {
    pub(crate) fn from_profile(profile: BlockProfile, is_new: bool, now: DateTime<Utc>) -> Self {
        let (timer_hours, timer_mins) = match &profile.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => {
                let total_m = (*remaining_monotonic_secs / 60).max(1);
                (total_m / 60, total_m % 60)
            }
            _ => (1, 0),
        };

        let (sched_days, sched_hours) = match &profile.lock_type {
            LockType::Schedule { lock_end_utc, .. } => {
                let hrs = ((*lock_end_utc - now).num_hours().max(1)) as u64;
                (hrs / 24, hrs % 24)
            }
            _ => (7, 0),
        };

        let allowance_mins = match &profile.lock_type {
            LockType::Allowance {
                daily_budget_secs, ..
            } => (*daily_budget_secs / 60).max(1),
            _ => 30,
        };

        let (routine_work_mins, routine_break_mins, routine_cycles) = match &profile.lock_type {
            LockType::Routine {
                work_secs,
                break_secs,
                remaining_cycles,
                ..
            } => (
                (*work_secs / 60).max(1),
                *break_secs / 60,
                (*remaining_cycles).max(1),
            ),
            _ => (25, 5, 4),
        };

        let live_baseline = (!is_new).then(|| profile.clone());

        Self {
            is_new,
            profile,
            live_baseline,
            sub_tab: EditorSubTab::Apps,
            timer_hours,
            timer_mins,
            sched_days,
            sched_hours,
            new_win_days: [true, true, true, true, true, false, false],
            new_win_start: "09:00".into(),
            new_win_end: "17:00".into(),
            allowance_mins,
            routine_work_mins,
            routine_break_mins,
            routine_cycles,
            passcode_new: String::new(),
            passcode_confirm: String::new(),
        }
    }

    pub(crate) fn has_unsaved_changes(&self) -> bool {
        self.is_new
            || self
                .live_baseline
                .as_ref()
                .map(|b| b != &self.profile)
                .unwrap_or(false)
            || !self.passcode_new.is_empty()
            || !self.passcode_confirm.is_empty()
    }
}

pub struct DeadboltApp {
    pub(crate) ipc: AdminIpcClient,
    pub(crate) active_view: NavView,
    pub(crate) service_status: Option<ServiceStatus>,
    pub(crate) service_error: Option<String>,
    pub(crate) toast: Option<(String, bool)>,

    // UI Preferences (zoom + skipped release version)
    pub(crate) prefs: UiPrefs,

    // Discovery
    pub(crate) discovered_apps: Vec<DiscoveredApp>,
    pub(crate) installed_browsers: Vec<InstalledBrowser>,

    // Master-detail block editor
    pub(crate) selected_block_id: Option<String>,
    pub(crate) editor: Option<BlockEditorState>,
    pub(crate) app_search: String,
    pub(crate) custom_exe_input: String,
    pub(crate) custom_title_input: String,
    pub(crate) custom_exempt_input: String,
    pub(crate) website_input: String,

    // YouTube resolver
    pub(crate) yt_input: String,
    pub(crate) yt_resolving: bool,
    pub(crate) yt_rx: Option<Receiver<Result<ResolvedChannel, String>>>,
    pub(crate) channel_titles: HashMap<String, String>,

    // Quick Lock (inline on Home)
    pub(crate) quick_name: String,
    pub(crate) quick_mins: u64,
    pub(crate) quick_mins_input: String,
    pub(crate) quick_block_shorts: bool,
    pub(crate) quick_block_home: bool,
    pub(crate) quick_block_taskmgr: bool,
    pub(crate) quick_block_pip: bool,
    pub(crate) quick_blocked_sites: String,
    pub(crate) quick_unlock_kind: usize, // 0=RandomText, 1=Cooldown, 2=Unbreakable
    pub(crate) quick_random_chars: usize,
    pub(crate) quick_cooldown_secs: u64,

    // Server-backed unlock modal
    unlock_modal: Option<UnlockModalState>,

    // Tray & Single-instance
    tray: TrayController,
    _single_instance: SingleInstanceGuard,
    allow_exit: bool,
    window_hidden: bool,
    pub(crate) settings_open: bool,

    // Activity Log & Dry-Run Simulator
    pub(crate) activity_log: Vec<ActivityLogEntry>,
    pub(crate) activity_error: Option<String>,
    pub(crate) activity_filter: ActivityFilter,
    pub(crate) activity_search: String,
    pub(crate) activity_last_fetch: Instant,
    pub(crate) dry_run_target_id: String,
    pub(crate) dry_run_profile_name: Option<String>,
    pub(crate) dry_run_scan_meta: Option<(usize, usize)>,
    pub(crate) dry_run_results: Option<Result<Vec<DryRunRow>, String>>,

    // Search & filter UX
    pub(crate) profile_search: String,
    pub(crate) apps_running_only: bool,

    // Inline duration overrides on Home (per block_id)
    pub(crate) profile_start_mins: HashMap<String, String>,
    pub(crate) active_extend_mins: HashMap<String, String>,

    // System / NMH / Service diagnostics
    pub(crate) diagnostics: SystemDiagnostics,

    // In-app GitHub Releases updater
    update_check_rx: Option<Receiver<UpdateCheckResult>>,
    update_check_manual: bool,
    update_checking: bool,
    available_update: Option<ReleaseInfo>,
    update_modal: Option<ReleaseInfo>,
    update_install_rx: Option<Receiver<InstallResult>>,
    update_installing: bool,
    update_install_error: Option<String>,
}

impl DeadboltApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        if crate::tray::signal_if_already_running() {
            std::process::exit(0);
        }
        let tray = TrayController::spawn(cc.egui_ctx.clone());
        let Some(single_instance) = acquire_single_instance(&cc.egui_ctx, tray.action_sender())
        else {
            tray.shutdown();
            std::process::exit(0);
        };

        let prefs = UiPrefs::load();
        theme::apply_precision_theme(&cc.egui_ctx);
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        cc.egui_ctx.set_zoom_factor(prefs.zoom_factor);

        let ipc = AdminIpcClient::spawn(cc.egui_ctx.clone());
        ipc.send(IpcCommand::Refresh);
        ipc.send(IpcCommand::FetchActivityLog(150));

        let update_rx = updater::spawn_update_check(cc.egui_ctx.clone());

        let channel_titles = prefs.channel_titles.clone();
        let ql = prefs.quick_lock.clone();
        let start_minimized = std::env::args().any(|a| a == "--minimized");

        let browser_list: Vec<(String, BrowserEngine)> = all_supported_browsers()
            .into_iter()
            .map(|b| (b.exe, b.engine))
            .collect();
        let browser_refs: Vec<(&str, BrowserEngine)> = browser_list
            .iter()
            .map(|(e, eng)| (e.as_str(), *eng))
            .collect();
        let diagnostics = collect_system_diagnostics(&browser_refs);

        Self {
            ipc,
            active_view: NavView::Home,
            service_status: None,
            service_error: None,
            toast: None,
            prefs,
            discovered_apps: discover_apps(),
            installed_browsers: detect_installed_browsers(),
            selected_block_id: None,
            editor: None,
            app_search: String::new(),
            custom_exe_input: String::new(),
            custom_title_input: String::new(),
            custom_exempt_input: String::new(),
            website_input: String::new(),
            yt_input: String::new(),
            yt_resolving: false,
            yt_rx: None,
            channel_titles,
            quick_name: ql.name,
            quick_mins: ql.mins,
            quick_mins_input: ql.mins.to_string(),
            quick_block_shorts: ql.block_shorts,
            quick_block_home: ql.block_home,
            quick_block_taskmgr: ql.block_taskmgr,
            quick_block_pip: ql.block_pip,
            quick_blocked_sites: ql.blocked_sites_text,
            quick_unlock_kind: ql.unlock_kind,
            quick_random_chars: ql.random_chars,
            quick_cooldown_secs: ql.cooldown_secs,
            unlock_modal: None,
            tray,
            _single_instance: single_instance,
            allow_exit: false,
            window_hidden: start_minimized,
            settings_open: false,
            activity_log: Vec::new(),
            activity_error: None,
            activity_filter: ActivityFilter::All,
            activity_search: String::new(),
            activity_last_fetch: Instant::now(),
            dry_run_target_id: String::new(),
            dry_run_profile_name: None,
            dry_run_scan_meta: None,
            dry_run_results: None,
            profile_search: String::new(),
            apps_running_only: false,
            profile_start_mins: HashMap::new(),
            active_extend_mins: HashMap::new(),
            diagnostics,
            update_check_rx: Some(update_rx),
            update_check_manual: false,
            update_checking: true,
            available_update: None,
            update_modal: None,
            update_install_rx: None,
            update_installing: false,
            update_install_error: None,
        }
    }

    pub(crate) fn refresh_diagnostics(&mut self) {
        let browser_list: Vec<(String, BrowserEngine)> = all_supported_browsers()
            .into_iter()
            .map(|b| (b.exe, b.engine))
            .collect();
        let browser_refs: Vec<(&str, BrowserEngine)> = browser_list
            .iter()
            .map(|(e, eng)| (e.as_str(), *eng))
            .collect();
        self.diagnostics = collect_system_diagnostics(&browser_refs);
    }

    pub(crate) fn has_verified_browser_heartbeat(&self) -> bool {
        self.service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.iter().any(|h| h.verified))
            .unwrap_or(false)
    }

    pub(crate) fn blocks(&self) -> &[BlockProfile] {
        self.service_status
            .as_ref()
            .map(|s| s.blocks.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn find_existing_block(&self, id: &str) -> Option<&BlockProfile> {
        self.blocks().iter().find(|b| b.id == id)
    }

    pub(crate) fn is_any_lock_active(&self) -> bool {
        self.service_status
            .as_ref()
            .map(|s| s.locked || s.fail_closed_tamper)
            .unwrap_or(true)
    }

    fn set_zoom(&mut self, ctx: &egui::Context, next_zoom: f32) {
        let normalized = normalize_zoom(next_zoom);
        if (self.prefs.zoom_factor - normalized).abs() > 0.001 {
            self.prefs.zoom_factor = normalized;
            ctx.set_zoom_factor(normalized);
            self.prefs.save();
        }
    }

    fn handle_zoom_shortcuts(&mut self, ctx: &egui::Context) {
        let (zoom_in, zoom_out, zoom_reset) = ctx.input(|i| {
            let mut zin = false;
            let mut zout = false;
            let mut zreset = false;
            for ev in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    if modifiers.ctrl || modifiers.command {
                        match key {
                            egui::Key::Plus | egui::Key::Equals => zin = true,
                            egui::Key::Minus => zout = true,
                            egui::Key::Num0 => zreset = true,
                            _ => {}
                        }
                    }
                }
            }
            (zin, zout, zreset)
        });

        if zoom_reset {
            self.set_zoom(ctx, 1.0);
        } else if zoom_in {
            let next = step_zoom_up(self.prefs.zoom_factor);
            self.set_zoom(ctx, next);
        } else if zoom_out {
            let next = step_zoom_down(self.prefs.zoom_factor);
            self.set_zoom(ctx, next);
        }
    }

    fn sync_selection_with_blocks(&mut self) {
        let now = Utc::now();
        let blocks = self
            .service_status
            .as_ref()
            .map(|s| s.blocks.as_slice())
            .unwrap_or(&[]);
        sync_editor_selection(
            blocks,
            &mut self.selected_block_id,
            &mut self.editor,
            now,
        );
    }

    fn check_lock_transitions(&mut self, next: &ServiceStatus) {
        let Some(prev) = self.service_status.as_ref() else {
            return;
        };
        let now = Utc::now();
        for next_b in &next.blocks {
            if let Some(prev_b) = prev.blocks.iter().find(|b| b.id == next_b.id) {
                if prev_b.is_locked_at(now) && !next_b.is_locked_at(now) {
                    let msg = format!("'{}' lock finished.", next_b.name);
                    self.toast = Some((msg.clone(), false));
                    if self.prefs.notify_phase_and_expiry {
                        self.tray.show_balloon("Deadbolt Lock Completed", &msg);
                        if self.prefs.sound_alerts {
                            play_alert_chime();
                        }
                    }
                } else if let (
                    LockType::Routine {
                        in_break: was_break,
                        ..
                    },
                    LockType::Routine {
                        in_break: now_break,
                        remaining_cycles,
                        ..
                    },
                ) = (&prev_b.lock_type, &next_b.lock_type)
                {
                    if next_b.is_locked_at(now) && was_break != now_break {
                        let (title, body) = if *now_break {
                            (
                                "Deadbolt — Break Started",
                                format!("'{}' entered break phase ({remaining_cycles} cycles left).", next_b.name),
                            )
                        } else {
                            (
                                "Deadbolt — Work Phase",
                                format!("'{}' resumed focus work ({remaining_cycles} cycles left).", next_b.name),
                            )
                        };
                        self.toast = Some((body.clone(), false));
                        if self.prefs.notify_phase_and_expiry {
                            self.tray.show_balloon(title, &body);
                            if self.prefs.sound_alerts {
                                play_alert_chime();
                            }
                        }
                    }
                }
            }
        }
    }

    fn update_tray_tooltip(&mut self) {
        let tip = if self.service_error.is_some() {
            "Deadbolt — Service Offline".to_string()
        } else if let Some(st) = &self.service_status {
            if st.locked || st.fail_closed_tamper {
                let rem = st.effective_rule.remaining_monotonic_secs;
                if rem > 0 {
                    format!("Deadbolt — LOCKED ({})", format_hms(rem))
                } else {
                    "Deadbolt — LOCKED".to_string()
                }
            } else {
                "Deadbolt — Online (Idle)".to_string()
            }
        } else {
            "Deadbolt — Connecting...".to_string()
        };
        self.tray.update_tooltip(&tip);
    }

    fn handle_tray_and_window(&mut self, ctx: &egui::Context) {
        for action in self.tray.drain_actions() {
            match action {
                TrayAction::ShowWindow => {
                    self.window_hidden = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::QuickLockMins(mins) => {
                    self.quick_mins = mins;
                    self.quick_mins_input = mins.to_string();
                    self.arm_quick_lock();
                    if self.window_hidden {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    }
                }
                TrayAction::QuitApp => {
                    self.allow_exit = true;
                    self.tray.shutdown();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_exit {
            if self.prefs.minimize_to_tray {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.window_hidden = true;
            } else {
                self.tray.shutdown();
            }
        }

        self.update_tray_tooltip();
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        for ev in self.ipc.drain_events() {
            match ev {
                IpcEvent::Status(Ok(st)) => {
                    self.service_error = None;
                    self.check_lock_transitions(&st);
                    self.service_status = Some(st);
                    self.sync_selection_with_blocks();
                }
                IpcEvent::Status(Err(err)) => {
                    self.service_error = Some(err);
                }
                IpcEvent::ActivityLog(Ok(entries)) => {
                    self.activity_error = None;
                    self.activity_log = entries;
                }
                IpcEvent::ActivityLog(Err(err)) => {
                    self.activity_error = Some(err);
                }
                IpcEvent::CommandResult(Ok((msg, st))) => {
                    self.service_error = None;
                    self.toast = Some((msg, false));
                    if let Some(ed) = &mut self.editor {
                        if let Some(updated) = st.blocks.iter().find(|b| b.id == ed.profile.id) {
                            ed.is_new = false;
                            ed.live_baseline = Some(updated.clone());
                        }
                    }
                    self.service_status = Some(st);
                    self.sync_selection_with_blocks();
                }
                IpcEvent::CommandResult(Err(err)) => {
                    self.toast = Some((err, true));
                }
                IpcEvent::UnlockChallenge { block_id, result } => {
                    self.handle_unlock_challenge_event(&block_id, result);
                }
                IpcEvent::UnlockSubmitted { block_id, result } => {
                    self.handle_unlock_submitted_event(&block_id, result);
                }
            }
        }

        if let Some(rx) = &self.yt_rx {
            if let Ok(res) = rx.try_recv() {
                self.yt_resolving = false;
                self.yt_rx = None;
                match res {
                    Ok(resolved) => {
                        self.channel_titles
                            .insert(resolved.channel_id.clone(), resolved.title.clone());
                        self.prefs.channel_titles = self.channel_titles.clone();
                        self.prefs.save();
                        if let Some(ed) = &mut self.editor {
                            let yt = ed.profile.rule.youtube.get_or_insert_with(default_yt_rule);
                            if !yt.channel_ids.contains(&resolved.channel_id) {
                                yt.channel_ids.push(resolved.channel_id.clone());
                            }
                            if let Some(h) = resolved.handle {
                                if !yt.handles.iter().any(|x| x.eq_ignore_ascii_case(&h)) {
                                    yt.handles.push(h);
                                }
                            }
                        }
                        self.yt_input.clear();
                        self.toast = Some((
                            format!("Added {} ({})", resolved.title, resolved.channel_id),
                            false,
                        ));
                    }
                    Err(e) => {
                        self.toast = Some((e, true));
                    }
                }
            }
        }

        if let Some(rx) = &self.update_check_rx {
            if let Ok(res) = rx.try_recv() {
                self.update_check_rx = None;
                self.update_checking = false;
                let manual = self.update_check_manual;
                self.update_check_manual = false;
                match res {
                    UpdateCheckResult::UpdateAvailable(info) => {
                        let skipped = self
                            .prefs
                            .skipped_version
                            .as_deref()
                            .map(|s| s == info.version)
                            .unwrap_or(false);
                        self.available_update = Some(info.clone());
                        if manual || !skipped {
                            self.update_install_error = None;
                            self.update_modal = Some(info);
                        }
                    }
                    UpdateCheckResult::UpToDate { latest } => {
                        self.available_update = None;
                        if manual {
                            self.toast = Some((
                                format!("Deadbolt v{CURRENT_VERSION} is up to date (latest: v{latest})."),
                                false,
                            ));
                        }
                    }
                    UpdateCheckResult::NoReleasesYet => {
                        self.available_update = None;
                        if manual {
                            self.toast = Some((
                                format!(
                                    "Deadbolt v{CURRENT_VERSION} is current (no GitHub releases published yet)."
                                ),
                                false,
                            ));
                        }
                    }
                    UpdateCheckResult::Error(err) => {
                        if manual {
                            self.toast = Some((err, true));
                        }
                    }
                }
            }
        }

        if let Some(rx) = &self.update_install_rx {
            if let Ok(res) = rx.try_recv() {
                self.update_install_rx = None;
                self.update_installing = false;
                match res {
                    InstallResult::LaunchedInstaller => {
                        self.allow_exit = true;
                        self.tray.shutdown();
                        self.update_modal = None;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    InstallResult::Error(err) => {
                        self.update_install_error = Some(err);
                    }
                }
            }
        }
    }

    fn trigger_manual_update_check(&mut self, ctx: &egui::Context) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_check_manual = true;
        self.update_check_rx = Some(updater::spawn_update_check(ctx.clone()));
    }

    fn handle_unlock_challenge_event(
        &mut self,
        block_id: &str,
        result: Result<UnlockChallengeInfo, String>,
    ) {
        let block_name = self
            .find_existing_block(block_id)
            .map(|b| b.name.clone())
            .unwrap_or_else(|| block_id.to_string());

        match result {
            Ok(UnlockChallengeInfo::RandomText { prompt }) => {
                self.unlock_modal = Some(UnlockModalState::RandomText {
                    block_id: block_id.to_string(),
                    block_name,
                    guard: RandomTextInputGuard::new(prompt),
                    error: None,
                    submitting: false,
                });
            }
            Ok(UnlockChallengeInfo::Passcode) => {
                self.unlock_modal = Some(UnlockModalState::Passcode {
                    block_id: block_id.to_string(),
                    block_name,
                    input: String::new(),
                    error: None,
                    backoff_until: None,
                    submitting: false,
                });
            }
            Ok(UnlockChallengeInfo::Cooldown {
                wait_secs,
                remaining_secs,
            }) => {
                self.unlock_modal = Some(UnlockModalState::Cooldown {
                    block_id: block_id.to_string(),
                    block_name,
                    wait_secs,
                    remaining_secs,
                    last_poll: Instant::now(),
                    error: None,
                    submitting: false,
                });
            }
            Err(err) => {
                self.unlock_modal = None;
                self.toast = Some((err, true));
            }
        }
    }

    fn handle_unlock_submitted_event(
        &mut self,
        block_id: &str,
        result: Result<(String, ServiceStatus), String>,
    ) {
        match result {
            Ok((msg, st)) => {
                self.service_error = None;
                self.service_status = Some(st);
                self.unlock_modal = None;
                self.toast = Some((msg, false));
                if let Some(updated) = self.find_existing_block(block_id).cloned() {
                    if self
                        .editor
                        .as_ref()
                        .map(|e| e.profile.id == block_id)
                        .unwrap_or(false)
                    {
                        self.editor =
                            Some(BlockEditorState::from_profile(updated, false, Utc::now()));
                    }
                }
            }
            Err(err) => match &mut self.unlock_modal {
                Some(UnlockModalState::RandomText {
                    error,
                    submitting,
                    guard,
                    ..
                }) => {
                    *submitting = false;
                    *error = Some(err);
                    guard.typed.clear();
                    self.ipc
                        .send(IpcCommand::RequestUnlockChallenge(block_id.to_string()));
                }
                Some(UnlockModalState::Passcode {
                    error,
                    backoff_until,
                    submitting,
                    input,
                    ..
                }) => {
                    *submitting = false;
                    *error = Some(err);
                    *backoff_until = Some(Instant::now() + Duration::from_secs(3));
                    input.clear();
                }
                Some(UnlockModalState::Cooldown {
                    error, submitting, ..
                }) => {
                    *submitting = false;
                    *error = Some(err);
                }
                _ => {
                    self.toast = Some((err, true));
                }
            },
        }
    }

    pub(crate) fn open_unlock_modal(&mut self, block: &BlockProfile) {
        if matches!(block.unlock_method, UnlockMethod::Unbreakable) {
            self.toast = Some((
                "Unbreakable blocks cannot be unlocked early.".to_string(),
                true,
            ));
            return;
        }
        match &block.unlock_method {
            UnlockMethod::Passcode { .. } => {
                self.unlock_modal = Some(UnlockModalState::Passcode {
                    block_id: block.id.clone(),
                    block_name: block.name.clone(),
                    input: String::new(),
                    error: None,
                    backoff_until: None,
                    submitting: false,
                });
            }
            _ => {
                self.unlock_modal = Some(UnlockModalState::Loading {
                    block_name: block.name.clone(),
                });
                self.ipc
                    .send(IpcCommand::RequestUnlockChallenge(block.id.clone()));
            }
        }
    }

    pub(crate) fn start_yt_resolve(&mut self) {
        let input = self.yt_input.trim().to_string();
        if input.is_empty() || self.yt_resolving {
            return;
        }
        self.yt_resolving = true;
        let (tx, rx) = mpsc::channel();
        self.yt_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(resolve_youtube_input(&input));
        });
    }

    pub(crate) fn save_quick_lock_prefs(&mut self) {
        self.prefs.quick_lock.name = self.quick_name.clone();
        self.prefs.quick_lock.mins = self.quick_mins;
        self.prefs.quick_lock.block_shorts = self.quick_block_shorts;
        self.prefs.quick_lock.block_home = self.quick_block_home;
        self.prefs.quick_lock.block_taskmgr = self.quick_block_taskmgr;
        self.prefs.quick_lock.block_pip = self.quick_block_pip;
        self.prefs.quick_lock.blocked_sites_text = self.quick_blocked_sites.clone();
        self.prefs.quick_lock.unlock_kind = self.quick_unlock_kind;
        self.prefs.quick_lock.random_chars = self.quick_random_chars;
        self.prefs.quick_lock.cooldown_secs = self.quick_cooldown_secs;
        self.prefs.save();
    }

    pub(crate) fn build_quick_lock_profile(&mut self) -> BlockProfile {
        if let Ok(parsed) = self.quick_mins_input.trim().parse::<u64>() {
            self.quick_mins = parsed.clamp(1, 1440);
        }
        self.quick_mins_input = self.quick_mins.to_string();
        self.save_quick_lock_prefs();

        let unlock_method = match self.quick_unlock_kind {
            0 => UnlockMethod::RandomText {
                char_count: self.quick_random_chars,
            },
            1 => UnlockMethod::Cooldown {
                wait_secs: self.quick_cooldown_secs,
            },
            _ => UnlockMethod::Unbreakable,
        };
        let mut exes = Vec::new();
        if self.quick_block_taskmgr {
            exes.push("taskmgr.exe".into());
            exes.push("regedit.exe".into());
        }
        let mut quick_domains = Vec::new();
        for token in self
            .quick_blocked_sites
            .split(|c: char| c == ',' || c.is_whitespace())
        {
            if let Some(norm) = normalize_domain(token) {
                if !quick_domains.contains(&norm) {
                    quick_domains.push(norm);
                }
            }
        }
        let websites = (!quick_domains.is_empty()).then(|| WebsiteRule {
            mode: BlockMode::Blocklist,
            domains: quick_domains,
        });
        BlockProfile {
            id: "quick-lock".into(),
            name: if self.quick_name.trim().is_empty() {
                "Quick Lock".into()
            } else {
                self.quick_name.trim().to_string()
            },
            enabled: true,
            rule: BlockRule {
                mode: BlockMode::Blocklist,
                blocked_exes: exes,
                blocked_window_titles: vec![],
                allowed_browsers: vec![],
                exempt_renderer_exes: vec![],
                youtube: (self.quick_block_shorts || self.quick_block_home).then(|| YoutubeRule {
                    mode: BlockMode::Blocklist,
                    channel_ids: vec![],
                    handles: vec![],
                    block_home_feed: self.quick_block_home,
                    block_shorts: self.quick_block_shorts,
                    block_search: false,
                    block_embeds: false,
                    block_live: false,
                }),
                websites,
                block_pip: self.quick_block_pip,
            },
            lock_type: LockType::Timer {
                remaining_monotonic_secs: self.quick_mins.max(1) * 60,
            },
            unlock_method,
        }
    }

    pub(crate) fn arm_quick_lock(&mut self) {
        let block = self.build_quick_lock_profile();
        let domains = block
            .rule
            .websites
            .as_ref()
            .map(|w| w.domains.clone())
            .unwrap_or_default();
        self.selected_block_id = Some(block.id.clone());
        self.ipc.send(IpcCommand::StartQuickLock {
            duration_secs: self.quick_mins.max(1) * 60,
            name: Some(block.name),
            domains,
            block_shorts: Some(self.quick_block_shorts),
            block_home_feed: Some(self.quick_block_home),
            block_pip: self.quick_block_pip,
            unlock_method: Some(block.unlock_method),
            block_taskmgr: Some(self.quick_block_taskmgr),
        });
        self.active_view = NavView::Home;
    }

    pub(crate) fn save_quick_lock_as_profile(&mut self) {
        let mut draft = self.build_quick_lock_profile();
        let existing_ids: Vec<String> = self.blocks().iter().map(|b| b.id.clone()).collect();
        draft.id = crate::blocks::slugify_block_id(&draft.name, &existing_ids);
        draft.enabled = false;
        self.selected_block_id = Some(draft.id.clone());
        self.editor = Some(BlockEditorState::from_profile(draft, true, Utc::now()));
        self.active_view = NavView::Blocks;
    }

    pub(crate) fn save_editor(&mut self, arm_lock: bool) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };

        let id = ed.profile.id.trim().to_string();
        if id.is_empty() {
            self.toast = Some(("Profile name cannot be empty.".into(), true));
            return;
        }
        ed.profile.id = id.clone();
        if ed.profile.name.trim().is_empty() {
            ed.profile.name = id.clone();
        }
        ed.profile.enabled = arm_lock;

        if arm_lock {
            let now = Utc::now();
            match &mut ed.profile.lock_type {
                LockType::Timer {
                    remaining_monotonic_secs,
                } => {
                    if *remaining_monotonic_secs == 0 {
                        *remaining_monotonic_secs =
                            (ed.timer_hours * 3600 + ed.timer_mins * 60).max(60);
                    }
                }
                LockType::Schedule { lock_end_utc, .. } => {
                    if *lock_end_utc <= now {
                        let d = ed.sched_days as i64;
                        let h = ed.sched_hours as i64;
                        *lock_end_utc =
                            now + chrono::Duration::days(d) + chrono::Duration::hours(h.max(1));
                    }
                }
                LockType::Routine {
                    work_secs,
                    break_secs,
                    remaining_cycles,
                    phase_remaining_secs,
                    in_break,
                } => {
                    if *remaining_cycles == 0 {
                        *work_secs = ed.routine_work_mins.max(1) * 60;
                        *break_secs = ed.routine_break_mins * 60;
                        *remaining_cycles = ed.routine_cycles.max(1);
                        *in_break = false;
                        *phase_remaining_secs = *work_secs;
                    }
                }
                LockType::Allowance { .. } => {}
            }
        }

        if let LockType::Schedule { windows, .. } = &ed.profile.lock_type {
            for w in windows {
                if !crate::guards::validate_hhmm(&w.start_hhmm)
                    || !crate::guards::validate_hhmm(&w.end_hhmm)
                {
                    self.toast = Some((
                        format!(
                            "Invalid schedule window '{}-{}'; expected 24h HH:MM.",
                            w.start_hhmm, w.end_hhmm
                        ),
                        true,
                    ));
                    return;
                }
            }
        }

        if matches!(ed.profile.unlock_method, UnlockMethod::Passcode { .. }) {
            let need_hash = !ed.passcode_new.is_empty() || !ed.passcode_confirm.is_empty();
            let existing_empty = matches!(
                &ed.profile.unlock_method,
                UnlockMethod::Passcode { hash_hex, .. } if hash_hex.is_empty()
            );
            if need_hash || existing_empty {
                if ed.passcode_new.len() < 4 {
                    self.toast = Some(("Passcode must be at least 4 characters.".into(), true));
                    return;
                }
                if ed.passcode_new != ed.passcode_confirm {
                    self.toast = Some(("Passcode and confirmation do not match.".into(), true));
                    return;
                }
                let salt_hex = generate_nonce_hex();
                let Some(hash_hex) = hash_passcode(&salt_hex, &ed.passcode_new) else {
                    self.toast = Some(("Failed to hash passcode.".into(), true));
                    return;
                };
                ed.profile.unlock_method = UnlockMethod::Passcode { salt_hex, hash_hex };
            }
        }

        let profile = ed.profile.clone();
        self.selected_block_id = Some(id);
        self.ipc.send(IpcCommand::UpsertBlock(profile));
    }
}

pub(crate) fn sync_editor_selection(
    blocks: &[BlockProfile],
    selected_block_id: &mut Option<String>,
    editor: &mut Option<BlockEditorState>,
    now: DateTime<Utc>,
) {
    if let Some(ed) = editor.as_mut() {
        if ed.is_new {
            // Preserve unsaved new block / template drafts across background status polls.
            return;
        }
        if let Some(live) = blocks.iter().find(|b| b.id == ed.profile.id) {
            let prev_baseline = ed.live_baseline.replace(live.clone());
            ed.profile.enabled = live.enabled;

            // Keep live runtime counters in sync without clobbering user edits.
            if live.is_locked_at(now) {
                match (&mut ed.profile.lock_type, &live.lock_type) {
                    (
                        LockType::Timer {
                            remaining_monotonic_secs: ed_rem,
                        },
                        LockType::Timer {
                            remaining_monotonic_secs: live_rem,
                        },
                    ) => {
                        let base_rem = prev_baseline
                            .as_ref()
                            .and_then(|p| match p.lock_type {
                                LockType::Timer {
                                    remaining_monotonic_secs,
                                } => Some(remaining_monotonic_secs),
                                _ => None,
                            })
                            .unwrap_or(*ed_rem);
                        if *ed_rem == base_rem {
                            *ed_rem = *live_rem;
                            let total_m = (*live_rem / 60).max(1);
                            ed.timer_hours = total_m / 60;
                            ed.timer_mins = total_m % 60;
                        }
                    }
                    (
                        LockType::Allowance {
                            used_today_secs: ed_used,
                            last_reset_day: ed_day,
                            ..
                        },
                        LockType::Allowance {
                            used_today_secs: live_used,
                            last_reset_day: live_day,
                            ..
                        },
                    ) => {
                        *ed_used = *live_used;
                        *ed_day = live_day.clone();
                    }
                    (
                        LockType::Routine {
                            remaining_cycles: ed_cycles,
                            in_break: ed_brk,
                            phase_remaining_secs: ed_rem,
                            ..
                        },
                        LockType::Routine {
                            remaining_cycles: live_cycles,
                            in_break: live_brk,
                            phase_remaining_secs: live_rem,
                            ..
                        },
                    ) => {
                        *ed_cycles = *live_cycles;
                        *ed_brk = *live_brk;
                        *ed_rem = *live_rem;
                    }
                    _ => {}
                }
            }
            return;
        }
        // Selected existing block was removed from service state; clear stale editor.
        *editor = None;
    }

    if let Some(sel_id) = selected_block_id.as_deref() {
        if let Some(b) = blocks.iter().find(|b| b.id == sel_id).cloned() {
            *editor = Some(BlockEditorState::from_profile(b, false, now));
            return;
        }
    }

    if let Some(first) = blocks.first().cloned() {
        *selected_block_id = Some(first.id.clone());
        *editor = Some(BlockEditorState::from_profile(first, false, now));
    } else {
        *selected_block_id = None;
    }
}

pub(crate) fn default_yt_rule() -> YoutubeRule {
    YoutubeRule {
        mode: BlockMode::Allowlist,
        channel_ids: vec![],
        handles: vec![],
        block_home_feed: true,
        block_shorts: true,
        block_search: true,
        block_embeds: true,
        block_live: false,
    }
}

pub(crate) fn format_hms(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub(crate) fn lock_accent_color(block: &BlockProfile, now: DateTime<Utc>) -> Color32 {
    if !block.enabled || !block.is_locked_at(now) {
        return TEXT_MUTED;
    }
    if matches!(block.unlock_method, UnlockMethod::Unbreakable) {
        return ACCENT_CRIMSON;
    }
    match &block.lock_type {
        LockType::Routine { in_break: true, .. } => ACCENT_SAGE,
        LockType::Allowance { .. } | LockType::Schedule { .. } => ACCENT_OCHRE,
        _ => ACCENT_VERMILION,
    }
}

pub(crate) fn lock_type_badge(lt: &LockType, now: DateTime<Utc>) -> (String, Color32) {
    match lt {
        LockType::Timer {
            remaining_monotonic_secs,
        } => (
            format!("TIMER {}", format_hms(*remaining_monotonic_secs)),
            ACCENT_VERMILION,
        ),
        LockType::Schedule {
            windows,
            lock_end_utc,
        } => {
            let rem = (*lock_end_utc - now).num_seconds().max(0) as u64;
            (
                format!("SCHEDULE ({}w) · {}", windows.len(), format_hms(rem)),
                ACCENT_OCHRE,
            )
        }
        LockType::Allowance {
            daily_budget_secs,
            used_today_secs,
            ..
        } => (
            format!(
                "DAILY CAP {}m/{}m",
                used_today_secs / 60,
                (daily_budget_secs / 60).max(1)
            ),
            ACCENT_OCHRE,
        ),
        LockType::Routine {
            remaining_cycles,
            in_break,
            phase_remaining_secs,
            ..
        } => {
            let phase = if *in_break { "BREAK" } else { "WORK" };
            let col = if *in_break {
                ACCENT_SAGE
            } else {
                ACCENT_VERMILION
            };
            (
                format!(
                    "ROUTINE {phase} {} ({remaining_cycles}c)",
                    format_hms(*phase_remaining_secs)
                ),
                col,
            )
        }
    }
}

pub(crate) fn unlock_method_badge(um: &UnlockMethod) -> (String, Color32) {
    match um {
        UnlockMethod::Unbreakable => ("UNBREAKABLE".into(), ACCENT_CRIMSON),
        UnlockMethod::RandomText { char_count } => (format!("RANDOM {char_count}CH"), TEXT_SECONDARY),
        UnlockMethod::Passcode { .. } => ("PASSCODE".into(), ACCENT_OCHRE),
        UnlockMethod::Cooldown { wait_secs } => (format!("COOLDOWN {wait_secs}S"), ACCENT_OCHRE),
    }
}

pub(crate) fn target_summary(rule: &BlockRule) -> String {
    format_target_summary(rule)
}

pub(crate) fn starter_template_no_shorts() -> BlockProfile {
    BlockProfile {
        id: "hard-no-shorts".into(),
        name: "Hard No-Shorts".into(),
        enabled: false,
        rule: BlockRule {
            mode: BlockMode::Blocklist,
            blocked_exes: vec![],
            blocked_window_titles: vec![],
            allowed_browsers: vec![],
            exempt_renderer_exes: vec![],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Blocklist,
                channel_ids: vec![],
                handles: vec![],
                block_home_feed: false,
                block_shorts: true,
                block_search: false,
                block_embeds: false,
                block_live: true,
            }),
            websites: None,
            block_pip: false,
        },
        lock_type: LockType::Timer {
            remaining_monotonic_secs: 4 * 3600,
        },
        unlock_method: UnlockMethod::Unbreakable,
    }
}

pub(crate) fn starter_template_study(browsers: &[InstalledBrowser]) -> BlockProfile {
    let allowed: Vec<AllowedBrowser> = browsers
        .iter()
        .take(1)
        .map(|b| AllowedBrowser {
            exe: b.exe.clone(),
            engine: b.engine,
            allowed_user_data_dirs: vec![],
        })
        .collect();
    BlockProfile {
        id: "deep-study-allowlist".into(),
        name: "Deep Study Allowlist".into(),
        enabled: false,
        rule: BlockRule {
            mode: BlockMode::Allowlist,
            blocked_exes: vec!["taskmgr.exe".into(), "regedit.exe".into()],
            blocked_window_titles: vec![
                "Registry Editor".into(),
                "Date & time".into(),
                "Installed apps".into(),
            ],
            allowed_browsers: allowed,
            exempt_renderer_exes: vec![
                ExemptRenderer {
                    exe: "Obsidian.exe".into(),
                    original_filename: None,
                    path_contains: None,
                },
                ExemptRenderer {
                    exe: "Code.exe".into(),
                    original_filename: None,
                    path_contains: None,
                },
            ],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Allowlist,
                channel_ids: vec![],
                handles: vec![],
                block_home_feed: true,
                block_shorts: true,
                block_search: true,
                block_embeds: true,
                block_live: true,
            }),
            websites: None,
            block_pip: false,
        },
        lock_type: LockType::Timer {
            remaining_monotonic_secs: 3600,
        },
        unlock_method: UnlockMethod::RandomText { char_count: 40 },
    }
}

pub(crate) fn starter_template_allowance() -> BlockProfile {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    BlockProfile {
        id: "daily-youtube-cap".into(),
        name: "Daily YouTube Cap".into(),
        enabled: false,
        rule: BlockRule {
            mode: BlockMode::Blocklist,
            blocked_exes: vec![],
            blocked_window_titles: vec![],
            allowed_browsers: vec![],
            exempt_renderer_exes: vec![],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Allowlist,
                channel_ids: vec![],
                handles: vec![],
                block_home_feed: true,
                block_shorts: true,
                block_search: true,
                block_embeds: true,
                block_live: true,
            }),
            websites: None,
            block_pip: false,
        },
        lock_type: LockType::Allowance {
            daily_budget_secs: 30 * 60,
            used_today_secs: 0,
            last_reset_day: today,
        },
        unlock_method: UnlockMethod::Cooldown { wait_secs: 300 },
    }
}

pub(crate) fn all_supported_browsers() -> Vec<InstalledBrowser> {
    vec![
        InstalledBrowser {
            display_name: "Zen Browser".into(),
            exe: "zen.exe".into(),
            engine: BrowserEngine::Gecko,
        },
        InstalledBrowser {
            display_name: "Chrome".into(),
            exe: "chrome.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Edge".into(),
            exe: "msedge.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Brave".into(),
            exe: "brave.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Vivaldi".into(),
            exe: "vivaldi.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Opera".into(),
            exe: "opera.exe".into(),
            engine: BrowserEngine::Chromium,
        },
        InstalledBrowser {
            display_name: "Firefox".into(),
            exe: "firefox.exe".into(),
            engine: BrowserEngine::Gecko,
        },
        InstalledBrowser {
            display_name: "LibreWolf".into(),
            exe: "librewolf.exe".into(),
            engine: BrowserEngine::Gecko,
        },
        InstalledBrowser {
            display_name: "Floorp".into(),
            exe: "floorp.exe".into(),
            engine: BrowserEngine::Gecko,
        },
    ]
}

impl eframe::App for DeadboltApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_zoom_shortcuts(ctx);
        self.poll_events(ctx);
        self.handle_tray_and_window(ctx);

        if self.unlock_modal.is_some()
            || self.update_installing
            || self.is_any_lock_active()
        {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        // Top bar (#141412 + 1px #2E2E2A bottom hairline)
        egui::TopBottomPanel::top("deadbolt_topbar")
            .exact_height(48.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_TOPBAR)
                    .stroke(Stroke::NONE)
                    .inner_margin(egui::Margin::symmetric(18.0, 0.0)),
            )
            .show(ctx, |ui| {
                let top_rect = ui.max_rect();
                ui.painter().line_segment(
                    [
                        egui::pos2(top_rect.left(), top_rect.bottom()),
                        egui::pos2(top_rect.right(), top_rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, DIVIDER),
                );

                ui.horizontal_centered(|ui| {
                    theme::paint_deadbolt_mark(ui, 20.0);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("DEADBOLT")
                            .font(FontId::new(15.0, FontFamily::Name("display".into())))
                            .strong()
                            .color(TEXT_PRIMARY),
                    );

                    ui.add_space(22.0);

                    // 4 clear tabs: Home, Blocks, Activity, Browsers
                    for (view, label) in [
                        (NavView::Home, "Home"),
                        (NavView::Blocks, "Blocks"),
                        (NavView::Activity, "Activity"),
                        (NavView::Browsers, "Browsers"),
                    ] {
                        let active = self.active_view == view;
                        let text_col = if active { TEXT_PRIMARY } else { TEXT_SECONDARY };
                        let resp = ui.add(
                            egui::Button::new(
                                RichText::new(label).size(13.5).strong().color(text_col),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .min_size(Vec2::new(0.0, 44.0)),
                        );
                        if resp.hovered() && !active {
                            ui.painter().line_segment(
                                [
                                    egui::pos2(resp.rect.left() + 6.0, top_rect.bottom() - 1.0),
                                    egui::pos2(resp.rect.right() - 6.0, top_rect.bottom() - 1.0),
                                ],
                                Stroke::new(2.0_f32, DIVIDER),
                            );
                        }
                        if active {
                            ui.painter().line_segment(
                                [
                                    egui::pos2(resp.rect.left() + 4.0, top_rect.bottom() - 1.0),
                                    egui::pos2(resp.rect.right() - 4.0, top_rect.bottom() - 1.0),
                                ],
                                Stroke::new(2.0_f32, ACCENT_VERMILION),
                            );
                        }
                        if resp.clicked() {
                            self.active_view = view;
                            if view == NavView::Activity {
                                self.ipc.send(IpcCommand::FetchActivityLog(150));
                                self.refresh_diagnostics();
                            } else if view == NavView::Browsers {
                                self.refresh_diagnostics();
                            }
                        }
                        ui.add_space(4.0);
                    }

                    // Right side: status indicator, settings popover button, and update badge
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let settings_label = if self.settings_open {
                            "Settings *"
                        } else {
                            "Settings"
                        };
                        if theme::secondary_small_button(ui, settings_label, true)
                            .on_hover_text("App zoom, tray behavior, autostart, notifications, and updates")
                            .clicked()
                        {
                            self.settings_open = !self.settings_open;
                            if self.settings_open {
                                self.refresh_diagnostics();
                            }
                        }

                        ui.add_space(6.0);

                        if let Some(rel) = self.available_update.clone() {
                            if theme::vermilion_button(ui, &format!("Update v{}", rel.version))
                                .on_hover_text("Click to review and install the new release")
                                .clicked()
                            {
                                self.update_install_error = None;
                                self.update_modal = Some(rel);
                            }
                            ui.add_space(6.0);
                        }

                        let ver = self
                            .service_status
                            .as_ref()
                            .map(|s| s.rules_version)
                            .unwrap_or(0);
                        ui.label(
                            RichText::new(format!("v{ver}"))
                                .monospace()
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(6.0);

                        let (dot_col, status_txt) = if self.service_error.is_some() {
                            (ACCENT_CRIMSON, "OFFLINE")
                        } else if self
                            .service_status
                            .as_ref()
                            .map(|s| s.locked)
                            .unwrap_or(false)
                        {
                            (ACCENT_VERMILION, "LOCKED")
                        } else if self.service_status.is_some() {
                            (ACCENT_SAGE, "ONLINE")
                        } else {
                            (ACCENT_OCHRE, "CONNECTING")
                        };

                        ui.label(
                            RichText::new(status_txt)
                                .size(11.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 4.0, dot_col);
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(egui::Margin::same(20.0)),
            )
            .show(ctx, |ui| {
                if let Some(err) = self.service_error.clone() {
                    egui::Frame::none()
                        .fill(ACCENT_CRIMSON.gamma_multiply(0.16))
                        .stroke(Stroke::new(1.0_f32, ACCENT_CRIMSON.gamma_multiply(0.5)))
                        .rounding(theme::CONTROL_ROUNDING)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!("BlockerSvc offline — {err}"))
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                if theme::secondary_button(ui, "Retry").clicked() {
                                    self.ipc.send(IpcCommand::Refresh);
                                }
                            });
                        });
                    ui.add_space(10.0);
                }

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_view {
                        NavView::Home => self.render_home(ui),
                        NavView::Blocks => self.render_blocks_view(ui),
                        NavView::Activity => self.render_activity_view(ui),
                        NavView::Browsers => self.render_browsers_view(ui),
                    });
            });

        self.render_settings_window(ctx);
        self.render_unlock_modal(ctx);
        self.render_update_modal(ctx);
        self.render_toast_notification(ctx);
    }
}

impl DeadboltApp {
    fn render_toast_notification(&mut self, ctx: &egui::Context) {
        let Some((msg, is_err)) = self.toast.clone() else {
            return;
        };
        let accent = if is_err { ACCENT_CRIMSON } else { ACCENT_SAGE };
        let title = if is_err { "Action Blocked" } else { "Deadbolt" };

        egui::Area::new(egui::Id::new("deadbolt_toast_notification"))
            .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-18.0, -18.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, accent.gamma_multiply(0.7)))
                    .rounding(theme::PANEL_ROUNDING)
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 6.0),
                        blur: 18.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(140),
                    })
                    .inner_margin(egui::Margin::symmetric(14.0, 12.0))
                    .show(ui, |ui| {
                        ui.set_max_width(360.0);
                        ui.set_min_width(240.0);
                        ui.horizontal(|ui| {
                            let (dot_r, _) =
                                ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 4.0, accent);
                            ui.label(
                                RichText::new(title)
                                    .size(11.5)
                                    .strong()
                                    .color(accent),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("×")
                                                    .size(14.0)
                                                    .color(TEXT_MUTED),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                        )
                                        .on_hover_text("Dismiss")
                                        .clicked()
                                    {
                                        self.toast = None;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        ui.label(RichText::new(msg).size(12.5).color(TEXT_PRIMARY));
                    });
            });
    }

    fn render_settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = self.settings_open;
        egui::Window::new("Deadbolt Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-18.0, 56.0))
            .fixed_size(Vec2::new(340.0, 0.0))
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                    .rounding(theme::PANEL_ROUNDING)
                    .inner_margin(16.0),
            )
            .show(ctx, |ui| {
                theme::section_label(ui, "INTERFACE");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("UI Zoom:").size(13.0).color(TEXT_SECONDARY));
                    let current_zoom_label = format_zoom_pct(self.prefs.zoom_factor);
                    egui::ComboBox::from_id_salt("settings_zoom_combo")
                        .width(80.0)
                        .selected_text(current_zoom_label)
                        .show_ui(ui, |ui| {
                            for &preset in &ZOOM_PRESETS {
                                let selected = (self.prefs.zoom_factor - preset).abs() < 0.01;
                                if ui
                                    .selectable_label(selected, format_zoom_pct(preset))
                                    .clicked()
                                {
                                    self.set_zoom(ctx, preset);
                                }
                            }
                        });
                });

                ui.add_space(8.0);
                theme::hairline_divider(ui);
                ui.add_space(8.0);
                theme::section_label(ui, "TRAY & NOTIFICATIONS");
                ui.add_space(4.0);
                if ui
                    .checkbox(
                        &mut self.prefs.minimize_to_tray,
                        "Minimize to system tray when closing window",
                    )
                    .changed()
                {
                    self.prefs.save();
                }
                if ui
                    .checkbox(
                        &mut self.prefs.notify_phase_and_expiry,
                        "Show tray notifications on lock expiry & Routine phase shifts",
                    )
                    .changed()
                {
                    self.prefs.save();
                }
                if ui
                    .checkbox(
                        &mut self.prefs.sound_alerts,
                        "Play chime on Routine Work/Break & expiry alerts",
                    )
                    .changed()
                {
                    self.prefs.save();
                }

                let mut autostart = self.diagnostics.autostart_enabled;
                if ui
                    .checkbox(&mut autostart, "Launch Deadbolt minimized at Windows login")
                    .changed()
                {
                    if let Ok(exe) = std::env::current_exe() {
                        match set_autostart_enabled(&WinRegistryStore, autostart, &exe) {
                            Ok(()) => {
                                self.diagnostics.autostart_enabled = autostart;
                                self.toast = Some((
                                    if autostart {
                                        "Enabled Deadbolt launch at Windows login.".into()
                                    } else {
                                        "Disabled Deadbolt launch at Windows login.".into()
                                    },
                                    false,
                                ));
                            }
                            Err(e) => {
                                self.toast = Some((format!("Autostart update failed: {e}"), true));
                            }
                        }
                    }
                }

                ui.add_space(8.0);
                theme::hairline_divider(ui);
                ui.add_space(8.0);
                theme::section_label(ui, "SERVICES & UPDATES");
                ui.add_space(4.0);
                let svc_txt = match self.diagnostics.svc_state {
                    SvcHealthState::Running => "Running",
                    SvcHealthState::Stopped => "Stopped",
                    SvcHealthState::StopPending => "Stopping",
                    SvcHealthState::NotInstalledOrDenied => "Not installed / dev mode",
                };
                let wd_txt = match self.diagnostics.watchdog_state {
                    SvcHealthState::Running => "Running",
                    SvcHealthState::Stopped => "Stopped",
                    SvcHealthState::StopPending => "Stopping",
                    SvcHealthState::NotInstalledOrDenied => "Not installed / dev mode",
                };
                ui.label(
                    RichText::new(format!("BlockerSvc: {svc_txt}  ·  Watchdog: {wd_txt}"))
                        .size(12.0)
                        .color(TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let lbl = if self.update_checking {
                        "Checking..."
                    } else {
                        "Check for Updates"
                    };
                    if ui
                        .add_enabled(!self.update_checking, egui::Button::new(lbl))
                        .clicked()
                    {
                        self.trigger_manual_update_check(ctx);
                    }
                    ui.label(
                        RichText::new(format!("v{CURRENT_VERSION}"))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
            });
        self.settings_open = open;
    }

    fn render_update_modal(&mut self, ctx: &egui::Context) {
        let Some(release) = self.update_modal.clone() else {
            return;
        };

        let screen_rect = ctx.screen_rect();
        let layer_id = egui::LayerId::new(egui::Order::Middle, egui::Id::new("update_backdrop"));
        ctx.layer_painter(layer_id)
            .rect_filled(screen_rect, Rounding::ZERO, Color32::from_black_alpha(166));

        let locked = self.is_any_lock_active();
        let mut close_modal = false;

        egui::Window::new("Deadbolt Update")
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                    .rounding(theme::PANEL_ROUNDING)
                    .inner_margin(20.0),
            )
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(500.0, 0.0))
            .show(ctx, |ui| {
                theme::section_label(ui, "UPDATE AVAILABLE");
                ui.add_space(4.0);
                ui.label(
                    RichText::new(&release.title)
                        .size(17.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "Installed: v{CURRENT_VERSION}   ->   Latest: v{}",
                        release.version
                    ))
                    .monospace()
                    .size(12.0)
                    .color(TEXT_SECONDARY),
                );
                ui.add_space(10.0);

                if locked {
                    egui::Frame::none()
                        .fill(ACCENT_OCHRE.gamma_multiply(0.14))
                        .stroke(Stroke::new(1.0_f32, ACCENT_OCHRE.gamma_multiply(0.6)))
                        .rounding(theme::CONTROL_ROUNDING)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                RichText::new(
                                    "An active lock is running — your lock state and end time will be saved before updating and resumed automatically.",
                                )
                                .strong()
                                .color(ACCENT_OCHRE),
                            );
                        });
                    ui.add_space(10.0);
                }

                egui::Frame::none()
                    .fill(BG_ROW)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER_ROW))
                    .rounding(theme::CONTROL_ROUNDING)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("update_notes_scroll")
                            .max_height(180.0)
                            .show(ui, |ui| {
                                let notes = if release.notes.is_empty() {
                                    "No release notes provided."
                                } else {
                                    release.notes.as_str()
                                };
                                ui.label(RichText::new(notes).size(12.5).color(TEXT_SECONDARY));
                            });
                    });

                if release.installer_asset.is_none() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "This release does not include a Deadbolt-Setup-*.exe installer asset.",
                        )
                        .size(12.0)
                        .color(ACCENT_OCHRE),
                    );
                }

                if let Some(err) = &self.update_install_error {
                    ui.add_space(8.0);
                    ui.label(RichText::new(err).size(12.5).color(ACCENT_CRIMSON));
                }

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::secondary_button(ui, "Skip this version").clicked() {
                        self.prefs.skipped_version = Some(release.version.clone());
                        self.prefs.save();
                        self.available_update = None;
                        close_modal = true;
                    }
                    if theme::secondary_button(ui, "Later").clicked() {
                        close_modal = true;
                    }
                    if !release.html_url.is_empty()
                        && theme::secondary_button(ui, "View on GitHub").clicked()
                    {
                        if let Err(e) = updater::shell_open_target(&release.html_url, "open") {
                            self.update_install_error = Some(e);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_install = can_install_update(locked)
                            && !self.update_installing
                            && release.installer_asset.is_some();
                        let btn_text = if self.update_installing {
                            "Downloading..."
                        } else {
                            "Download & Install"
                        };
                        if ui
                            .add_enabled(
                                can_install,
                                egui::Button::new(
                                    RichText::new(btn_text).strong().color(Color32::WHITE),
                                )
                                .fill(ACCENT_VERMILION)
                                .rounding(theme::CONTROL_ROUNDING),
                            )
                            .clicked()
                        {
                            self.update_installing = true;
                            self.update_install_error = None;
                            self.update_install_rx = Some(updater::spawn_download_and_install(
                                release.clone(),
                                locked,
                                ctx.clone(),
                            ));
                        }
                    });
                });
            });

        if close_modal {
            self.update_modal = None;
        }
    }

    fn render_unlock_modal(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.unlock_modal.take() else {
            return;
        };

        let screen_rect = ctx.screen_rect();
        let layer_id = egui::LayerId::new(egui::Order::Middle, egui::Id::new("unlock_backdrop"));
        ctx.layer_painter(layer_id)
            .rect_filled(screen_rect, Rounding::ZERO, Color32::from_black_alpha(166));

        let mut keep_open = true;
        let events = ctx.input(|i| i.events.clone());

        egui::Window::new("Unlock Block")
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                    .rounding(theme::PANEL_ROUNDING)
                    .inner_margin(20.0),
            )
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(500.0, 0.0))
            .show(ctx, |ui| match &mut modal {
                UnlockModalState::Loading { block_name } => {
                    theme::section_label(ui, "UNLOCK CHALLENGE");
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("Requesting challenge for {block_name}..."))
                            .strong(),
                    );
                    ui.spinner();
                    if theme::secondary_button(ui, "Cancel").clicked() {
                        keep_open = false;
                    }
                }
                UnlockModalState::RandomText {
                    block_id,
                    block_name,
                    guard,
                    error,
                    submitting,
                } => {
                    theme::section_label(ui, "RANDOM TEXT UNLOCK");
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Type exact string to unlock '{block_name}'"))
                            .size(15.5)
                            .strong(),
                    );
                    ui.label(
                        RichText::new("Paste is strictly disabled. Characters must match exactly.")
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(10.0);

                    theme::row_frame().show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("random_text_challenge_scroll")
                            .max_height(130.0)
                            .show(ui, |ui| {
                                let mut job = egui::text::LayoutJob::default();
                                job.wrap.max_width = ui.available_width();
                                let typed_chars: Vec<char> = guard.typed.chars().collect();
                                for (idx, exp_ch) in guard.expected.chars().enumerate() {
                                    let color = match typed_chars.get(idx) {
                                        Some(&t) if t == exp_ch => ACCENT_SAGE,
                                        Some(_) => ACCENT_CRIMSON,
                                        None => TEXT_PRIMARY,
                                    };
                                    job.append(
                                        &exp_ch.to_string(),
                                        0.0,
                                        egui::TextFormat {
                                            font_id: FontId::monospace(15.5),
                                            color,
                                            ..Default::default()
                                        },
                                    );
                                }
                                ui.add(egui::Label::new(job).selectable(false));
                            });
                    });

                    ui.add_space(6.0);
                    let typed_cnt = guard.typed.chars().count();
                    let total_cnt = guard.expected.chars().count();
                    ui.label(
                        RichText::new(format!("Progress: {typed_cnt} / {total_cnt} characters"))
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );

                    ui.add_space(8.0);
                    let mut candidate = guard.typed.clone();
                    let edit_resp = theme::text_input_enabled(
                        ui,
                        !*submitting,
                        egui::TextEdit::singleline(&mut candidate)
                            .font(FontId::monospace(14.0))
                            .desired_width(f32::INFINITY),
                    );
                    if edit_resp.changed() || RandomTextInputGuard::has_paste_attempt(&events) {
                        guard.apply_edit(&events, &candidate);
                    }
                    if guard.paste_blocked {
                        ui.label(
                            RichText::new("Paste / multi-character input blocked.")
                                .size(12.0)
                                .color(ACCENT_CRIMSON),
                        );
                    }
                    if let Some(err) = error {
                        ui.label(RichText::new(err.as_str()).color(ACCENT_CRIMSON));
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if theme::secondary_button(ui, "Cancel").clicked() {
                            keep_open = false;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    !*submitting && guard.is_complete_match(),
                                    egui::Button::new(
                                        RichText::new("Submit Unlock")
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(ACCENT_VERMILION)
                                    .rounding(theme::CONTROL_ROUNDING),
                                )
                                .clicked()
                            {
                                *submitting = true;
                                self.ipc.send(IpcCommand::SubmitUnlockChallenge {
                                    block_id: block_id.clone(),
                                    response: guard.typed.clone(),
                                });
                            }
                        });
                    });
                }
                UnlockModalState::Passcode {
                    block_id,
                    block_name,
                    input,
                    error,
                    backoff_until,
                    submitting,
                } => {
                    theme::section_label(ui, "PASSCODE UNLOCK");
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Enter passcode to unlock '{block_name}'"))
                            .size(15.5)
                            .strong(),
                    );
                    ui.add_space(8.0);
                    let backoff_rem = backoff_until
                        .and_then(|t| t.checked_duration_since(Instant::now()))
                        .map(|d| d.as_secs_f32())
                        .unwrap_or(0.0);
                    theme::text_input_enabled(
                        ui,
                        !*submitting && backoff_rem <= 0.0,
                        egui::TextEdit::singleline(input)
                            .password(true)
                            .desired_width(f32::INFINITY),
                    );
                    if backoff_rem > 0.0 {
                        ui.label(
                            RichText::new(format!("Backoff active: wait {:.1}s", backoff_rem))
                                .monospace()
                                .color(ACCENT_OCHRE),
                        );
                    } else if let Some(err) = error {
                        ui.label(RichText::new(err.as_str()).color(ACCENT_CRIMSON));
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if theme::secondary_button(ui, "Cancel").clicked() {
                            keep_open = false;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    !*submitting && backoff_rem <= 0.0 && !input.is_empty(),
                                    egui::Button::new(
                                        RichText::new("Unlock").strong().color(Color32::WHITE),
                                    )
                                    .fill(ACCENT_VERMILION)
                                    .rounding(theme::CONTROL_ROUNDING),
                                )
                                .clicked()
                            {
                                *submitting = true;
                                self.ipc.send(IpcCommand::SubmitUnlockChallenge {
                                    block_id: block_id.clone(),
                                    response: input.clone(),
                                });
                            }
                        });
                    });
                }
                UnlockModalState::Cooldown {
                    block_id,
                    block_name,
                    wait_secs,
                    remaining_secs,
                    last_poll,
                    error,
                    submitting,
                } => {
                    theme::section_label(ui, "COOLDOWN UNLOCK");
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Cooldown timer for '{block_name}'"))
                            .size(15.5)
                            .strong(),
                    );
                    ui.add_space(8.0);
                    if *remaining_secs > 0 && last_poll.elapsed() >= Duration::from_secs(1) {
                        *last_poll = Instant::now();
                        self.ipc
                            .send(IpcCommand::RequestUnlockChallenge(block_id.clone()));
                    }
                    let total = (*wait_secs).max(1) as f32;
                    let frac = (total - (*remaining_secs as f32)) / total;
                    ui.label(
                        RichText::new(if *remaining_secs > 0 {
                            format!("Remaining wait: {}", format_hms(*remaining_secs))
                        } else {
                            "Cooldown elapsed — ready to unlock.".into()
                        })
                        .monospace()
                        .size(20.0)
                        .strong()
                        .color(if *remaining_secs > 0 {
                            ACCENT_OCHRE
                        } else {
                            ACCENT_SAGE
                        }),
                    );
                    ui.add_space(6.0);
                    theme::progress_bar(ui, frac, ACCENT_OCHRE, 6.0);
                    if let Some(err) = error {
                        ui.label(RichText::new(err.as_str()).color(ACCENT_CRIMSON));
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if theme::secondary_button(ui, "Cancel").clicked() {
                            keep_open = false;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    !*submitting && *remaining_secs == 0,
                                    egui::Button::new(
                                        RichText::new("Confirm Unlock")
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(ACCENT_SAGE)
                                    .rounding(theme::CONTROL_ROUNDING),
                                )
                                .clicked()
                            {
                                *submitting = true;
                                self.ipc.send(IpcCommand::SubmitUnlockChallenge {
                                    block_id: block_id.clone(),
                                    response: String::new(),
                                });
                            }
                        });
                    });
                }
            });

        if keep_open {
            self.unlock_modal = Some(modal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::slugify_block_id;
    use crate::guards::{validate_hhmm, UiImmutabilityGuards};

    fn active_sample() -> BlockRule {
        BlockRule {
            mode: BlockMode::Allowlist,
            blocked_exes: vec!["taskmgr.exe".into()],
            blocked_window_titles: vec!["Registry Editor".into()],
            allowed_browsers: vec![AllowedBrowser {
                exe: "zen.exe".into(),
                engine: BrowserEngine::Gecko,
                allowed_user_data_dirs: vec![],
            }],
            exempt_renderer_exes: vec![ExemptRenderer {
                exe: "Obsidian.exe".into(),
                original_filename: None,
                path_contains: None,
            }],
            youtube: Some(YoutubeRule {
                mode: BlockMode::Allowlist,
                channel_ids: vec!["UC2C_jShtL725hvbm1arSV9w".into()],
                handles: vec![],
                block_home_feed: true,
                block_shorts: false,
                block_search: true,
                block_embeds: true,
                block_live: false,
            }),
            websites: Some(WebsiteRule {
                mode: BlockMode::Blocklist,
                domains: vec!["reddit.com".into()],
            }),
            block_pip: true,
        }
    }

    #[test]
    fn sync_editor_selection_preserves_new_draft_across_status_polls() {
        let now = Utc::now();
        let existing = starter_template_no_shorts();
        let blocks = vec![existing.clone()];

        let mut selected_block_id = None;
        let mut editor = None;

        // First status poll selects the first existing block when nothing is open.
        sync_editor_selection(&blocks, &mut selected_block_id, &mut editor, now);
        assert_eq!(selected_block_id.as_deref(), Some(existing.id.as_str()));
        assert_eq!(
            editor.as_ref().map(|e| e.profile.id.as_str()),
            Some(existing.id.as_str())
        );

        // User clicks "+ New Block": sets is_new = true with a draft ID not in `blocks`.
        let mut draft = starter_template_allowance();
        draft.id = "custom-focus-block".into();
        selected_block_id = Some(draft.id.clone());
        editor = Some(BlockEditorState::from_profile(draft.clone(), true, now));

        // Multiple background status polls must NOT clobber the draft or selection.
        for _ in 0..5 {
            sync_editor_selection(&blocks, &mut selected_block_id, &mut editor, now);
            assert_eq!(selected_block_id.as_deref(), Some("custom-focus-block"));
            assert!(editor.as_ref().is_some_and(|e| e.is_new));
            assert_eq!(
                editor.as_ref().map(|e| e.profile.id.as_str()),
                Some("custom-focus-block")
            );
        }

        // If an existing selected block is deleted, fallback selects remaining or clears.
        editor = Some(BlockEditorState::from_profile(existing.clone(), false, now));
        sync_editor_selection(&[], &mut selected_block_id, &mut editor, now);
        assert!(editor.is_none());
        assert!(selected_block_id.is_none());
    }

    #[test]
    fn slugify_generates_unique_kebab_ids() {
        assert_eq!(slugify_block_id("Deep Study!", &[]), "deep-study");
        assert_eq!(
            slugify_block_id("Deep Study!", &["deep-study".into()]),
            "deep-study-2"
        );
        assert_eq!(slugify_block_id("   ", &[]), "block");
    }

    #[test]
    fn random_text_guard_blocks_paste_and_multi_char_jumps() {
        let mut guard = RandomTextInputGuard::new("Abc123".into());

        assert!(guard.apply_edit(&[], "A"));
        assert!(!guard.paste_blocked);
        assert_eq!(guard.typed, "A");

        assert!(!guard.apply_edit(&[], "Abc123"));
        assert!(guard.paste_blocked);
        assert_eq!(guard.typed, "A");

        assert!(!guard.apply_edit(&[egui::Event::Paste("b".into())], "Ab"));
        assert!(guard.paste_blocked);
        assert_eq!(guard.typed, "A");

        let ctrl_v = egui::Event::Key {
            key: egui::Key::V,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        };
        assert!(!guard.apply_edit(&[ctrl_v], "Ab"));
        assert!(guard.paste_blocked);
        assert_eq!(guard.typed, "A");

        for step in ["Ab", "Abc", "Abc1", "Abc12", "Abc123"] {
            assert!(guard.apply_edit(&[], step));
        }
        assert!(guard.is_complete_match());
    }

    #[test]
    fn schedule_window_hhmm_validation_rejects_invalid_times() {
        assert!(validate_hhmm("00:00"));
        assert!(validate_hhmm("09:30"));
        assert!(validate_hhmm("23:59"));
        assert!(!validate_hhmm("9:30"));
        assert!(!validate_hhmm("24:00"));
        assert!(!validate_hhmm("12:60"));
        assert!(!validate_hhmm("ab:cd"));
    }

    #[test]
    fn ui_immutability_guards_prevent_relaxation_when_locked() {
        let rule = active_sample();

        assert!(!UiImmutabilityGuards::can_delete_block(true));
        assert!(UiImmutabilityGuards::can_delete_block(false));

        assert!(!UiImmutabilityGuards::can_change_unlock_method(
            true,
            &UnlockMethod::Unbreakable,
            &UnlockMethod::Cooldown { wait_secs: 60 }
        ));
        assert!(!UiImmutabilityGuards::can_change_unlock_method(
            true,
            &UnlockMethod::RandomText { char_count: 40 },
            &UnlockMethod::RandomText { char_count: 20 }
        ));
        assert!(UiImmutabilityGuards::can_change_unlock_method(
            true,
            &UnlockMethod::RandomText { char_count: 40 },
            &UnlockMethod::Unbreakable
        ));

        assert!(!UiImmutabilityGuards::can_remove_blocked_exe(
            true,
            Some(&rule),
            "taskmgr.exe"
        ));
        assert!(UiImmutabilityGuards::can_remove_blocked_exe(
            true,
            Some(&rule),
            "steam.exe"
        ));
        assert!(!UiImmutabilityGuards::can_remove_window_title(
            true,
            Some(&rule),
            "Registry Editor"
        ));
        assert!(!UiImmutabilityGuards::can_add_allowed_browser(
            true,
            Some(&rule),
            "chrome.exe"
        ));
        assert!(!UiImmutabilityGuards::can_add_exempt_renderer(
            true,
            Some(&rule),
            "notepad.exe"
        ));
        assert!(!UiImmutabilityGuards::can_change_yt_mode(
            true,
            Some(&rule),
            BlockMode::Blocklist
        ));
        assert!(!UiImmutabilityGuards::can_add_yt_channel(true, Some(&rule)));
        assert!(!UiImmutabilityGuards::can_toggle_yt_flag(true, true, false));
        assert!(UiImmutabilityGuards::can_toggle_yt_flag(true, false, true));

        assert!(!UiImmutabilityGuards::can_toggle_block_pip(true, true, false));
        assert!(UiImmutabilityGuards::can_toggle_block_pip(true, false, true));
        assert!(!UiImmutabilityGuards::can_disable_websites(true, Some(&rule)));
        assert!(!UiImmutabilityGuards::can_remove_website_domain(
            true,
            Some(&rule),
            "reddit.com"
        ));
        assert!(UiImmutabilityGuards::can_add_website_domain(
            true,
            Some(&rule)
        ));
    }
}
