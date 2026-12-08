use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use eframe::egui::{self, Color32, FontFamily, FontId, RichText, Rounding, Stroke, Vec2};
use shared::hmac_auth::{generate_nonce_hex, hash_passcode};
use shared::protocol::{BrowserHeartbeatStatus, ServiceStatus, UnlockChallengeInfo};
use shared::schema::{
    AllowedBrowser, BlockMode, BlockProfile, BlockRule, BrowserEngine, ExemptRenderer, LockType,
    UnlockMethod, YoutubeRule,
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
use crate::updater::{
    self, can_install_update, InstallResult, ReleaseInfo, UpdateCheckResult, CURRENT_VERSION,
};
use crate::youtube_resolve::{resolve_youtube_input, ResolvedChannel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavView {
    Home,
    Blocks,
    Browsers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorSubTab {
    Apps,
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

        Self {
            is_new,
            profile,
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
    pub(crate) quick_unlock_kind: usize, // 0=RandomText, 1=Cooldown, 2=Unbreakable
    pub(crate) quick_random_chars: usize,
    pub(crate) quick_cooldown_secs: u64,

    // Server-backed unlock modal
    unlock_modal: Option<UnlockModalState>,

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
        let prefs = UiPrefs::load();
        theme::apply_precision_theme(&cc.egui_ctx);
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        cc.egui_ctx.set_zoom_factor(prefs.zoom_factor);

        let ipc = AdminIpcClient::spawn(cc.egui_ctx.clone());
        ipc.send(IpcCommand::Refresh);

        let update_rx = updater::spawn_update_check(cc.egui_ctx.clone());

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
            yt_input: String::new(),
            yt_resolving: false,
            yt_rx: None,
            channel_titles: HashMap::new(),
            quick_name: "Focus Sprint".into(),
            quick_mins: 30,
            quick_mins_input: "30".into(),
            quick_block_shorts: true,
            quick_block_home: true,
            quick_block_taskmgr: true,
            quick_unlock_kind: 0,
            quick_random_chars: 32,
            quick_cooldown_secs: 120,
            unlock_modal: None,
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
            .unwrap_or(false)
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
        if let Some(ed) = &self.editor {
            if !ed.is_new {
                return;
            }
        }
        if let Some(sel_id) = &self.selected_block_id {
            if let Some(b) = self.find_existing_block(sel_id).cloned() {
                if self
                    .editor
                    .as_ref()
                    .map(|e| e.profile.id != b.id)
                    .unwrap_or(true)
                {
                    self.editor = Some(BlockEditorState::from_profile(b, false, now));
                }
                return;
            }
        }
        if let Some(first) = self.blocks().first().cloned() {
            self.selected_block_id = Some(first.id.clone());
            if self.editor.is_none() {
                self.editor = Some(BlockEditorState::from_profile(first, false, now));
            }
        }
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        for ev in self.ipc.drain_events() {
            match ev {
                IpcEvent::Status(Ok(st)) => {
                    self.service_error = None;
                    self.service_status = Some(st);
                    self.sync_selection_with_blocks();
                }
                IpcEvent::Status(Err(err)) => {
                    self.service_error = Some(err);
                }
                IpcEvent::CommandResult(Ok((msg, st))) => {
                    self.service_error = None;
                    self.toast = Some((msg, false));
                    if let Some(ed) = &mut self.editor {
                        if st.blocks.iter().any(|b| b.id == ed.profile.id) {
                            ed.is_new = false;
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
                    UpdateCheckResult::Error(err) => {
                        if manual {
                            let msg = if !updater::is_repo_configured() {
                                "Update repository is not configured in updater.rs yet.".to_string()
                            } else {
                                err
                            };
                            self.toast = Some((msg, true));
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
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        std::process::exit(0);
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

    pub(crate) fn arm_quick_lock(&mut self) {
        if let Ok(parsed) = self.quick_mins_input.trim().parse::<u64>() {
            self.quick_mins = parsed.clamp(1, 1440);
        }
        self.quick_mins_input = self.quick_mins.to_string();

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
        let block = BlockProfile {
            id: format!("quick-{}", Utc::now().timestamp() % 100_000),
            name: if self.quick_name.trim().is_empty() {
                "Focus Sprint".into()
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
            },
            lock_type: LockType::Timer {
                remaining_monotonic_secs: self.quick_mins.max(1) * 60,
            },
            unlock_method,
        };
        self.selected_block_id = Some(block.id.clone());
        self.ipc.send(IpcCommand::UpsertBlock(block));
        self.active_view = NavView::Home;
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
    let mut parts = Vec::new();
    if !rule.blocked_exes.is_empty() {
        parts.push(format!(
            "{} app{}",
            rule.blocked_exes.len(),
            if rule.blocked_exes.len() == 1 { "" } else { "s" }
        ));
    }
    if !rule.blocked_window_titles.is_empty() {
        parts.push(format!("{} window titles", rule.blocked_window_titles.len()));
    }
    if !rule.allowed_browsers.is_empty() {
        parts.push(format!("{} allowed browsers", rule.allowed_browsers.len()));
    }
    if let Some(yt) = &rule.youtube {
        let mut yt_flags = Vec::new();
        if yt.block_shorts {
            yt_flags.push("Shorts");
        }
        if yt.block_home_feed {
            yt_flags.push("Home");
        }
        if yt.block_search {
            yt_flags.push("Search");
        }
        if yt.block_embeds {
            yt_flags.push("Embeds");
        }
        if yt.block_live {
            yt_flags.push("Live");
        }
        if !yt_flags.is_empty() {
            parts.push(yt_flags.join(" + "));
        }
        if !yt.channel_ids.is_empty() {
            let label = match yt.mode {
                BlockMode::Allowlist => "allowed channels",
                BlockMode::Blocklist => "blocked channels",
            };
            parts.push(format!("{} {label}", yt.channel_ids.len()));
        }
    }
    if parts.is_empty() {
        "No targets configured".into()
    } else {
        parts.join(" · ")
    }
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
        },
        lock_type: LockType::Allowance {
            daily_budget_secs: 30 * 60,
            used_today_secs: 0,
            last_reset_day: today,
        },
        unlock_method: UnlockMethod::Cooldown { wait_secs: 300 },
    }
}

fn all_supported_browsers() -> Vec<InstalledBrowser> {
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

                    // 3 clear tabs: Home, Blocks, Browsers
                    for (view, label) in [
                        (NavView::Home, "Home"),
                        (NavView::Blocks, "Blocks"),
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
                        }
                        ui.add_space(4.0);
                    }

                    // Right side: status indicator, zoom control, and update check
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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

                        ui.add_space(10.0);

                        // Compact zoom selector (85%, 100%, 115%, 125%)
                        let current_zoom_label = format_zoom_pct(self.prefs.zoom_factor);
                        egui::ComboBox::from_id_salt("ui_zoom_combo")
                            .width(64.0)
                            .selected_text(RichText::new(&current_zoom_label).size(12.0))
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
                            })
                            .response
                            .on_hover_text("UI zoom (Ctrl + / Ctrl - / Ctrl 0)");

                        ui.add_space(6.0);

                        // Check updates button (or open available update)
                        if let Some(rel) = self.available_update.clone() {
                            if theme::vermilion_button(ui, &format!("Update v{}", rel.version))
                                .on_hover_text("Click to review and install the new release")
                                .clicked()
                            {
                                self.update_install_error = None;
                                self.update_modal = Some(rel);
                            }
                        } else {
                            let label = if self.update_checking {
                                "Checking..."
                            } else {
                                "Check updates"
                            };
                            if ui
                                .add_enabled(
                                    !self.update_checking,
                                    egui::Button::new(RichText::new(label).size(12.0)),
                                )
                                .on_hover_text(format!("Current app version: v{CURRENT_VERSION}"))
                                .clicked()
                            {
                                self.trigger_manual_update_check(ctx);
                            }
                        }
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

                if let Some((msg, is_err)) = self.toast.clone() {
                    let accent = if is_err {
                        ACCENT_CRIMSON
                    } else {
                        ACCENT_SAGE
                    };
                    egui::Frame::none()
                        .fill(BG_PANEL)
                        .stroke(Stroke::new(1.0_f32, accent.gamma_multiply(0.6)))
                        .rounding(theme::CONTROL_ROUNDING)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(msg).color(TEXT_PRIMARY));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::secondary_small_button(ui, "Dismiss", true)
                                            .clicked()
                                        {
                                            self.toast = None;
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(10.0);
                }

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_view {
                        NavView::Home => self.render_home(ui),
                        NavView::Blocks => self.render_blocks_view(ui),
                        NavView::Browsers => self.render_browsers_view(ui),
                    });
            });

        self.render_unlock_modal(ctx);
        self.render_update_modal(ctx);
    }
}

impl DeadboltApp {
    fn render_browsers_view(&mut self, ui: &mut egui::Ui) {
        theme::section_header(
            ui,
            "BROWSER EXTENSIONS & HEARTBEATS",
            "Allowed browsers must answer 3s HMAC challenges via blocker-nmh while a lock is active.",
        );
        ui.add_space(12.0);

        let heartbeats: Vec<BrowserHeartbeatStatus> = self
            .service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.clone())
            .unwrap_or_default();
        let installed_set: BTreeSet<String> = self
            .installed_browsers
            .iter()
            .map(|b| b.exe.to_ascii_lowercase())
            .collect();

        let browsers = all_supported_browsers();
        let total_w = ui.available_width();
        let cols_count = if total_w >= 840.0 {
            3usize
        } else if total_w >= 540.0 {
            2usize
        } else {
            1usize
        };

        for chunk in browsers.chunks(cols_count) {
            ui.columns(cols_count, |cols| {
                for (i, browser) in chunk.iter().enumerate() {
                    let matching: Vec<&BrowserHeartbeatStatus> = heartbeats
                        .iter()
                        .filter(|h| h.browser_exe.eq_ignore_ascii_case(&browser.exe))
                        .collect();
                    let verified = matching.iter().any(|h| h.verified);
                    let is_installed = installed_set.contains(&browser.exe.to_ascii_lowercase());

                    theme::panel_frame().show(&mut cols[i], |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(&browser.display_name)
                                    .size(15.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if verified {
                                        theme::status_tag(ui, "VERIFIED", ACCENT_SAGE);
                                    } else {
                                        theme::status_tag(ui, "MISSING", ACCENT_CRIMSON);
                                    }
                                },
                            );
                        });
                        ui.label(
                            RichText::new(format!(
                                "{} · {:?}{}",
                                browser.exe,
                                browser.engine,
                                if is_installed { " · installed" } else { "" }
                            ))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        if let Some(hb) = matching.first() {
                            ui.label(
                                RichText::new(format!(
                                    "pid {}   pong {}",
                                    hb.root_pid,
                                    hb.last_pong_age_secs
                                        .map(|s| format!("{s}s ago"))
                                        .unwrap_or_else(|| "pending".into())
                                ))
                                .monospace()
                                .size(12.0)
                                .color(TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "ext {}",
                                    hb.ext_id.as_deref().unwrap_or("-")
                                ))
                                .monospace()
                                .size(11.0)
                                .color(TEXT_MUTED),
                            );
                        } else {
                            ui.label(
                                RichText::new("No active heartbeat session.")
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        }
                    });
                }
            });
            ui.add_space(10.0);
        }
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
                        .fill(ACCENT_CRIMSON.gamma_multiply(0.16))
                        .stroke(Stroke::new(1.0_f32, ACCENT_CRIMSON.gamma_multiply(0.6)))
                        .rounding(theme::CONTROL_ROUNDING)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                RichText::new(
                                    "Update available — finish active locks before installing",
                                )
                                .strong()
                                .color(ACCENT_CRIMSON),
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
                                    font_id: FontId::monospace(16.0),
                                    color,
                                    ..Default::default()
                                },
                            );
                        }
                        ui.add(egui::Label::new(job).selectable(false));
                    });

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
        }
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
    }
}
