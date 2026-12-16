use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::component::{h_flex, v_flex, Icon, Sizable as _, TitleBar};
use gpui_kit::{
    div, prelude::FluentBuilder as _, pulsating_between, px, svg, Animation, AnimationExt as _,
    App, AppContext as _, Bounds, Context, ElementId, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window, WindowControlArea, WindowVisibility,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use shared::protocol::{ActivityLogEntry, ServiceStatus};
use shared::schema::{BlockProfile, BrowserEngine, LockType, UnlockMethod};

use crate::core::actions::{
    all_supported_browsers, build_quick_lock_profile, cooldown_display_parts, cooldown_to_secs,
    default_yt_rule, detect_lock_transitions, format_duration_human, sync_editor_selection,
    BlockEditorState, CooldownUnit, NavView, QuickLockConfig, UnlockModalState, MAX_COOLDOWN_SECS,
    MIN_COOLDOWN_SECS,
};
use crate::core::date_input::default_until_local_dmy_hm;
use crate::core::activity::{
    friendly_app_name, friendly_reason, group_activity_burst_indices, run_local_dry_run,
    ActivityFilter, DryRunRow, OwnedActivityBurstGroup,
};
use crate::core::diagnostics::{collect_system_diagnostics, SystemDiagnostics};
use crate::core::guards::UiImmutabilityGuards;
use crate::core::ipc_client::{AdminIpcClient, IpcCommand, IpcEvent};
use crate::core::prefs::{cap_channel_titles, step_zoom_down, step_zoom_up, UiPrefs};
use crate::core::shortcuts::{
    spawn_apps_rescan, spawn_startup_scan, DiscoveredApp, InstalledBrowser, StartupScanResult,
};
use crate::core::tray::{
    acquire_single_instance, hide_main_window, play_alert_chime, register_main_hwnd,
    wake_main_window, SingleInstanceGuard, TrayAction, TrayController,
};
use crate::core::updater::{self, InstallResult, ReleaseInfo, UpdateCheckResult};
use crate::core::youtube_resolve::ResolvedChannel;
use crate::core::WakeupFn;
use crate::theme;
use crate::ui::date_picker::{
    eval_until_preview, make_bounds_cells, CalendarPopoverState, DatePickerTarget,
};
use crate::ui::schedule_modal::{make_grid_bounds_cell, ScheduleModalState};

const NAV_TAB_WIDTH: f32 = 92.0;
const NAV_TAB_GAP: f32 = 4.0;

#[derive(Debug, Clone)]
pub struct ToastItem {
    pub id: u64,
    pub title: String,
    pub message: String,
    pub is_error: bool,
    pub created_at: Instant,
}

pub struct DeadboltRoot {
    pub ipc: AdminIpcClient,
    pub active_view: NavView,
    pub prev_nav_idx: usize,
    pub nav_anim_gen: u64,
    pub hero_anim_gen: u64,
    pub unlock_reveal_gen: u64,
    pub prev_subtab_idx: usize,
    pub subtab_anim_gen: u64,
    pub unlock_modal_anim_gen: u64,
    pub was_locked: bool,
    pub timer_baseline_secs: HashMap<String, u64>,

    pub service_status: Option<ServiceStatus>,
    pub service_error: Option<String>,
    pub toasts: Vec<ToastItem>,

    pub prefs: UiPrefs,

    pub discovered_apps: Vec<DiscoveredApp>,
    pub discovered_exes_lower: HashSet<String>,
    pub cached_filtered_app_indices: Vec<usize>,
    pub apps_scroll_handle: UniformListScrollHandle,
    pub installed_browsers: Vec<InstalledBrowser>,
    pub cached_uninstalled_browsers: Vec<InstalledBrowser>,
    pub startup_rx: Option<Receiver<StartupScanResult>>,
    pub startup_scanning: bool,
    pub apps_rescan_rx: Option<Receiver<Vec<DiscoveredApp>>>,
    pub apps_scanning: bool,

    pub cached_active_block_indices: Vec<usize>,
    pub cached_inactive_block_indices: Vec<usize>,
    pub cached_filtered_inactive_indices: Vec<usize>,
    pub cached_has_inactive_browser_profile: bool,
    pub cached_has_schedule_block: bool,
    pub cached_block_split_at: Option<Instant>,

    pub selected_block_id: Option<String>,
    pub editor: Option<BlockEditorState>,
    pub channel_titles: HashMap<String, String>,
    pub apps_running_only: bool,
    pub yt_resolving: bool,

    // Home UI Entity States
    pub profile_search_input: Entity<InputState>,
    pub quick_mins_input: Entity<InputState>,
    pub ql_until_date_input: Entity<InputState>,
    pub ql_until_time_input: Entity<InputState>,
    pub quick_sites_input: Entity<InputState>,
    pub quick_random_slider: Entity<SliderState>,
    pub ql_cooldown_val_input: Entity<InputState>,
    pub active_extend_inputs: HashMap<String, Entity<InputState>>,

    // Blocks Editor Entity States
    pub editor_name_input: Entity<InputState>,
    pub app_search_input: Entity<InputState>,
    pub custom_exe_input: Entity<InputState>,
    pub custom_title_input: Entity<InputState>,
    pub custom_exempt_input: Entity<InputState>,
    pub website_input: Entity<InputState>,
    pub yt_input: Entity<InputState>,
    pub ed_timer_hours_input: Entity<InputState>,
    pub ed_timer_mins_input: Entity<InputState>,
    pub ed_until_date_input: Entity<InputState>,
    pub ed_until_time_input: Entity<InputState>,
    pub ed_allowance_mins_input: Entity<InputState>,
    pub ed_routine_work_input: Entity<InputState>,
    pub ed_routine_break_input: Entity<InputState>,
    pub ed_routine_cycles_input: Entity<InputState>,
    pub ed_passcode_input: Entity<InputState>,
    pub ed_passcode_confirm_input: Entity<InputState>,
    pub ed_cooldown_val_input: Entity<InputState>,
    pub ed_random_chars_slider: Entity<SliderState>,

    // Weekly Schedule Modal Inputs
    pub sched_edit_start_input: Entity<InputState>,
    pub sched_edit_end_input: Entity<InputState>,

    // Unlock Modal Entity States
    pub unlock_random_input: Entity<InputState>,
    pub unlock_passcode_input: Entity<InputState>,
    pub random_paste_flagged: bool,

    // Quick Lock state
    pub quick_name: String,
    pub quick_mins: u64,
    pub quick_until_mode: bool,
    pub quick_until_date_str: String,
    pub quick_until_time_str: String,
    pub quick_block_shorts: bool,
    pub quick_block_home: bool,
    pub quick_block_taskmgr: bool,
    pub quick_block_pip: bool,
    pub quick_blocked_sites: String,
    pub quick_unlock_kind: usize,
    pub quick_random_chars: usize,
    pub quick_cooldown_secs: u64,
    pub quick_cooldown_unit: CooldownUnit,

    // Popover & Modals
    pub calendar_popover: Option<CalendarPopoverState>,
    pub date_picker_bounds: [Rc<Cell<Option<Bounds<Pixels>>>>; 2],
    pub suppress_date_change: bool,
    pub schedule_modal: Option<ScheduleModalState>,
    pub schedule_grid_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub unlock_modal: Option<UnlockModalState>,

    // Tray & single-instance
    pub tray: TrayController,
    _single_instance: SingleInstanceGuard,
    pub allow_exit: bool,
    pub window_visible: bool,
    pub settings_open: bool,
    pub settings_anim_gen: u64,

    // Activity & diagnostics
    pub activity_log: Vec<ActivityLogEntry>,
    pub cached_kills_count: usize,
    pub cached_windows_count: usize,
    pub cached_filtered_activity_count: usize,
    pub cached_activity_bursts: Vec<OwnedActivityBurstGroup>,
    pub activity_display_limit: usize,
    pub activity_error: Option<String>,
    pub activity_filter: ActivityFilter,
    pub activity_search_input: Entity<InputState>,
    pub expanded_bursts: HashSet<String>,
    pub tester_open: bool,
    pub tester_anim_gen: u64,
    pub setup_open: bool,
    pub setup_anim_gen: u64,
    pub uninstalled_open: bool,
    pub uninstalled_anim_gen: u64,
    pub toast_next_id: u64,
    pub dry_run_target_id: String,
    pub dry_run_profile_name: Option<String>,
    pub dry_run_scan_meta: Option<(usize, usize)>,
    pub dry_run_results: Option<Result<Vec<DryRunRow>, String>>,
    pub dry_run_show_all: bool,
    pub diagnostics: SystemDiagnostics,

    // Updater
    update_check_rx: Option<Receiver<UpdateCheckResult>>,
    pub update_checking: bool,
    pub available_update: Option<ReleaseInfo>,
    pub update_modal: Option<ReleaseInfo>,
    pub update_status_msg: Option<String>,
    pub update_install_rx: Option<Receiver<InstallResult>>,
    pub update_installing: bool,
    pub update_install_error: Option<String>,
    pub yt_rx: Option<Receiver<Result<ResolvedChannel, String>>>,
    pub wake_tx: async_channel::Sender<()>,
    pub focus_handle: FocusHandle,
    pub toast_prune_task: Option<Task<()>>,
    pub unlock_timer_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl DeadboltRoot {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                register_main_hwnd(win32.hwnd.get());
            }
        }

        let (wake_tx, wake_rx) = async_channel::bounded::<()>(32);
        let wake_tx_ipc = wake_tx.clone();
        let wakeup: WakeupFn = Arc::new(move || {
            let _ = wake_tx_ipc.try_send(());
        });

        let tray = TrayController::spawn(wakeup.clone());
        let Some(single_instance) = acquire_single_instance(wakeup.clone(), tray.action_sender())
        else {
            tray.shutdown();
            std::process::exit(0);
        };

        let prefs = UiPrefs::load();
        theme::apply_zoom(window, prefs.zoom_factor);
        let focus_handle = cx.focus_handle();

        let start_minimized = std::env::args().any(|a| a == "--minimized");
        let initial_visible = !start_minimized;

        let ipc = AdminIpcClient::spawn(wakeup.clone(), initial_visible);
        ipc.send(IpcCommand::Refresh);
        ipc.send(IpcCommand::FetchActivityLog(150));

        let update_rx = updater::spawn_update_check(wakeup.clone());

        let channel_titles = prefs.channel_titles.clone();
        let ql = prefs.quick_lock.clone();

        let browser_list: Vec<(String, BrowserEngine)> = all_supported_browsers()
            .into_iter()
            .map(|b| (b.exe, b.engine))
            .collect();
        let startup_rx = spawn_startup_scan(browser_list, wakeup);
        let diagnostics = SystemDiagnostics::default();
        let cached_uninstalled_browsers = all_supported_browsers();

        // Create GPUI Entity states for Home inputs & sliders
        let (default_dmy, default_hm) = default_until_local_dmy_hm(Utc::now());
        let quick_until_date_str = if ql.until_date_str.trim().is_empty() {
            default_dmy.clone()
        } else {
            ql.until_date_str.clone()
        };
        let quick_until_time_str = if ql.until_time_str.trim().is_empty() {
            default_hm.clone()
        } else {
            ql.until_time_str.clone()
        };
        let (ql_cd_val, ql_cd_unit) = cooldown_display_parts(ql.cooldown_secs, ql.cooldown_unit);

        let profile_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search blocks..."));
        let quick_mins_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("min")
                .default_value(ql.mins.to_string())
        });
        let ql_until_date_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("dd/mm/yyyy")
                .default_value(quick_until_date_str.clone())
        });
        let ql_until_time_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("HH:MM")
                .default_value(quick_until_time_str.clone())
        });
        let quick_sites_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("reddit.com, x.com, twitch.tv")
                .default_value(ql.blocked_sites_text.clone())
        });
        let quick_random_slider = cx.new(|_| {
            SliderState::new()
                .min(20.0)
                .max(200.0)
                .step(1.0)
                .default_value(ql.random_chars as f32)
        });
        let ql_cooldown_val_input =
            cx.new(|cx| InputState::new(window, cx).default_value(ql_cd_val.to_string()));

        // Create GPUI Entity states for Blocks Editor & Unlock Modal
        let editor_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Block name"));
        let app_search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter apps..."));
        let custom_exe_input = cx.new(|cx| InputState::new(window, cx).placeholder("steam.exe"));
        let custom_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. YouTube, Reddit"));
        let custom_exempt_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("helper.exe"));
        let website_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("reddit.com, x.com"));
        let yt_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("@handle, URL, or UC..."));
        let ed_timer_hours_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
        let ed_timer_mins_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let ed_until_date_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("dd/mm/yyyy")
                .default_value(default_dmy)
        });
        let ed_until_time_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("HH:MM")
                .default_value(default_hm)
        });
        let ed_allowance_mins_input = cx.new(|cx| InputState::new(window, cx).default_value("30"));
        let ed_routine_work_input = cx.new(|cx| InputState::new(window, cx).default_value("50"));
        let ed_routine_break_input = cx.new(|cx| InputState::new(window, cx).default_value("10"));
        let ed_routine_cycles_input = cx.new(|cx| InputState::new(window, cx).default_value("3"));
        let ed_passcode_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("New passcode (min 4 chars)")
                .masked(true)
        });
        let ed_passcode_confirm_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Confirm passcode")
                .masked(true)
        });
        let ed_cooldown_val_input = cx.new(|cx| InputState::new(window, cx).default_value("5"));
        let ed_random_chars_slider = cx.new(|_| {
            SliderState::new()
                .min(20.0)
                .max(500.0)
                .step(1.0)
                .default_value(30.0)
        });
        let sched_edit_start_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("09:00"));
        let sched_edit_end_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("17:00"));

        let unlock_random_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Type each character manually...")
        });
        let unlock_passcode_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter passcode")
                .masked(true)
        });
        let activity_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter by app, window title, or reason...")
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&profile_search_input, |root, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                root.rebuild_block_caches(cx);
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(&activity_search_input, |root, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                root.rebuild_activity_cache(cx);
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe_in(
            &quick_mins_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                    }
                    if let Ok(parsed) = digits.parse::<u64>() {
                        root.quick_mins = parsed.clamp(1, 5_256_000);
                    }
                    cx.notify();
                }
                InputEvent::Blur => {
                    let raw = state.read(cx).value().to_string();
                    if raw.trim().is_empty() {
                        root.quick_mins = 15;
                        state.update(cx, |s, cx| s.set_value("15", window, cx));
                    }
                    root.save_quick_lock_prefs();
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &quick_sites_input,
            |root, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change | InputEvent::Blur) {
                    root.quick_blocked_sites = state.read(cx).value().to_string();
                    if matches!(ev, InputEvent::Blur) {
                        root.save_quick_lock_prefs();
                    }
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &quick_random_slider,
            |root, _, ev: &SliderEvent, cx| match ev {
                SliderEvent::Change(SliderValue::Single(v))
                | SliderEvent::Release(SliderValue::Single(v)) => {
                    root.quick_random_chars = (*v as usize).clamp(20, 200);
                    if matches!(ev, SliderEvent::Release(_)) {
                        root.save_quick_lock_prefs();
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ql_until_date_input,
            window,
            |root, state, ev: &InputEvent, window, cx| {
                root.handle_date_input_event(
                    DatePickerTarget::QuickLockUntilDate,
                    state.clone(),
                    ev,
                    window,
                    cx,
                );
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ql_until_time_input,
            window,
            |root, state, ev: &InputEvent, window, cx| {
                root.handle_time_input_event(
                    DatePickerTarget::QuickLockUntilDate,
                    state.clone(),
                    ev,
                    window,
                    cx,
                );
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ql_cooldown_val_input,
            window,
            |root, state, ev: &InputEvent, window, cx| {
                let min_cd = root
                    .find_existing_block("quick-lock")
                    .filter(|b| b.is_locked_at(Utc::now()))
                    .and_then(|b| match b.unlock_method {
                        UnlockMethod::Cooldown { wait_secs } => {
                            Some(wait_secs.max(MIN_COOLDOWN_SECS))
                        }
                        _ => None,
                    })
                    .unwrap_or(MIN_COOLDOWN_SECS);
                match ev {
                    InputEvent::Change => {
                        let raw = state.read(cx).value().to_string();
                        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                        if digits != raw {
                            state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                        }
                        if let Ok(v) = digits.parse::<u64>() {
                            let cand = cooldown_to_secs(v.max(1), root.quick_cooldown_unit)
                                .clamp(min_cd, MAX_COOLDOWN_SECS);
                            root.quick_cooldown_secs = cand;
                        }
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        let raw = state.read(cx).value().to_string();
                        let parsed = raw.trim().parse::<u64>().unwrap_or(1).max(1);
                        let cand = cooldown_to_secs(parsed, root.quick_cooldown_unit)
                            .clamp(min_cd, MAX_COOLDOWN_SECS);
                        let (disp_v, disp_u) =
                            cooldown_display_parts(cand, root.quick_cooldown_unit);
                        root.quick_cooldown_unit = disp_u;
                        root.quick_cooldown_secs = cooldown_to_secs(disp_v, disp_u);
                        state.update(cx, |s, cx| s.set_value(disp_v.to_string(), window, cx));
                        root.save_quick_lock_prefs();
                        cx.notify();
                    }
                    _ => {}
                }
            },
        ));

        // Blocks Editor & Unlock Modal subscriptions
        subscriptions.push(cx.subscribe(&editor_name_input, |root, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let val = state.read(cx).value().to_string();
                if let Some(ed) = &mut root.editor {
                    ed.profile.name = val;
                }
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(&app_search_input, |root, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                root.rebuild_app_cache(cx);
                cx.notify();
            }
        }));
        for inp in [
            &custom_exe_input,
            &custom_title_input,
            &custom_exempt_input,
            &website_input,
            &yt_input,
        ] {
            subscriptions.push(cx.subscribe(inp, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        subscriptions.push(cx.subscribe_in(
            &ed_until_date_input,
            window,
            |root, state, ev: &InputEvent, window, cx| {
                root.handle_date_input_event(
                    DatePickerTarget::EditorUntilDate,
                    state.clone(),
                    ev,
                    window,
                    cx,
                );
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_until_time_input,
            window,
            |root, state, ev: &InputEvent, window, cx| {
                root.handle_time_input_event(
                    DatePickerTarget::EditorUntilDate,
                    state.clone(),
                    ev,
                    window,
                    cx,
                );
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &sched_edit_start_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    if let Some(m) = root.schedule_modal.as_mut() {
                        m.edit_start_hhmm = val;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    root.apply_schedule_inspector_times(window, cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &sched_edit_end_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    if let Some(m) = root.schedule_modal.as_mut() {
                        m.edit_end_hhmm = val;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    root.apply_schedule_inspector_times(window, cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &ed_passcode_input,
            |root, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    if let Some(ed) = &mut root.editor {
                        ed.passcode_new = val;
                    }
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &ed_passcode_confirm_input,
            |root, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    if let Some(ed) = &mut root.editor {
                        ed.passcode_confirm = val;
                    }
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_timer_hours_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                    }
                    if let Ok(v) = digits.parse::<u64>() {
                        let clamped_h = v.min(8760);
                        let now = Utc::now();
                        let existing_info = root.editor.as_ref().and_then(|ed| {
                            if ed.is_new {
                                None
                            } else {
                                root.find_existing_block(&ed.profile.id).map(|b| {
                                    let locked = b.is_locked_at(now);
                                    let rem = match b.lock_type {
                                        LockType::Timer {
                                            remaining_monotonic_secs,
                                        } => remaining_monotonic_secs,
                                        _ => 0,
                                    };
                                    (locked, rem)
                                })
                            }
                        });
                        if let Some(ed) = &mut root.editor {
                            let cand = clamped_h * 3600 + ed.timer_mins * 60;
                            let (locked, existing_rem) = existing_info.unwrap_or((false, 0));
                            if !locked || cand >= existing_rem {
                                ed.timer_hours = clamped_h;
                                if cand >= 60 {
                                    ed.profile.lock_type = LockType::Timer {
                                        remaining_monotonic_secs: cand,
                                    };
                                }
                            }
                        }
                    }
                    cx.notify();
                }
                InputEvent::Blur => {
                    let now = Utc::now();
                    let existing_info = root.editor.as_ref().and_then(|ed| {
                        if ed.is_new {
                            None
                        } else {
                            root.find_existing_block(&ed.profile.id).map(|b| {
                                let locked = b.is_locked_at(now);
                                let rem = match b.lock_type {
                                    LockType::Timer {
                                        remaining_monotonic_secs,
                                    } => remaining_monotonic_secs,
                                    _ => 0,
                                };
                                (locked, rem)
                            })
                        }
                    });
                    if let Some(ed) = &mut root.editor {
                        let mut total = ed.timer_hours * 3600 + ed.timer_mins * 60;
                        let (locked, existing_rem) = existing_info.unwrap_or((false, 0));
                        if locked && total < existing_rem {
                            total = existing_rem;
                        } else if total < 60 {
                            total = 60;
                        }
                        ed.timer_hours = total / 3600;
                        ed.timer_mins = (total % 3600) / 60;
                        ed.profile.lock_type = LockType::Timer {
                            remaining_monotonic_secs: total,
                        };
                    }
                    let v_str = root.editor.as_ref().map(|e| e.timer_hours.to_string());
                    if let Some(s_val) = v_str {
                        state.update(cx, |s, cx| s.set_value(s_val, window, cx));
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_timer_mins_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                    }
                    if let Ok(v) = digits.parse::<u64>() {
                        let clamped_m = v.min(59);
                        let now = Utc::now();
                        let existing_info = root.editor.as_ref().and_then(|ed| {
                            if ed.is_new {
                                None
                            } else {
                                root.find_existing_block(&ed.profile.id).map(|b| {
                                    let locked = b.is_locked_at(now);
                                    let rem = match b.lock_type {
                                        LockType::Timer {
                                            remaining_monotonic_secs,
                                        } => remaining_monotonic_secs,
                                        _ => 0,
                                    };
                                    (locked, rem)
                                })
                            }
                        });
                        if let Some(ed) = &mut root.editor {
                            let cand = ed.timer_hours * 3600 + clamped_m * 60;
                            let (locked, existing_rem) = existing_info.unwrap_or((false, 0));
                            if !locked || cand >= existing_rem {
                                ed.timer_mins = clamped_m;
                                if cand >= 60 {
                                    ed.profile.lock_type = LockType::Timer {
                                        remaining_monotonic_secs: cand,
                                    };
                                }
                            }
                        }
                    }
                    cx.notify();
                }
                InputEvent::Blur => {
                    let now = Utc::now();
                    let existing_info = root.editor.as_ref().and_then(|ed| {
                        if ed.is_new {
                            None
                        } else {
                            root.find_existing_block(&ed.profile.id).map(|b| {
                                let locked = b.is_locked_at(now);
                                let rem = match b.lock_type {
                                    LockType::Timer {
                                        remaining_monotonic_secs,
                                    } => remaining_monotonic_secs,
                                    _ => 0,
                                };
                                (locked, rem)
                            })
                        }
                    });
                    if let Some(ed) = &mut root.editor {
                        let mut total = ed.timer_hours * 3600 + ed.timer_mins * 60;
                        let (locked, existing_rem) = existing_info.unwrap_or((false, 0));
                        if locked && total < existing_rem {
                            total = existing_rem;
                        } else if total < 60 {
                            total = 60;
                        }
                        ed.timer_hours = total / 3600;
                        ed.timer_mins = (total % 3600) / 60;
                        ed.profile.lock_type = LockType::Timer {
                            remaining_monotonic_secs: total,
                        };
                    }
                    let v_str = root.editor.as_ref().map(|e| e.timer_mins.to_string());
                    if let Some(s_val) = v_str {
                        state.update(cx, |s, cx| s.set_value(s_val, window, cx));
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_allowance_mins_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                    }
                    if let Ok(v) = digits.parse::<u64>() {
                        let clamped = v.clamp(1, 720);
                        let cand = clamped * 60;
                        let now = Utc::now();
                        let existing_info = root.editor.as_ref().and_then(|ed| {
                            if ed.is_new {
                                None
                            } else {
                                root.find_existing_block(&ed.profile.id).map(|b| {
                                    let locked = b.is_locked_at(now);
                                    let budget = match b.lock_type {
                                        LockType::Allowance {
                                            daily_budget_secs, ..
                                        } => daily_budget_secs,
                                        _ => cand,
                                    };
                                    (locked, budget)
                                })
                            }
                        });
                        let allowed = existing_info
                            .map(|(locked, curr_budget)| {
                                UiImmutabilityGuards::can_relax_allowance(locked, curr_budget, cand)
                            })
                            .unwrap_or(true);
                        if allowed {
                            if let Some(ed) = &mut root.editor {
                                ed.allowance_mins = clamped;
                                if let LockType::Allowance {
                                    daily_budget_secs, ..
                                } = &mut ed.profile.lock_type
                                {
                                    *daily_budget_secs = cand;
                                }
                            }
                        }
                    }
                    cx.notify();
                }
                InputEvent::Blur => {
                    let v_str = root.editor.as_ref().map(|e| e.allowance_mins.to_string());
                    if let Some(s_val) = v_str {
                        state.update(cx, |s, cx| s.set_value(s_val, window, cx));
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_routine_work_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                    }
                    if let (Ok(v), Some(ed)) = (digits.parse::<u64>(), &mut root.editor) {
                        ed.routine_work_mins = v.clamp(5, 240);
                    }
                    cx.notify();
                }
                InputEvent::Blur => {
                    let v_str = root
                        .editor
                        .as_ref()
                        .map(|e| e.routine_work_mins.to_string());
                    if let Some(s_val) = v_str {
                        state.update(cx, |s, cx| s.set_value(s_val, window, cx));
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_routine_break_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                    }
                    if let (Ok(v), Some(ed)) = (digits.parse::<u64>(), &mut root.editor) {
                        ed.routine_break_mins = v.clamp(1, 60);
                    }
                    cx.notify();
                }
                InputEvent::Blur => {
                    let v_str = root
                        .editor
                        .as_ref()
                        .map(|e| e.routine_break_mins.to_string());
                    if let Some(s_val) = v_str {
                        state.update(cx, |s, cx| s.set_value(s_val, window, cx));
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_routine_cycles_input,
            window,
            |root, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                    }
                    if let (Ok(v), Some(ed)) = (digits.parse::<u32>(), &mut root.editor) {
                        ed.routine_cycles = v.clamp(1, 12);
                    }
                    cx.notify();
                }
                InputEvent::Blur => {
                    let v_str = root.editor.as_ref().map(|e| e.routine_cycles.to_string());
                    if let Some(s_val) = v_str {
                        state.update(cx, |s, cx| s.set_value(s_val, window, cx));
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ed_cooldown_val_input,
            window,
            |root, state, ev: &InputEvent, window, cx| {
                let min_s = root
                    .editor
                    .as_ref()
                    .and_then(|e| root.find_existing_block(&e.profile.id))
                    .filter(|b| b.is_locked_at(Utc::now()))
                    .and_then(|b| match b.unlock_method {
                        UnlockMethod::Cooldown { wait_secs } => {
                            Some(wait_secs.max(MIN_COOLDOWN_SECS))
                        }
                        _ => None,
                    })
                    .unwrap_or(MIN_COOLDOWN_SECS);
                match ev {
                    InputEvent::Change => {
                        let raw = state.read(cx).value().to_string();
                        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                        if digits != raw {
                            state.update(cx, |s, cx| s.set_value(digits.clone(), window, cx));
                        }
                        if let Ok(v) = digits.parse::<u64>() {
                            if let Some(ed) = &mut root.editor {
                                ed.cooldown_val = v.max(1);
                                let wait = cooldown_to_secs(ed.cooldown_val, ed.cooldown_unit)
                                    .clamp(min_s, MAX_COOLDOWN_SECS);
                                if let UnlockMethod::Cooldown { wait_secs } =
                                    &mut ed.profile.unlock_method
                                {
                                    *wait_secs = wait;
                                }
                            }
                        }
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        let v_str = root.editor.as_mut().and_then(|ed| {
                            if let UnlockMethod::Cooldown { wait_secs } =
                                &mut ed.profile.unlock_method
                            {
                                let cand = cooldown_to_secs(ed.cooldown_val.max(1), ed.cooldown_unit)
                                    .clamp(min_s, MAX_COOLDOWN_SECS);
                                let (disp_v, disp_u) =
                                    cooldown_display_parts(cand, ed.cooldown_unit);
                                ed.cooldown_unit = disp_u;
                                ed.cooldown_val = disp_v;
                                *wait_secs = cooldown_to_secs(disp_v, disp_u);
                                Some(disp_v.to_string())
                            } else {
                                None
                            }
                        });
                        if let Some(s_val) = v_str {
                            state.update(cx, |s, cx| s.set_value(s_val, window, cx));
                        }
                        cx.notify();
                    }
                    _ => {}
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &ed_random_chars_slider,
            |root, _, ev: &SliderEvent, cx| match ev {
                SliderEvent::Change(SliderValue::Single(v))
                | SliderEvent::Release(SliderValue::Single(v)) => {
                    let min_c = root
                        .editor
                        .as_ref()
                        .and_then(|e| root.find_existing_block(&e.profile.id))
                        .filter(|b| b.is_locked_at(Utc::now()))
                        .and_then(|b| match b.unlock_method {
                            UnlockMethod::RandomText { char_count } => Some(char_count),
                            _ => None,
                        })
                        .unwrap_or(20);
                    if let Some(ed) = &mut root.editor {
                        if let UnlockMethod::RandomText { char_count } =
                            &mut ed.profile.unlock_method
                        {
                            *char_count = (*v as usize).clamp(min_c.max(20), 500);
                        }
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &unlock_random_input,
            window,
            |root, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    root.handle_random_text_change(window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &unlock_passcode_input,
            |root, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    if let Some(UnlockModalState::Passcode { input, .. }) = &mut root.unlock_modal {
                        *input = val;
                    }
                    cx.notify();
                }
            },
        ));

        subscriptions.push(cx.observe_window_visibility(
            window,
            |root, visibility, _window, cx| {
                root.set_window_visible(matches!(visibility, WindowVisibility::Visible), cx);
            },
        ));

        // Intercept window close to hide to tray without exiting the process.
        let entity_weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            entity_weak
                .update(cx, |root, cx| {
                    if root.allow_exit || !root.prefs.minimize_to_tray {
                        root.tray.shutdown();
                        true
                    } else {
                        root.set_window_visible(false, cx);
                        hide_main_window();
                        false
                    }
                })
                .unwrap_or(true)
        });

        // Foreground executor bridge: wakes immediately whenever Tray, SingleInstance, IPC, or Updater signals.
        cx.spawn_in(window, async move |this, cx| {
            while wake_rx.recv().await.is_ok() {
                let _ = this.update_in(cx, |root, window, cx| {
                    root.process_background_events(window, cx);
                });
            }
        })
        .detach();

        Self {
            ipc,
            active_view: NavView::Home,
            prev_nav_idx: 0,
            nav_anim_gen: 0,
            hero_anim_gen: 0,
            unlock_reveal_gen: 0,
            prev_subtab_idx: 0,
            subtab_anim_gen: 0,
            unlock_modal_anim_gen: 0,
            was_locked: false,
            timer_baseline_secs: HashMap::new(),
            service_status: None,
            service_error: None,
            toasts: Vec::new(),
            prefs,
            discovered_apps: Vec::new(),
            discovered_exes_lower: HashSet::new(),
            cached_filtered_app_indices: Vec::new(),
            apps_scroll_handle: UniformListScrollHandle::new(),
            installed_browsers: Vec::new(),
            cached_uninstalled_browsers,
            startup_rx: Some(startup_rx),
            startup_scanning: true,
            apps_rescan_rx: None,
            apps_scanning: false,
            cached_active_block_indices: Vec::new(),
            cached_inactive_block_indices: Vec::new(),
            cached_filtered_inactive_indices: Vec::new(),
            cached_has_inactive_browser_profile: false,
            cached_has_schedule_block: false,
            cached_block_split_at: None,
            selected_block_id: None,
            editor: None,
            channel_titles,
            apps_running_only: false,
            yt_resolving: false,
            profile_search_input,
            quick_mins_input,
            ql_until_date_input,
            ql_until_time_input,
            quick_sites_input,
            quick_random_slider,
            ql_cooldown_val_input,
            active_extend_inputs: HashMap::new(),
            editor_name_input,
            app_search_input,
            custom_exe_input,
            custom_title_input,
            custom_exempt_input,
            website_input,
            yt_input,
            ed_timer_hours_input,
            ed_timer_mins_input,
            ed_until_date_input,
            ed_until_time_input,
            ed_allowance_mins_input,
            ed_routine_work_input,
            ed_routine_break_input,
            ed_routine_cycles_input,
            ed_passcode_input,
            ed_passcode_confirm_input,
            ed_cooldown_val_input,
            ed_random_chars_slider,
            sched_edit_start_input,
            sched_edit_end_input,
            unlock_random_input,
            unlock_passcode_input,
            random_paste_flagged: false,
            quick_name: ql.name,
            quick_mins: ql.mins,
            quick_until_mode: ql.until_mode,
            quick_until_date_str,
            quick_until_time_str,
            quick_block_shorts: ql.block_shorts,
            quick_block_home: ql.block_home,
            quick_block_taskmgr: ql.block_taskmgr,
            quick_block_pip: ql.block_pip,
            quick_blocked_sites: ql.blocked_sites_text,
            quick_unlock_kind: ql.unlock_kind,
            quick_random_chars: ql.random_chars,
            quick_cooldown_secs: cooldown_to_secs(ql_cd_val, ql_cd_unit),
            quick_cooldown_unit: ql_cd_unit,
            calendar_popover: None,
            date_picker_bounds: make_bounds_cells(),
            suppress_date_change: false,
            schedule_modal: None,
            schedule_grid_bounds: make_grid_bounds_cell(),
            unlock_modal: None,
            tray,
            _single_instance: single_instance,
            allow_exit: false,
            window_visible: initial_visible,
            settings_open: false,
            settings_anim_gen: 0,
            activity_log: Vec::new(),
            cached_kills_count: 0,
            cached_windows_count: 0,
            cached_filtered_activity_count: 0,
            cached_activity_bursts: Vec::new(),
            activity_display_limit: 50,
            activity_error: None,
            activity_filter: ActivityFilter::All,
            activity_search_input,
            expanded_bursts: HashSet::new(),
            tester_open: false,
            tester_anim_gen: 0,
            setup_open: false,
            setup_anim_gen: 0,
            uninstalled_open: false,
            uninstalled_anim_gen: 0,
            toast_next_id: 1,
            dry_run_target_id: String::new(),
            dry_run_profile_name: None,
            dry_run_scan_meta: None,
            dry_run_results: None,
            dry_run_show_all: false,
            diagnostics,
            update_check_rx: Some(update_rx),
            update_checking: true,
            available_update: None,
            update_modal: None,
            update_status_msg: None,
            update_install_rx: None,
            update_installing: false,
            update_install_error: None,
            yt_rx: None,
            wake_tx,
            focus_handle,
            toast_prune_task: None,
            unlock_timer_task: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn blocks(&self) -> &[BlockProfile] {
        self.service_status
            .as_ref()
            .map(|s| s.blocks.as_slice())
            .unwrap_or(&[])
    }

    pub fn find_existing_block(&self, id: &str) -> Option<&BlockProfile> {
        self.blocks().iter().find(|b| b.id == id)
    }

    pub fn has_verified_browser_heartbeat(&self) -> bool {
        self.service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.iter().any(|h| h.verified))
            .unwrap_or(false)
    }

    fn nav_index(view: NavView) -> usize {
        match view {
            NavView::Home => 0,
            NavView::Blocks => 1,
            NavView::Activity => 2,
            NavView::Browsers => 3,
        }
    }

    pub fn switch_view(&mut self, next: NavView, cx: &mut Context<Self>) {
        if self.active_view != next {
            self.calendar_popover = None;
            self.prev_nav_idx = Self::nav_index(self.active_view);
            self.active_view = next;
            self.nav_anim_gen = self.nav_anim_gen.wrapping_add(1);
            if next == NavView::Activity {
                self.ipc.send(IpcCommand::FetchActivityLog(150));
                self.refresh_diagnostics();
            } else if next == NavView::Browsers {
                self.refresh_diagnostics();
            }
            cx.notify();
        }
    }

    pub fn refresh_diagnostics(&mut self) {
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

    pub fn start_apps_rescan(&mut self) {
        if self.apps_scanning {
            return;
        }
        self.apps_scanning = true;
        let wake_tx = self.wake_tx.clone();
        let wake: WakeupFn = Arc::new(move || {
            let _ = wake_tx.try_send(());
        });
        self.apps_rescan_rx = Some(spawn_apps_rescan(wake));
    }

    pub fn rebuild_app_cache(&mut self, cx: &App) {
        let q = self
            .app_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        self.cached_filtered_app_indices.clear();
        for (idx, app) in self.discovered_apps.iter().enumerate() {
            let is_running = app.source.contains("Running");
            if self.apps_running_only && !is_running {
                continue;
            }
            if !q.is_empty()
                && !app.display_name.to_ascii_lowercase().contains(&q)
                && !app.exe.to_ascii_lowercase().contains(&q)
            {
                continue;
            }
            self.cached_filtered_app_indices.push(idx);
        }
    }

    fn set_discovered_apps(&mut self, apps: Vec<DiscoveredApp>, cx: &App) {
        self.discovered_exes_lower = apps
            .iter()
            .map(|a| a.exe.to_ascii_lowercase())
            .collect();
        self.discovered_apps = apps;
        self.rebuild_app_cache(cx);
    }

    pub fn rebuild_browser_cache(&mut self) {
        let installed_exes: HashSet<String> = self
            .installed_browsers
            .iter()
            .map(|b| b.exe.to_ascii_lowercase())
            .collect();
        self.cached_uninstalled_browsers = all_supported_browsers()
            .into_iter()
            .filter(|b| !installed_exes.contains(&b.exe.to_ascii_lowercase()))
            .collect();
    }

    pub fn rebuild_block_caches(&mut self, cx: &App) {
        let now = Utc::now();
        let q = self
            .profile_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        self.cached_active_block_indices.clear();
        self.cached_inactive_block_indices.clear();
        self.cached_filtered_inactive_indices.clear();
        self.cached_has_inactive_browser_profile = false;
        self.cached_has_schedule_block = false;

        if let Some(st) = &self.service_status {
            for (idx, b) in st.blocks.iter().enumerate() {
                if matches!(b.lock_type, LockType::Schedule { .. }) {
                    self.cached_has_schedule_block = true;
                }
                if b.is_locked_at(now) || b.is_actively_blocking(now) {
                    self.cached_active_block_indices.push(idx);
                } else {
                    self.cached_inactive_block_indices.push(idx);
                    if b.rule.youtube.is_some()
                        || b.rule.websites.is_some()
                        || b.rule.block_pip
                        || !b.rule.allowed_browsers.is_empty()
                    {
                        self.cached_has_inactive_browser_profile = true;
                    }
                    if q.is_empty()
                        || b.name.to_ascii_lowercase().contains(&q)
                        || b.id.to_ascii_lowercase().contains(&q)
                    {
                        self.cached_filtered_inactive_indices.push(idx);
                    }
                }
            }
        }
        self.cached_block_split_at = Some(Instant::now());
    }

    pub fn rebuild_activity_cache(&mut self, cx: &App) {
        let search_q = self
            .activity_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let mut kills = 0usize;
        let mut windows = 0usize;
        let mut filtered_indices = Vec::new();

        for (idx, e) in self.activity_log.iter().enumerate() {
            if e.action.eq_ignore_ascii_case("kill") {
                kills += 1;
            } else if e.action.eq_ignore_ascii_case("close_window") {
                windows += 1;
            }

            let matches_filter = match self.activity_filter {
                ActivityFilter::All => true,
                ActivityFilter::Kills => e.action.eq_ignore_ascii_case("kill"),
                ActivityFilter::Windows => e.action.eq_ignore_ascii_case("close_window"),
            };
            if !matches_filter {
                continue;
            }

            if !search_q.is_empty() {
                let app = friendly_app_name(&e.exe).to_ascii_lowercase();
                let reason = friendly_reason(&e.reason).to_ascii_lowercase();
                let title = e.title.as_deref().unwrap_or("").to_ascii_lowercase();
                if !e.exe.to_ascii_lowercase().contains(&search_q)
                    && !app.contains(&search_q)
                    && !reason.contains(&search_q)
                    && !title.contains(&search_q)
                    && !e.cmdline.to_ascii_lowercase().contains(&search_q)
                {
                    continue;
                }
            }

            filtered_indices.push(idx);
        }

        self.cached_kills_count = kills;
        self.cached_windows_count = windows;
        self.cached_filtered_activity_count = filtered_indices.len();
        self.cached_activity_bursts =
            group_activity_burst_indices(&self.activity_log, &filtered_indices, 90);
        let valid_keys: HashSet<&str> = self
            .cached_activity_bursts
            .iter()
            .map(|g| g.key.as_str())
            .collect();
        self.expanded_bursts
            .retain(|k| valid_keys.contains(k.as_str()));
        self.activity_display_limit = 50;
    }

    pub fn set_window_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.window_visible == visible {
            return;
        }
        self.window_visible = visible;
        self.ipc.set_visible(visible);
        if visible {
            if !self.toasts.is_empty() {
                self.schedule_toast_prune(cx);
            }
            cx.notify();
        }
    }

    fn schedule_toast_prune(&mut self, cx: &mut Context<Self>) {
        if self.toasts.is_empty() {
            self.toast_prune_task = None;
            return;
        }
        if self.toast_prune_task.is_some() {
            return;
        }
        self.toast_prune_task = Some(cx.spawn(async move |this, cx| loop {
            let next_wait = this
                .update(cx, |root, _| {
                    root.toasts
                        .iter()
                        .map(|t| Duration::from_secs(5).saturating_sub(t.created_at.elapsed()))
                        .min()
                })
                .ok()
                .flatten();
            let Some(wait) = next_wait else {
                break;
            };
            if !wait.is_zero() {
                cx.background_executor()
                    .timer(wait + Duration::from_millis(25))
                    .await;
            }
            let keep_going = this
                .update(cx, |root, cx| {
                    let prev = root.toasts.len();
                    root.toasts
                        .retain(|t| t.created_at.elapsed() < Duration::from_secs(5));
                    if root.toasts.len() != prev && root.window_visible {
                        cx.notify();
                    }
                    if root.toasts.is_empty() {
                        root.toast_prune_task = None;
                        false
                    } else {
                        true
                    }
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        }));
    }

    pub fn push_toast(
        &mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let id = self.toast_next_id;
        self.toast_next_id = self.toast_next_id.wrapping_add(1).max(1);
        self.toasts.push(ToastItem {
            id,
            title: title.into(),
            message: message.into(),
            is_error,
            created_at: Instant::now(),
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
        self.schedule_toast_prune(cx);
    }

    pub fn trigger_update_check(&mut self) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_status_msg = Some("Checking GitHub releases...".to_string());
        let wake_tx = self.wake_tx.clone();
        let wake = Arc::new(move || {
            let _ = wake_tx.try_send(());
        });
        self.update_check_rx = Some(updater::spawn_update_check(wake));
    }

    pub fn save_quick_lock_prefs(&mut self) {
        self.prefs.quick_lock.name = self.quick_name.clone();
        self.prefs.quick_lock.mins = self.quick_mins;
        self.prefs.quick_lock.until_mode = self.quick_until_mode;
        self.prefs.quick_lock.until_date_str = self.quick_until_date_str.clone();
        self.prefs.quick_lock.until_time_str = self.quick_until_time_str.clone();
        self.prefs.quick_lock.block_shorts = self.quick_block_shorts;
        self.prefs.quick_lock.block_home = self.quick_block_home;
        self.prefs.quick_lock.block_taskmgr = self.quick_block_taskmgr;
        self.prefs.quick_lock.block_pip = self.quick_block_pip;
        self.prefs.quick_lock.blocked_sites_text = self.quick_blocked_sites.clone();
        self.prefs.quick_lock.unlock_kind = self.quick_unlock_kind;
        self.prefs.quick_lock.random_chars = self.quick_random_chars;
        self.prefs.quick_lock.cooldown_secs = self.quick_cooldown_secs;
        self.prefs.quick_lock.cooldown_unit = self.quick_cooldown_unit;
        self.prefs.save();
    }

    pub fn trigger_dry_run(&mut self, profile: &BlockProfile) {
        self.dry_run_profile_name = Some(profile.name.clone());
        self.dry_run_show_all = false;
        match run_local_dry_run(profile) {
            Ok((proc_count, win_count, rows)) => {
                self.dry_run_scan_meta = Some((proc_count, win_count));
                self.dry_run_results = Some(Ok(rows));
            }
            Err(e) => {
                self.dry_run_scan_meta = None;
                self.dry_run_results = Some(Err(e));
            }
        }
    }

    pub fn open_unlock_modal(&mut self, block: &BlockProfile, cx: &mut Context<Self>) {
        self.calendar_popover = None;
        if matches!(block.unlock_method, UnlockMethod::Unbreakable) {
            self.push_toast(
                "Action Blocked",
                "Unbreakable blocks cannot be unlocked early.",
                true,
                cx,
            );
            cx.notify();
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
                self.unlock_modal_anim_gen = self.unlock_modal_anim_gen.wrapping_add(1);
                self.sync_unlock_timer(cx);
            }
            _ => {
                self.unlock_modal = Some(UnlockModalState::Loading {
                    block_name: block.name.clone(),
                });
                self.unlock_modal_anim_gen = self.unlock_modal_anim_gen.wrapping_add(1);
                self.sync_unlock_timer(cx);
                self.ipc
                    .send(IpcCommand::RequestUnlockChallenge(block.id.clone()));
            }
        }
        cx.notify();
    }

    pub fn apply_service_status(
        &mut self,
        st: ServiceStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Utc::now();
        let now_locked = st.locked || st.fail_closed_tamper;
        if now_locked && !self.was_locked {
            self.hero_anim_gen = self.hero_anim_gen.wrapping_add(1);
        }
        self.was_locked = now_locked;

        // Track initial timer durations for smooth hero progress bars & ensure custom extend inputs exist.
        let mut active_ids = Vec::new();
        for b in &st.blocks {
            if b.is_locked_at(now) || b.is_actively_blocking(now) {
                active_ids.push(b.id.clone());
                if let shared::schema::LockType::Timer {
                    remaining_monotonic_secs,
                } = b.lock_type
                {
                    let entry = self
                        .timer_baseline_secs
                        .entry(b.id.clone())
                        .or_insert(remaining_monotonic_secs.max(1));
                    if remaining_monotonic_secs > *entry {
                        *entry = remaining_monotonic_secs;
                    }
                }
                if !self.active_extend_inputs.contains_key(&b.id) {
                    let inp = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("min")
                            .default_value("30")
                    });
                    self.active_extend_inputs.insert(b.id.clone(), inp);
                }
            }
        }
        self.timer_baseline_secs
            .retain(|id, _| active_ids.contains(id));
        self.active_extend_inputs
            .retain(|id, _| active_ids.contains(id));

        if let Some(prev) = self.service_status.as_ref() {
            let alerts = detect_lock_transitions(prev, &st, now);
            for alert in alerts {
                self.push_toast(alert.title.clone(), alert.body.clone(), false, cx);
                if self.prefs.notify_phase_and_expiry {
                    self.tray.show_balloon(&alert.title, &alert.body);
                    if self.prefs.sound_alerts {
                        play_alert_chime();
                    }
                }
            }
        }

        let prev_snapshot = self.editor.as_ref().map(|e| {
            (
                e.profile.id.clone(),
                e.until_date_str.clone(),
                e.until_time_str.clone(),
                e.timer_hours,
                e.timer_mins,
            )
        });
        self.service_status = Some(st);
        let blocks: &[BlockProfile] = self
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
        if let Some(ed) = self.editor.as_ref().cloned() {
            match prev_snapshot {
                None => self.sync_editor_inputs(&ed, window, cx),
                Some((prev_id, prev_d, prev_t, prev_th, prev_tm)) => {
                    if prev_id != ed.profile.id {
                        self.sync_editor_inputs(&ed, window, cx);
                    } else {
                        if prev_d != ed.until_date_str {
                            self.set_input_value_suppressed(
                                &self.ed_until_date_input.clone(),
                                ed.until_date_str.clone(),
                                window,
                                cx,
                            );
                        }
                        if prev_t != ed.until_time_str {
                            self.set_input_value_suppressed(
                                &self.ed_until_time_input.clone(),
                                ed.until_time_str.clone(),
                                window,
                                cx,
                            );
                        }
                        if prev_th != ed.timer_hours {
                            self.ed_timer_hours_input.update(cx, |s, cx| {
                                s.set_value(ed.timer_hours.to_string(), window, cx)
                            });
                        }
                        if prev_tm != ed.timer_mins {
                            self.ed_timer_mins_input.update(cx, |s, cx| {
                                s.set_value(ed.timer_mins.to_string(), window, cx)
                            });
                        }
                    }
                }
            }
        }
        self.rebuild_block_caches(cx);
    }

    fn process_background_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut needs_repaint = false;

        for action in self.tray.drain_actions() {
            needs_repaint = true;
            match action {
                TrayAction::ShowWindow => {
                    self.set_window_visible(true, cx);
                    wake_main_window(true);
                    window.activate_window();
                    window.refresh();
                }
                TrayAction::QuickStatus => {
                    self.set_window_visible(true, cx);
                    self.switch_view(NavView::Home, cx);
                    wake_main_window(true);
                    window.activate_window();
                    window.refresh();
                }
                TrayAction::QuickLockMins(mins) => {
                    self.quick_mins = mins;
                    self.quick_mins_input.update(cx, |s, cx| {
                        s.set_value(mins.to_string(), window, cx);
                    });
                    self.arm_quick_lock(Some(mins), cx);
                }
                TrayAction::QuitApp => {
                    self.allow_exit = true;
                    self.tray.shutdown();
                    cx.quit();
                    return;
                }
            }
        }

        for ev in self.ipc.drain_events() {
            match ev {
                IpcEvent::Status(Ok(st)) => {
                    if self.service_error.is_some() || self.service_status.as_ref() != Some(&st) {
                        self.service_error = None;
                        self.apply_service_status(st, window, cx);
                        needs_repaint = true;
                    }
                }
                IpcEvent::Status(Err(err)) => {
                    if self.service_error.as_ref() != Some(&err) {
                        self.service_error = Some(err);
                        needs_repaint = true;
                    }
                }
                IpcEvent::ActivityLog(Ok(entries)) => {
                    self.activity_error = None;
                    if self.activity_log != entries {
                        self.activity_log = entries;
                        self.rebuild_activity_cache(cx);
                        needs_repaint = true;
                    }
                }
                IpcEvent::ActivityLog(Err(err)) => {
                    self.activity_error = Some(err);
                    needs_repaint = true;
                }
                IpcEvent::CommandResult(Ok((msg, st))) => {
                    self.service_error = None;
                    self.push_toast("Saved", msg, false, cx);
                    if let Some(ed) = &mut self.editor {
                        if let Some(updated) = st.blocks.iter().find(|b| b.id == ed.profile.id) {
                            ed.is_new = false;
                            ed.live_baseline = Some(updated.clone());
                        }
                    }
                    self.apply_service_status(st, window, cx);
                    needs_repaint = true;
                }
                IpcEvent::CommandResult(Err(err)) => {
                    self.push_toast("Action Blocked", err, true, cx);
                    needs_repaint = true;
                }
                IpcEvent::UnlockChallenge { block_id, result } => {
                    self.handle_unlock_challenge_event(&block_id, result, window, cx);
                    needs_repaint = true;
                }
                IpcEvent::UnlockSubmitted { block_id, result } => {
                    self.handle_unlock_submitted_event(&block_id, result, window, cx);
                    needs_repaint = true;
                }
            }
        }

        if let Some(rx) = &self.startup_rx {
            if let Ok(scan) = rx.try_recv() {
                self.startup_rx = None;
                self.startup_scanning = false;
                self.diagnostics = scan.diagnostics;
                self.installed_browsers = scan.installed_browsers;
                self.rebuild_browser_cache();
                self.set_discovered_apps(scan.discovered_apps, cx);
                needs_repaint = true;
            }
        }

        if let Some(rx) = &self.apps_rescan_rx {
            if let Ok(apps) = rx.try_recv() {
                self.apps_rescan_rx = None;
                self.apps_scanning = false;
                self.set_discovered_apps(apps, cx);
                needs_repaint = true;
            }
        }

        if self.cached_has_schedule_block
            && self.window_visible
            && self
                .cached_block_split_at
                .map(|t| t.elapsed() >= Duration::from_secs(1))
                .unwrap_or(true)
        {
            self.rebuild_block_caches(cx);
            needs_repaint = true;
        }

        if let Some(rx) = &self.update_check_rx {
            if let Ok(res) = rx.try_recv() {
                needs_repaint = true;
                self.update_check_rx = None;
                self.update_checking = false;
                match res {
                    UpdateCheckResult::UpdateAvailable(info) => {
                        let skipped = self.prefs.skipped_version.as_deref()
                            == Some(info.version.as_str());
                        self.update_status_msg = Some(format!(
                            "Update available: v{}",
                            info.version
                        ));
                        if !skipped || self.settings_open {
                            self.available_update = Some(info);
                        }
                    }
                    UpdateCheckResult::UpToDate { latest } => {
                        self.update_status_msg =
                            Some(format!("Up to date (latest: v{latest})."));
                    }
                    UpdateCheckResult::NoReleasesYet => {
                        self.update_status_msg = Some("No published releases found.".to_string());
                    }
                    UpdateCheckResult::Error(e) => {
                        self.update_status_msg = Some(format!("Update check failed: {e}"));
                    }
                }
            }
        }

        let prev_toast_count = self.toasts.len();
        self.toasts
            .retain(|t| t.created_at.elapsed() < Duration::from_secs(5));
        if self.toasts.is_empty() {
            self.toast_prune_task = None;
        }
        if self.toasts.len() != prev_toast_count {
            needs_repaint = true;
        }

        if let Some(rx) = &self.update_install_rx {
            if let Ok(res) = rx.try_recv() {
                needs_repaint = true;
                self.update_install_rx = None;
                self.update_installing = false;
                match res {
                    InstallResult::LaunchedInstaller => {
                        self.allow_exit = true;
                        self.tray.shutdown();
                        cx.quit();
                        return;
                    }
                    InstallResult::Error(err) => {
                        self.update_install_error = Some(err);
                    }
                }
            }
        }

        if let Some(rx) = &self.yt_rx {
            if let Ok(res) = rx.try_recv() {
                needs_repaint = true;
                self.yt_rx = None;
                self.yt_resolving = false;
                match res {
                    Ok(resolved) => {
                        self.channel_titles
                            .insert(resolved.channel_id.clone(), resolved.title.clone());
                        cap_channel_titles(&mut self.channel_titles, Some(&resolved.channel_id));
                        self.prefs.channel_titles = self.channel_titles.clone();
                        self.prefs.save();
                        if let Some(ed) = &mut self.editor {
                            let yt = ed
                                .profile
                                .rule
                                .youtube
                                .get_or_insert_with(default_yt_rule);
                            if !yt.channel_ids.iter().any(|c| c == &resolved.channel_id) {
                                yt.channel_ids.push(resolved.channel_id.clone());
                            }
                        }
                        self.yt_input
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        self.push_toast(
                            "Channel Added",
                            format!("{} ({})", resolved.title, resolved.channel_id),
                            false,
                            cx,
                        );
                    }
                    Err(err) => {
                        self.push_toast("YouTube Resolve Error", err, true, cx);
                    }
                }
            }
        }

        self.update_tray_tooltip();

        if needs_repaint && self.window_visible {
            cx.notify();
        }
    }

    fn update_tray_tooltip(&mut self) {
        let tip = if self.service_error.is_some() {
            "Deadbolt — Service Offline".to_string()
        } else if let Some(st) = &self.service_status {
            if st.locked || st.fail_closed_tamper {
                let rem = st.effective_rule.remaining_monotonic_secs;
                if rem > 0 {
                    format!("Deadbolt — LOCKED ({})", format_duration_human(rem))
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

    pub fn arm_quick_lock(
        &mut self,
        force_duration_mins: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let now = Utc::now();
        let active_ql = self
            .find_existing_block("quick-lock")
            .filter(|b| b.is_locked_at(now))
            .cloned();

        let (duration_secs, until_utc) = if let Some(mins) = force_duration_mins {
            (mins.max(1) * 60, None)
        } else {
            let until_mode = match active_ql.as_ref().map(|b| &b.lock_type) {
                Some(LockType::UntilDate { .. }) => true,
                Some(_) => false,
                None => self.quick_until_mode,
            };
            if until_mode {
                let min_until = active_ql.as_ref().and_then(|b| match b.lock_type {
                    LockType::UntilDate { lock_end_utc } => Some(lock_end_utc),
                    _ => None,
                });
                match eval_until_preview(
                    &self.quick_until_date_str,
                    &self.quick_until_time_str,
                    now,
                    min_until,
                ) {
                    Ok((target, _)) => (0, Some(target)),
                    Err(err) => {
                        self.push_toast("Validation Error", err, true, cx);
                        return;
                    }
                }
            } else {
                (self.quick_mins.max(1) * 60, None)
            }
        };

        let block = build_quick_lock_profile(&QuickLockConfig {
            name: self.quick_name.clone(),
            mins: self.quick_mins,
            until_utc,
            block_shorts: self.quick_block_shorts,
            block_home: self.quick_block_home,
            block_taskmgr: self.quick_block_taskmgr,
            block_pip: self.quick_block_pip,
            blocked_sites_text: self.quick_blocked_sites.clone(),
            unlock_kind: self.quick_unlock_kind,
            random_chars: self.quick_random_chars,
            cooldown_secs: self.quick_cooldown_secs,
        });
        let domains = block
            .rule
            .websites
            .as_ref()
            .map(|w| w.domains.clone())
            .unwrap_or_default();
        self.selected_block_id = Some(block.id.clone());
        self.calendar_popover = None;
        self.save_quick_lock_prefs();
        self.ipc.send(IpcCommand::StartQuickLock {
            duration_secs,
            until_utc,
            name: Some(block.name),
            domains,
            block_shorts: Some(self.quick_block_shorts),
            block_home_feed: Some(self.quick_block_home),
            block_pip: self.quick_block_pip,
            unlock_method: Some(block.unlock_method),
            block_taskmgr: Some(self.quick_block_taskmgr),
        });
    }

    fn handle_global_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" {
            if self.calendar_popover.is_some() {
                self.calendar_popover = None;
                cx.notify();
                return;
            }
            if self.schedule_modal.is_some() {
                self.schedule_modal = None;
                self.focus_handle.focus(window, cx);
                cx.notify();
                return;
            }
            if self.update_modal.is_some() {
                if !self.update_installing {
                    self.update_modal = None;
                    self.focus_handle.focus(window, cx);
                    cx.notify();
                }
                return;
            }
            if self.unlock_modal.is_some() {
                self.close_unlock_modal(cx);
                self.focus_handle.focus(window, cx);
                cx.notify();
                return;
            }
            if self.settings_open {
                self.settings_open = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                return;
            }
        }
        if matches!(event.keystroke.key.as_str(), "delete" | "backspace")
            && self
                .schedule_modal
                .as_ref()
                .is_some_and(|m| m.grid.selected.is_some())
        {
            let start_focused = self
                .sched_edit_start_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let end_focused = self
                .sched_edit_end_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            if !start_focused && !end_focused {
                self.delete_selected_schedule_block(window, cx);
                return;
            }
        }
        if event.keystroke.modifiers.control {
            match event.keystroke.key.as_str() {
                "=" | "+" => {
                    let next = step_zoom_up(self.prefs.zoom_factor);
                    self.prefs.zoom_factor = next;
                    self.prefs.save();
                    theme::apply_zoom(window, next);
                    cx.notify();
                }
                "-" => {
                    let next = step_zoom_down(self.prefs.zoom_factor);
                    self.prefs.zoom_factor = next;
                    self.prefs.save();
                    theme::apply_zoom(window, next);
                    cx.notify();
                }
                "0" => {
                    self.prefs.zoom_factor = 1.0;
                    self.prefs.save();
                    theme::apply_zoom(window, 1.0);
                    cx.notify();
                }
                _ => {}
            }
        }
    }

    fn render_titlebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_w: f32 = window.viewport_size().width.into();
        let compact = viewport_w < 860.0;
        let tab_width = if compact { 72.0 } else { NAV_TAB_WIDTH };
        let tab_gap = if compact { 2.0 } else { NAV_TAB_GAP };
        let curr_idx = Self::nav_index(self.active_view);
        let stride = tab_width + tab_gap;
        let prev_x = self.prev_nav_idx as f32 * stride;
        let curr_x = curr_idx as f32 * stride;
        let anim_id = ElementId::Name(format!("nav-slider-{}", self.nav_anim_gen).into());

        let (status_label, status_color, status_pulse) = if self.service_error.is_some() {
            ("Offline", theme::crimson(), self.window_visible)
        } else if self
            .service_status
            .as_ref()
            .map(|s| s.locked || s.fail_closed_tamper)
            .unwrap_or(false)
        {
            ("Locked", theme::accent(), self.window_visible)
        } else if self.service_status.is_some() {
            ("Online", theme::emerald(), false)
        } else {
            ("Connecting", theme::amber(), self.window_visible)
        };

        let nav_items = [
            (NavView::Home, "Home", "icons/house.svg"),
            (NavView::Blocks, "Blocks", "icons/layers.svg"),
            (NavView::Activity, "Activity", "icons/activity.svg"),
            (NavView::Browsers, "Browsers", "icons/globe.svg"),
        ];

        h_flex()
            .w_full()
            .h(px(48.0))
            .bg(theme::bg_canvas())
            .border_b_1()
            .border_color(theme::border_hairline())
            .pl_3()
            .items_center()
            .child(
                h_flex()
                    .items_center()
                    .when(compact, |el| el.gap_2())
                    .when(!compact, |el| el.gap_5())
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .pl_1()
                            .h(px(48.0))
                            .window_control_area(WindowControlArea::Drag)
                            .child(
                                svg()
                                    .path("icons/deadbolt-mark.svg")
                                    .size(px(20.0))
                                    .flex_shrink_0(),
                            )
                            .when(!compact, |el| {
                                el.child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui_kit::FontWeight::BOLD)
                                        .text_color(theme::text_primary())
                                        .child("DEADBOLT"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .h(px(32.0))
                            .p(px(2.0))
                            .rounded(px(8.0))
                            .bg(theme::bg_card())
                            .border_1()
                            .border_color(theme::border_hairline())
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default();
                            })
                            .child(
                                div()
                                    .absolute()
                                    .top(px(2.0))
                                    .left(px(2.0 + curr_x))
                                    .w(px(tab_width))
                                    .h(px(26.0))
                                    .rounded(px(6.0))
                                    .bg(theme::bg_control())
                                    .border_1()
                                    .border_color(theme::border_subtle())
                                    .child(
                                        div()
                                            .absolute()
                                            .bottom(px(0.0))
                                            .left(px(16.0))
                                            .right(px(16.0))
                                            .h(px(2.0))
                                            .rounded_full()
                                            .bg(theme::accent()),
                                    )
                                    .with_animation(
                                        anim_id,
                                        Animation::new(Duration::from_millis(180))
                                            .with_easing(|t| {
                                                cubic_bezier(0.2, 0.0, 0.0, 1.0)(t)
                                            }),
                                        move |this, delta| {
                                            let x = 2.0 + prev_x + (curr_x - prev_x) * delta;
                                            this.left(px(x))
                                        },
                                    ),
                            )
                            .children(nav_items.into_iter().map(|(view, label, icon_path)| {
                                let active = self.active_view == view;
                                let fg = if active {
                                    theme::text_primary()
                                } else {
                                    theme::text_secondary()
                                };
                                div()
                                    .id(ElementId::Name(format!("nav-{label}").into()))
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.0))
                                    .w(px(tab_width))
                                    .h(px(26.0))
                                    .mr(px(if view == NavView::Browsers {
                                        0.0
                                    } else {
                                        tab_gap
                                    }))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .hover(|s| {
                                        if !active {
                                            s.text_color(theme::text_primary())
                                        } else {
                                            s
                                        }
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                                        window.prevent_default();
                                    })
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        root.switch_view(view, cx);
                                    }))
                                    .child(
                                        Icon::default()
                                            .path(icon_path)
                                            .size(px(14.0))
                                            .text_color(if active {
                                                theme::accent()
                                            } else {
                                                fg
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(if active {
                                                gpui_kit::FontWeight::SEMIBOLD
                                            } else {
                                                gpui_kit::FontWeight::MEDIUM
                                            })
                                            .text_color(fg)
                                            .child(label),
                                    )
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .pr_1()
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.0))
                            .px_2p5()
                            .h(px(26.0))
                            .rounded_full()
                            .bg(theme::bg_card())
                            .border_1()
                            .border_color(theme::border_hairline())
                            .window_control_area(WindowControlArea::Drag)
                            .child({
                                let dot = div().size(px(7.0)).rounded_full().bg(status_color);
                                if status_pulse {
                                    dot.with_animation(
                                        "status-pill-pulse",
                                        Animation::new(Duration::from_millis(2000))
                                            .repeat()
                                            .with_max_fps(12.0)
                                            .with_easing(pulsating_between(0.45, 1.0)),
                                        move |this, delta| this.opacity(delta),
                                    )
                                    .into_any_element()
                                } else {
                                    dot.into_any_element()
                                }
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(theme::text_primary())
                                    .child(status_label),
                            ),
                    )
                    .when_some(self.available_update.clone(), |this, rel| {
                        this.child(
                            Button::new("titlebar-update-btn")
                                .primary()
                                .xsmall()
                                .label(format!("v{}", rel.version))
                                .on_click(cx.listener(move |root, _, _, cx| {
                                    root.update_install_error = None;
                                    root.update_modal = Some(rel.clone());
                                    cx.notify();
                                })),
                        )
                    })
                    .child({
                        let btn = Button::new("titlebar-settings-btn")
                            .small()
                            .icon(Icon::default().path("icons/settings.svg").size(px(14.0)))
                            .on_click(cx.listener(|root, _, _, cx| {
                                root.settings_open = !root.settings_open;
                                if root.settings_open {
                                    root.settings_anim_gen =
                                        root.settings_anim_gen.wrapping_add(1);
                                    root.refresh_diagnostics();
                                }
                                cx.notify();
                            }));
                        if compact {
                            btn
                        } else {
                            btn.label("Settings")
                        }
                    }),
            )
            .child(
                TitleBar::new()
                    .w(px(138.0))
                    .h(px(47.0))
                    .bg(theme::bg_canvas()),
            )
    }

    fn render_service_offline_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let err = self.service_error.as_ref()?;
        Some(
            div().px_5().pt_4().child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_2p5()
                    .rounded(px(8.0))
                    .bg(theme::with_alpha(theme::crimson(), 0.14))
                    .border_1()
                    .border_color(theme::with_alpha(theme::crimson(), 0.45))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Icon::default()
                                    .path("icons/triangle-alert.svg")
                                    .size(px(15.0))
                                    .text_color(theme::crimson()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme::crimson())
                                    .child("Service offline"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(err.clone()),
                            ),
                    )
                    .child(
                        Button::new("service-offline-retry")
                            .xsmall()
                            .label("Retry")
                            .on_click(cx.listener(|root, _, _, _| {
                                root.ipc.send(IpcCommand::Refresh);
                            })),
                    ),
            ),
        )
    }

}

impl Render for DeadboltRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.active_view {
            NavView::Home => self.render_home_view(window, cx).into_any_element(),
            NavView::Blocks => self.render_blocks_view(window, cx).into_any_element(),
            NavView::Activity => self.render_activity_view(window, cx).into_any_element(),
            NavView::Browsers => self.render_browsers_view(window, cx).into_any_element(),
        };

        div()
            .id("deadbolt-root-shell")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(theme::bg_canvas())
            .font_family(theme::font_ui())
            .text_color(theme::text_primary())
            .on_key_down(cx.listener(Self::handle_global_key_down))
            .child(
                v_flex()
                    .size_full()
                    .child(self.render_titlebar(window, cx))
                    .when_some(self.render_service_offline_banner(cx), |this, banner| {
                        this.child(banner)
                    })
                    .child(
                        div()
                            .flex_1()
                            .w_full()
                            .overflow_hidden()
                            .bg(theme::bg_canvas())
                            .child(body),
                    ),
            )
            .when_some(self.render_calendar_popover(window, cx), |this, pop| {
                this.child(pop)
            })
            .when_some(self.render_schedule_modal(window, cx), |this, modal| {
                this.child(modal)
            })
            .when_some(self.render_settings_drawer(window, cx), |this, drawer| {
                this.child(drawer)
            })
            .when_some(self.render_unlock_modal(window, cx), |this, modal| {
                this.child(modal)
            })
            .when_some(self.render_update_modal(window, cx), |this, modal| {
                this.child(modal)
            })
            .when_some(self.render_toast_stack(window, cx), |this, toasts| {
                this.child(toasts)
            })
    }
}
