mod apps;
mod schedule;
mod sidebar;
mod unlock;
mod websites;
mod youtube;

use std::sync::mpsc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex, Icon, Sizable as _};
use gpui_kit::{
    actions, div, prelude::FluentBuilder as _, px, Animation, AnimationExt as _,
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use shared::schema::{
    BlockProfile, BlockRule, LockType, UnlockMethod,
};

use crate::core::actions::{
    prepare_editor_profile_for_save, slugify_block_id, starter_template_allowance,
    starter_template_no_shorts, starter_template_study, BlockEditorState, EditorSubTab, NavView,
};
use crate::core::guards::UiImmutabilityGuards;
use crate::core::ipc_client::IpcCommand;
use crate::core::presets::{
    export_profile_to_file, import_profile_from_file,
    pick_open_json_path, pick_save_json_path,
};
use crate::core::youtube_resolve::resolve_youtube_input;
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

const SUBTAB_WIDTH: f32 = 88.0;
const SUBTAB_GAP: f32 = 4.0;
pub(crate) const LOCKED_TOOLTIP: &str = "Locked: active locks can only be made stricter";

actions!(
    deadbolt_blocks_menu,
    [
        TplNoShorts,
        TplDeepStudy,
        TplDailyAllowance,
        TplImportJson,
        MoreTestRules,
        MoreDuplicate,
        MoreExportJson,
        MoreDeleteBlock,
        AppPackLaunchers,
        AppPackChat,
        AppPackBypass,
        SitePackSocial,
        SitePackVideo,
        SitePackGaming,
        SitePackNews,
    ]
);

impl DeadboltRoot {
    pub fn sync_editor_inputs(
        &mut self,
        state: &BlockEditorState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = state.profile.name.clone();
        self.editor_name_input
            .update(cx, |s, cx| s.set_value(name, window, cx));
        let th = state.timer_hours.to_string();
        let tm = state.timer_mins.to_string();
        self.ed_timer_hours_input
            .update(cx, |s, cx| s.set_value(th, window, cx));
        self.ed_timer_mins_input
            .update(cx, |s, cx| s.set_value(tm, window, cx));
        let ud = state.until_date_str.clone();
        let ut = state.until_time_str.clone();
        self.set_input_value_suppressed(&self.ed_until_date_input.clone(), ud, window, cx);
        self.set_input_value_suppressed(&self.ed_until_time_input.clone(), ut, window, cx);
        let am = state.allowance_mins.to_string();
        self.ed_allowance_mins_input
            .update(cx, |s, cx| s.set_value(am, window, cx));
        let rw = state.routine_work_mins.to_string();
        let rb = state.routine_break_mins.to_string();
        let rc = state.routine_cycles.to_string();
        self.ed_routine_work_input
            .update(cx, |s, cx| s.set_value(rw, window, cx));
        self.ed_routine_break_input
            .update(cx, |s, cx| s.set_value(rb, window, cx));
        self.ed_routine_cycles_input
            .update(cx, |s, cx| s.set_value(rc, window, cx));
        self.ed_passcode_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.ed_passcode_confirm_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let cooldown_val_str = state.cooldown_val.to_string();
        self.ed_cooldown_val_input
            .update(cx, |s, cx| s.set_value(cooldown_val_str, window, cx));
    }

    pub fn select_editor_profile(
        &mut self,
        profile: BlockProfile,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_block_id = Some(profile.id.clone());
        self.calendar_popover = None;
        self.schedule_modal = None;
        let st = BlockEditorState::from_profile(profile, is_new, Utc::now());
        self.sync_editor_inputs(&st, window, cx);
        self.editor = Some(st);
        self.prev_subtab_idx = 0;
        cx.notify();
    }

    pub fn save_editor_profile(&mut self, arm_lock: bool, cx: &mut Context<Self>) {
        let now = Utc::now();
        let prepared = {
            let Some(ed) = self.editor.as_mut() else {
                return;
            };
            prepare_editor_profile_for_save(ed, arm_lock, now)
        };
        match prepared {
            Ok(profile) => {
                if let Some(existing) = self.find_existing_block(&profile.id) {
                    let locked = existing.is_locked_at(now);
                    if locked {
                        let valid_dates = match (&existing.lock_type, &profile.lock_type) {
                            (
                                LockType::UntilDate { lock_end_utc: old_e },
                                LockType::UntilDate { lock_end_utc: new_e },
                            ) => UiImmutabilityGuards::can_set_until_date(
                                true,
                                Some(*old_e),
                                *new_e,
                            ),
                            (
                                LockType::Schedule {
                                    lock_end_utc: old_e,
                                    ..
                                },
                                LockType::Schedule {
                                    lock_end_utc: new_e,
                                    ..
                                },
                            ) => UiImmutabilityGuards::can_set_schedule_end(true, *old_e, *new_e),
                            _ => true,
                        };
                        if !valid_dates {
                            self.push_toast(
                                "Action Blocked",
                                "Locked: cannot shorten or add an end date to an active lock.",
                                true,
                                cx,
                            );
                            cx.notify();
                            return;
                        }
                    }
                }
                self.selected_block_id = Some(profile.id.clone());
                self.ipc.send(IpcCommand::UpsertBlock(Box::new(profile)));
            }
            Err(err) => {
                self.push_toast("Validation Error", err, true, cx);
            }
        }
        cx.notify();
    }

    pub fn start_yt_resolve(&mut self, cx: &mut Context<Self>) {
        let input = self.yt_input.read(cx).value().trim().to_string();
        if input.is_empty() || self.yt_resolving {
            return;
        }
        self.yt_resolving = true;
        let (tx, rx) = mpsc::channel();
        self.yt_rx = Some(rx);
        let wake = self.wake_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(resolve_youtube_input(&input));
            let _ = wake.try_send(());
        });
        cx.notify();
    }

    fn subtab_index(tab: EditorSubTab) -> usize {
        match tab {
            EditorSubTab::Apps => 0,
            EditorSubTab::Websites => 1,
            EditorSubTab::YouTube => 2,
            EditorSubTab::ScheduleAndTimer => 3,
            EditorSubTab::Unlock => 4,
        }
    }

    fn render_blocks_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .items_center()
            .justify_between()
            .child(widgets::section_label("BLOCKS"))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("blocks-templates-btn")
                            .small()
                            .label("Templates")
                            .icon(
                                Icon::default()
                                    .path("icons/chevron-down.svg")
                                    .size(px(13.0)),
                            )
                            .dropdown_menu(|menu, _, _| {
                                menu.menu("Hard No-Shorts (YouTube)", Box::new(TplNoShorts))
                                    .menu("Deep Study (Apps + Sites)", Box::new(TplDeepStudy))
                                    .menu("Daily YouTube Cap (30m)", Box::new(TplDailyAllowance))
                                    .separator()
                                    .menu("Import JSON...", Box::new(TplImportJson))
                            }),
                    )
                    .child(
                        Button::new("blocks-new-btn")
                            .primary()
                            .small()
                            .icon(Icon::default().path("icons/plus.svg").size(px(13.0)))
                            .label("New Block")
                            .on_click(cx.listener(|root, _, window, cx| {
                                let existing_ids: Vec<String> =
                                    root.blocks().iter().map(|b| b.id.clone()).collect();
                                let name = "Focus Block".to_string();
                                let fresh = BlockProfile {
                                    id: slugify_block_id(&name, &existing_ids),
                                    name,
                                    enabled: false,
                                    rule: BlockRule::default(),
                                    lock_type: LockType::Timer {
                                        remaining_monotonic_secs: 3600,
                                    },
                                    unlock_method: UnlockMethod::RandomText { char_count: 30 },
                                };
                                root.select_editor_profile(fresh, true, window, cx);
                            })),
                    ),
            )
    }

    pub fn render_blocks_view(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let viewport_w: f32 = window.viewport_size().width.into();
        let wide = viewport_w >= 860.0;

        let master = self.render_profiles_sidebar(now, cx);
        let detail = self.render_editor_pane(now, cx);

        div()
            .id("blocks-root-view")
            .size_full()
            .on_action(cx.listener(|root, _: &TplNoShorts, window, cx| {
                let ids: Vec<String> = root.blocks().iter().map(|b| b.id.clone()).collect();
                let mut tpl = starter_template_no_shorts();
                tpl.id = slugify_block_id(&tpl.name, &ids);
                tpl.enabled = false;
                root.select_editor_profile(tpl, true, window, cx);
            }))
            .on_action(cx.listener(|root, _: &TplDeepStudy, window, cx| {
                let ids: Vec<String> = root.blocks().iter().map(|b| b.id.clone()).collect();
                let mut tpl = starter_template_study(&root.installed_browsers);
                tpl.id = slugify_block_id(&tpl.name, &ids);
                tpl.enabled = false;
                root.select_editor_profile(tpl, true, window, cx);
            }))
            .on_action(cx.listener(|root, _: &TplDailyAllowance, window, cx| {
                let ids: Vec<String> = root.blocks().iter().map(|b| b.id.clone()).collect();
                let mut tpl = starter_template_allowance();
                tpl.id = slugify_block_id(&tpl.name, &ids);
                tpl.enabled = false;
                root.select_editor_profile(tpl, true, window, cx);
            }))
            .on_action(cx.listener(|root, _: &TplImportJson, window, cx| {
                let ids: Vec<String> = root.blocks().iter().map(|b| b.id.clone()).collect();
                if let Some(path) = pick_open_json_path() {
                    match import_profile_from_file(&path) {
                        Ok(mut imported) => {
                            imported.id = slugify_block_id(&imported.name, &ids);
                            imported.enabled = false;
                            root.select_editor_profile(imported, true, window, cx);
                            root.push_toast("Imported", "Imported profile draft.", false, cx);
                        }
                        Err(e) => root.push_toast("Import Failed", e, true, cx),
                    }
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("blocks-scroll-container")
                    .size_full()
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .w_full()
                            .p_5()
                            .gap_4()
                            .child(self.render_blocks_header(cx))
                            .child(if wide {
                                h_flex()
                                    .w_full()
                                    .items_start()
                                    .gap_4()
                                    .child(div().w(px(270.0)).flex_shrink_0().child(master))
                                    .child(div().flex_1().min_w_0().child(detail))
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .w_full()
                                    .gap_4()
                                    .child(master)
                                    .child(detail)
                                    .into_any_element()
                            }),
                    ),
            )
    }

    fn render_editor_pane(&self, now: DateTime<Utc>, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ed) = self.editor.as_ref() else {
            return widgets::card()
                .p_6()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::text_muted())
                        .child("Select a block from the sidebar or click '+ New Block'."),
                )
                .into_any_element();
        };

        let existing = self.find_existing_block(&ed.profile.id);
        let locked = existing.map(|b| b.is_locked_at(now)).unwrap_or(false);
        let unsaved = ed.has_unsaved_changes();
        let title = if ed.profile.name.trim().is_empty() {
            "New Block".to_string()
        } else {
            ed.profile.name.trim().to_string()
        };

        let uses_browser = ed.profile.rule.youtube.is_some()
            || ed.profile.rule.websites.is_some()
            || ed.profile.rule.block_pip
            || !ed.profile.rule.allowed_browsers.is_empty();

        let curr_tab_idx = Self::subtab_index(ed.sub_tab);
        let stride = SUBTAB_WIDTH + SUBTAB_GAP;
        let prev_x = self.prev_subtab_idx as f32 * stride;
        let curr_x = curr_tab_idx as f32 * stride;
        let subtab_anim_id = ElementId::Name(format!("subtab-ind-{}", self.subtab_anim_gen).into());

        let can_del = UiImmutabilityGuards::can_delete_block(locked);
        let existing_id_for_del = existing.map(|b| b.id.clone());
        let existing_exists = existing.is_some();
        let unlockable_id = existing
            .filter(|ex| !matches!(ex.unlock_method, UnlockMethod::Unbreakable))
            .map(|ex| ex.id.clone());
        let active_sub_tab = ed.sub_tab;

        let subtab_content = match active_sub_tab {
            EditorSubTab::Apps => self
                .render_editor_apps_tab(locked, existing.map(|b| &b.rule), cx)
                .into_any_element(),
            EditorSubTab::Websites => self
                .render_editor_websites_tab(locked, existing.map(|b| &b.rule), cx)
                .into_any_element(),
            EditorSubTab::YouTube => self
                .render_editor_youtube_tab(locked, existing.map(|b| &b.rule), cx)
                .into_any_element(),
            EditorSubTab::ScheduleAndTimer => self
                .render_editor_schedule_tab(locked, existing, now, cx)
                .into_any_element(),
            EditorSubTab::Unlock => self
                .render_editor_unlock_tab(locked, existing, cx)
                .into_any_element(),
        };

        widgets::card()
            .id("blocks-editor-card")
            .p_5()
            .gap_4()
            .on_action(cx.listener(|root, _: &MoreTestRules, _, cx| {
                if let Some(ed) = &root.editor {
                    let p = ed.profile.clone();
                    root.dry_run_target_id = "__editor__".to_string();
                    root.trigger_dry_run(&p);
                    root.switch_view(NavView::Activity, cx);
                }
            }))
            .on_action(cx.listener(|root, _: &MoreDuplicate, window, cx| {
                if let Some(ed) = &root.editor {
                    let ids: Vec<String> = root.blocks().iter().map(|b| b.id.clone()).collect();
                    let mut dup = ed.profile.clone();
                    dup.name = format!("{} Copy", dup.name.trim());
                    dup.id = slugify_block_id(&dup.name, &ids);
                    dup.enabled = false;
                    root.select_editor_profile(dup, true, window, cx);
                }
            }))
            .on_action(cx.listener(|root, _: &MoreExportJson, _, cx| {
                if let Some(ed) = &root.editor {
                    if let Some(path) = pick_save_json_path(&ed.profile.id) {
                        match export_profile_to_file(&ed.profile, &path) {
                            Ok(()) => root.push_toast(
                                "Exported",
                                format!("Exported '{}' to {}", ed.profile.name, path.display()),
                                false,
                                cx,
                            ),
                            Err(e) => root.push_toast("Export Failed", e, true, cx),
                        }
                        cx.notify();
                    }
                }
            }))
            .on_action(cx.listener(move |root, _: &MoreDeleteBlock, _, cx| {
                if let Some(ex_id) = &existing_id_for_del {
                    let is_locked_now = root
                        .find_existing_block(ex_id)
                        .map(|b| b.is_locked_at(Utc::now()))
                        .unwrap_or(false);
                    if !is_locked_now {
                        root.ipc.send(IpcCommand::DeleteBlock(ex_id.clone()));
                        root.editor = None;
                        root.selected_block_id = None;
                        cx.notify();
                    }
                }
            }))
            // Editor Header
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                    .text_color(theme::text_primary())
                                    .child(title),
                            )
                            .when(locked, |this| {
                                this.child(widgets::status_tag("LOCKED", theme::crimson()))
                            })
                            .when(unsaved, |this| {
                                this.child(widgets::status_tag("UNSAVED", theme::amber()))
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("editor-more-btn")
                                    .small()
                                    .label("More")
                                    .icon(
                                        Icon::default()
                                            .path("icons/chevron-down.svg")
                                            .size(px(12.0)),
                                    )
                                    .dropdown_menu({
                                        move |mut menu, _, _| {
                                            menu = menu
                                                .menu("Test Rules", Box::new(MoreTestRules))
                                                .menu("Duplicate", Box::new(MoreDuplicate))
                                                .menu("Export JSON...", Box::new(MoreExportJson));
                                            if existing_exists {
                                                menu = menu.separator().menu_with_disabled(
                                                    "Delete",
                                                    Box::new(MoreDeleteBlock),
                                                    !can_del,
                                                );
                                            }
                                            menu
                                        }
                                    }),
                            )
                            .when(!locked, |this| {
                                this.child(
                                    Button::new("editor-save-btn")
                                        .small()
                                        .label("Save")
                                        .on_click(cx.listener(|root, _, _, cx| {
                                            root.save_editor_profile(false, cx);
                                        })),
                                )
                                .child(
                                    Button::new("editor-start-lock-btn")
                                        .primary()
                                        .small()
                                        .icon(Icon::default().path("icons/lock.svg").size(px(13.0)))
                                        .label("Start Lock")
                                        .on_click(cx.listener(|root, _, _, cx| {
                                            root.save_editor_profile(true, cx);
                                        })),
                                )
                            })
                            .when(locked, |this| {
                                this.child(
                                    Button::new("editor-harden-btn")
                                        .primary()
                                        .small()
                                        .label("Apply Hardening")
                                        .on_click(cx.listener(|root, _, _, cx| {
                                            root.save_editor_profile(true, cx);
                                        })),
                                )
                                .when_some(
                                    unlockable_id,
                                    |row, ex_id| {
                                        row.child(
                                            Button::new("editor-unlock-btn")
                                                .danger()
                                                .small()
                                                .icon(
                                                    Icon::default()
                                                        .path("icons/lock-open.svg")
                                                        .size(px(13.0)),
                                                )
                                                .label("Unlock")
                                                .on_click(cx.listener(move |root, _, _, cx| {
                                                    if let Some(b) =
                                                        root.find_existing_block(&ex_id).cloned()
                                                    {
                                                        root.open_unlock_modal(&b, cx);
                                                    }
                                                })),
                                        )
                                    },
                                )
                            }),
                    ),
            )
            .when(!locked && uses_browser && !self.has_verified_browser_heartbeat(), |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .rounded(px(8.0))
                        .bg(theme::with_alpha(theme::amber(), 0.10))
                        .border_1()
                        .border_color(theme::with_alpha(theme::amber(), 0.35))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::default()
                                        .path("icons/triangle-alert.svg")
                                        .size(px(14.0))
                                        .text_color(theme::amber()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::amber())
                                        .child("Browser extension not connected"),
                                ),
                        )
                        .child(
                            Button::new("editor-browsers-btn")
                                .xsmall()
                                .label("Browsers")
                                .on_click(cx.listener(|root, _, _, cx| {
                                    root.switch_view(NavView::Browsers, cx);
                                })),
                        ),
                )
            })
            // Inline Name Input
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme::text_secondary())
                            .child("Profile Name"),
                    )
                    .child(div().w(px(260.0)).child(Input::new(&self.editor_name_input).small())),
            )
            // Animated Sub-Tab Bar
            .child(
                div()
                    .relative()
                    .w_full()
                    .border_b_1()
                    .border_color(theme::border_hairline())
                    .pb_1()
                    .child(
                        h_flex()
                            .relative()
                            .items_center()
                            .child(
                                div()
                                    .absolute()
                                    .bottom(px(-4.0))
                                    .left(px(curr_x + 10.0))
                                    .w(px(SUBTAB_WIDTH - 20.0))
                                    .h(px(2.0))
                                    .rounded_full()
                                    .bg(theme::accent())
                                    .with_animation(
                                        subtab_anim_id,
                                        Animation::new(Duration::from_millis(180))
                                            .with_easing(|t| cubic_bezier(0.2, 0.0, 0.0, 1.0)(t)),
                                        move |el, d| {
                                            let x = prev_x + (curr_x - prev_x) * d + 10.0;
                                            el.left(px(x))
                                        },
                                    ),
                            )
                            .children(
                                [
                                    (EditorSubTab::Apps, "Apps"),
                                    (EditorSubTab::Websites, "Websites"),
                                    (EditorSubTab::YouTube, "YouTube"),
                                    (EditorSubTab::ScheduleAndTimer, "Schedule"),
                                    (EditorSubTab::Unlock, "Unlock"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(idx, (tab, lbl))| {
                                    let active = active_sub_tab == tab;
                                    div()
                                        .id(ElementId::Name(format!("subtab-{lbl}").into()))
                                        .w(px(SUBTAB_WIDTH))
                                        .h(px(30.0))
                                        .mr(px(if idx == 4 { 0.0 } else { SUBTAB_GAP }))
                                        .rounded(px(6.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .bg(if active {
                                            theme::bg_control()
                                        } else {
                                            gpui_kit::transparent_black()
                                        })
                                        .text_xs()
                                        .font_weight(if active {
                                            gpui_kit::FontWeight::SEMIBOLD
                                        } else {
                                            gpui_kit::FontWeight::MEDIUM
                                        })
                                        .text_color(if active {
                                            theme::text_primary()
                                        } else {
                                            theme::text_secondary()
                                        })
                                        .hover(|s| {
                                            if !active {
                                                s.bg(theme::bg_control_hover())
                                                    .text_color(theme::text_primary())
                                            } else {
                                                s
                                            }
                                        })
                                        .on_click(cx.listener(move |root, _, _, cx| {
                                            if let Some(ed) = &mut root.editor {
                                                root.prev_subtab_idx =
                                                    Self::subtab_index(ed.sub_tab);
                                                ed.sub_tab = tab;
                                                root.subtab_anim_gen =
                                                    root.subtab_anim_gen.wrapping_add(1);
                                                cx.notify();
                                            }
                                        }))
                                        .child(lbl)
                                }),
                            ),
                    ),
            )
            // Sub-Tab Body
            .child(subtab_content)
            .into_any_element()
    }

}
