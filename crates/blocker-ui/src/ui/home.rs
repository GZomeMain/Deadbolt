use std::time::Duration;

use chrono::Utc;
use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex, Icon, Sizable as _};
use gpui_kit::{
    div, ease_out_quint, prelude::FluentBuilder as _, px, Animation, AnimationExt as _, Context,
    ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use shared::protocol::BrowserHeartbeatStatus;
use shared::schema::{format_target_summary, BlockProfile, LockType, UnlockMethod};

use crate::core::actions::{
    default_duration_label, format_hms, lock_accent_tone, lock_type_badge_info,
    unlock_method_badge_info, NavView,
};
use crate::core::ipc_client::IpcCommand;
use crate::theme;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

impl DeadboltRoot {
    pub fn render_home_view(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let viewport_w: f32 = window.viewport_size().width.into();
        let wide = viewport_w >= 920.0;

        let all_blocks = self.blocks();
        let active_blocks: Vec<&BlockProfile> = self
            .cached_active_block_indices
            .iter()
            .filter_map(|&idx| all_blocks.get(idx))
            .collect();

        let left_col = v_flex()
            .gap_4()
            .when(wide, |this| this.flex_1().min_w_0())
            .when(!wide, |this| this.w_full())
            .child(self.render_hero_banner(&active_blocks, now, cx))
            .child(self.render_saved_blocks_card(active_blocks.is_empty(), now, cx));

        let right_col = v_flex()
            .gap_4()
            .when(wide, |this| this.w(px(340.0)).flex_shrink_0())
            .when(!wide, |this| this.w_full())
            .child(self.render_quick_lock_card(&active_blocks, cx))
            .child(self.render_system_status_card(cx));

        div()
            .id("home-scroll-container")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .w_full()
                    .p_5()
                    .gap_4()
                    .child(if wide {
                        h_flex()
                            .w_full()
                            .items_start()
                            .gap_4()
                            .child(left_col)
                            .child(right_col)
                            .into_any_element()
                    } else {
                        v_flex()
                            .w_full()
                            .gap_4()
                            .child(left_col)
                            .child(right_col)
                            .into_any_element()
                    }),
            )
    }

    fn render_hero_banner(
        &self,
        active_blocks: &[&BlockProfile],
        now: chrono::DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if active_blocks.is_empty() {
            return widgets::card()
                .px_4()
                .py_3p5()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2p5()
                                .child(
                                    div()
                                        .size(px(28.0))
                                        .rounded(px(7.0))
                                        .bg(theme::bg_control())
                                        .border_1()
                                        .border_color(theme::border_subtle())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::default()
                                                .path("icons/shield-check.svg")
                                                .size(px(15.0))
                                                .text_color(theme::emerald()),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                .text_color(theme::text_primary())
                                                .child("No active locks"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child("Arm a saved profile or start a Quick Lock to enforce rules."),
                                        ),
                                ),
                        )
                        .child(widgets::status_tag("IDLE", theme::text_muted())),
                )
                .into_any_element();
        }

        let rem = self
            .service_status
            .as_ref()
            .map(|s| s.effective_rule.remaining_monotonic_secs)
            .unwrap_or(0);
        let has_unbreakable = active_blocks
            .iter()
            .any(|b| matches!(b.unlock_method, UnlockMethod::Unbreakable));
        let hero_accent = if has_unbreakable {
            theme::crimson()
        } else {
            theme::accent()
        };

        let hero_frac = active_blocks
            .iter()
            .filter_map(|b| match &b.lock_type {
                LockType::Allowance {
                    daily_budget_secs,
                    used_today_secs,
                    ..
                } => Some(
                    (*used_today_secs as f32 / (*daily_budget_secs).max(1) as f32).clamp(0.0, 1.0),
                ),
                LockType::Routine {
                    work_secs,
                    break_secs,
                    in_break,
                    phase_remaining_secs,
                    ..
                } => {
                    let tot = if *in_break { *break_secs } else { *work_secs }.max(1);
                    Some((1.0 - (*phase_remaining_secs as f32 / tot as f32)).clamp(0.0, 1.0))
                }
                LockType::Timer {
                    remaining_monotonic_secs,
                } => {
                    let base = self
                        .timer_baseline_secs
                        .get(&b.id)
                        .copied()
                        .unwrap_or(*remaining_monotonic_secs)
                        .max(1);
                    Some((*remaining_monotonic_secs as f32 / base as f32).clamp(0.0, 1.0))
                }
                LockType::UntilDate { .. } | LockType::Schedule { .. } => None,
            })
            .next()
            .unwrap_or(1.0);

        let restrictions_summary = if active_blocks.len() == 1 {
            format_target_summary(&active_blocks[0].rule)
        } else {
            self.service_status
                .as_ref()
                .map(|s| {
                    let mut parts = Vec::new();
                    if !s.effective_rule.blocked_exes.is_empty() {
                        parts.push(format!("{} apps", s.effective_rule.blocked_exes.len()));
                    }
                    if let Some(web) = &s.effective_rule.websites {
                        parts.push(format!("{} sites", web.domains.len()));
                    }
                    if s.effective_rule.youtube.is_some() {
                        parts.push("YouTube".to_string());
                    }
                    if parts.is_empty() {
                        format!("{} active locks", active_blocks.len())
                    } else {
                        parts.join(" · ")
                    }
                })
                .unwrap_or_else(|| format!("{} active locks", active_blocks.len()))
        };

        let expand_id = ElementId::Name(format!("hero-expand-{}", self.hero_anim_gen).into());

        widgets::card()
            .p_5()
            .gap_3()
            .border_color(theme::with_alpha(hero_accent, 0.45))
            .with_animation(
                expand_id,
                Animation::new(Duration::from_millis(200))
                    .with_easing(|t| cubic_bezier(0.16, 1.0, 0.3, 1.0)(t)),
                move |this, delta| this.opacity(0.65 + 0.35 * delta),
            )
            // Top bar: lock label + pulsing status badge
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(widgets::pulse_dot(
                                "hero-pulse-dot",
                                hero_accent,
                                self.window_visible,
                            ))
                            .child(widgets::section_label(if has_unbreakable {
                                "UNBREAKABLE LOCK ENFORCING"
                            } else {
                                "ACTIVE LOCK ENFORCING"
                            })),
                    )
                    .child(widgets::status_tag(
                        if has_unbreakable {
                            "UNBREAKABLE"
                        } else {
                            "LOCKED"
                        },
                        hero_accent,
                    )),
            )
            // Countdown & restrictions
            .child(
                h_flex()
                    .w_full()
                    .items_end()
                    .justify_between()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .font_family(theme::font_mono())
                                    .text_size(px(36.0))
                                    .line_height(px(40.0))
                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                    .text_color(theme::text_primary())
                                    .child(if rem > 0 {
                                        format_hms(rem)
                                    } else {
                                        "ACTIVE".to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(restrictions_summary),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme::font_mono())
                            .text_color(theme::text_muted())
                            .child(if active_blocks.len() == 1 {
                                active_blocks[0].name.clone()
                            } else {
                                format!("{} active blocks", active_blocks.len())
                            }),
                    ),
            )
            // Progress bar
            .child(
                Progress::new("hero-lock-progress")
                    .value(hero_frac * 100.0)
                    .color(hero_accent)
                    .h(px(6.0)),
            )
            // Individual active lock rows (legal actions only: Extend & Unlock)
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .pt_1()
                    .children(active_blocks.iter().copied().map(|block| {
                        let accent = theme::tone_hsla(lock_accent_tone(block, now));
                        let (lt_label, lt_tone) = lock_type_badge_info(&block.lock_type, now);
                        let (um_label, um_tone) = unlock_method_badge_info(&block.unlock_method);
                        let is_allowance = matches!(block.lock_type, LockType::Allowance { .. });
                        let is_unbreakable =
                            matches!(block.unlock_method, UnlockMethod::Unbreakable);
                        let block_id_15 = block.id.clone();
                        let block_id_60 = block.id.clone();
                        let block_id_custom = block.id.clone();
                        let block_id_unlock = block.id.clone();
                        let custom_input = self.active_extend_inputs.get(&block.id).cloned();

                        widgets::inset_row()
                            .relative()
                            .p_3()
                            .pl_4()
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .left(px(4.0))
                                    .top(px(8.0))
                                    .bottom(px(8.0))
                                    .w(px(3.0))
                                    .rounded_full()
                                    .bg(accent),
                            )
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .flex_wrap()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_weight(
                                                                gpui_kit::FontWeight::SEMIBOLD,
                                                            )
                                                            .text_color(theme::text_primary())
                                                            .child(block.name.clone()),
                                                    )
                                                    .child(widgets::status_tag(
                                                        lt_label,
                                                        theme::tone_hsla(lt_tone),
                                                    ))
                                                    .child(widgets::status_tag(
                                                        um_label,
                                                        theme::tone_hsla(um_tone),
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_secondary())
                                            .child(format_target_summary(&block.rule)),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .when(!is_allowance, |this| {
                                                        this.child(
                                                            Button::new(ElementId::Name(
                                                                format!("ext15-{}", block.id).into(),
                                                            ))
                                                            .xsmall()
                                                            .label("+15m")
                                                            .on_click(cx.listener(
                                                                move |root, _, _, _| {
                                                                    root.ipc.send(
                                                                        IpcCommand::ExtendBlock {
                                                                            block_id: block_id_15
                                                                                .clone(),
                                                                            add_seconds: 15 * 60,
                                                                        },
                                                                    );
                                                                },
                                                            )),
                                                        )
                                                        .child(
                                                            Button::new(ElementId::Name(
                                                                format!("ext60-{}", block.id).into(),
                                                            ))
                                                            .xsmall()
                                                            .label("+1h")
                                                            .on_click(cx.listener(
                                                                move |root, _, _, _| {
                                                                    root.ipc.send(
                                                                        IpcCommand::ExtendBlock {
                                                                            block_id: block_id_60
                                                                                .clone(),
                                                                            add_seconds: 3600,
                                                                        },
                                                                    );
                                                                },
                                                            )),
                                                        )
                                                        .when_some(custom_input, |row, inp| {
                                                            row.child(
                                                                div().w(px(54.0)).child(
                                                                    Input::new(&inp).xsmall(),
                                                                ),
                                                            )
                                                            .child(
                                                                Button::new(ElementId::Name(
                                                                    format!(
                                                                        "extcust-{}",
                                                                        block.id
                                                                    )
                                                                    .into(),
                                                                ))
                                                                .xsmall()
                                                                .label("+m")
                                                                .on_click(cx.listener(
                                                                    move |root, _, _, cx| {
                                                                        let mins = root
                                                                            .active_extend_inputs
                                                                            .get(&block_id_custom)
                                                                            .map(|e| {
                                                                                e.read(cx)
                                                                                    .value()
                                                                                    .trim()
                                                                                    .parse::<u64>()
                                                                                    .unwrap_or(0)
                                                                            })
                                                                            .unwrap_or(0);
                                                                        if mins > 0 {
                                                                            root.ipc.send(
                                                                                IpcCommand::ExtendBlock {
                                                                                    block_id: block_id_custom.clone(),
                                                                                    add_seconds: mins.min(10_080) * 60,
                                                                                },
                                                                            );
                                                                        }
                                                                    },
                                                                )),
                                                            )
                                                        })
                                                    }),
                                            )
                                            .when(!is_unbreakable, |this| {
                                                this.child(
                                                    Button::new(ElementId::Name(
                                                        format!("unlock-{}", block.id).into(),
                                                    ))
                                                    .danger()
                                                    .xsmall()
                                                    .icon(
                                                        Icon::default()
                                                            .path("icons/lock-open.svg")
                                                            .size(px(12.0)),
                                                    )
                                                    .label("Unlock")
                                                    .on_click(cx.listener(
                                                        move |root, _, _, cx| {
                                                            if let Some(b) = root
                                                                .find_existing_block(&block_id_unlock)
                                                                .cloned()
                                                            {
                                                                root.open_unlock_modal(&b, cx);
                                                            }
                                                        },
                                                    )),
                                                )
                                            }),
                                    ),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_saved_blocks_card(
        &self,
        no_active_blocks: bool,
        _now: chrono::DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let all_blocks = self.blocks();
        let has_inactive = !self.cached_inactive_block_indices.is_empty();
        let has_browser_profile = self.cached_has_inactive_browser_profile;
        let filtered: Vec<&BlockProfile> = self
            .cached_filtered_inactive_indices
            .iter()
            .filter_map(|&idx| all_blocks.get(idx))
            .collect();

        widgets::card()
            .p_5()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(widgets::section_label("SAVED BLOCKS"))
                    .child(
                        Button::new("saved-blocks-manage")
                            .xsmall()
                            .label("Manage")
                            .on_click(cx.listener(|root, _, _, cx| {
                                root.switch_view(NavView::Blocks, cx);
                            })),
                    ),
            )
            .when(has_inactive, |this| {
                this.child(
                    div().w(px(260.0)).child(
                        Input::new(&self.profile_search_input)
                            .small()
                            .prefix(
                                Icon::default()
                                    .path("icons/search.svg")
                                    .size(px(14.0))
                                    .text_color(theme::text_muted()),
                            ),
                    ),
                )
            })
            .when(has_browser_profile && !self.has_verified_browser_heartbeat(), |this| {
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
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(theme::amber())
                                        .child("Browser extension not connected"),
                                ),
                        )
                        .child(
                            Button::new("saved-blocks-browsers-btn")
                                .xsmall()
                                .label("Browsers")
                                .on_click(cx.listener(|root, _, _, cx| {
                                    root.switch_view(NavView::Browsers, cx);
                                })),
                        ),
                )
            })
            .child(if !has_inactive && no_active_blocks {
                div()
                    .py_4()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child("No saved blocks yet. Create one in the Blocks tab or start a Quick Lock.")
                    .into_any_element()
            } else if !has_inactive {
                div()
                    .py_3()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child("All saved blocks are currently active.")
                    .into_any_element()
            } else if filtered.is_empty() {
                div()
                    .py_3()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child("No matching blocks.")
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .gap_2()
                    .children(filtered.into_iter().map(|block| {
                        let dur_label = default_duration_label(&block.lock_type)
                            .replace("Saved (", "")
                            .replace(')', "");
                        let (um_label, um_tone) = unlock_method_badge_info(&block.unlock_method);
                        let browser_count = block.rule.allowed_browsers.len();
                        let yt_active = block.rule.youtube.is_some();
                        let block_start = block.id.clone();
                        let block_edit_id = block.id.clone();

                        widgets::inset_row()
                            .id(ElementId::Name(format!("saved-row-{}", block.id).into()))
                            .p_3()
                            .hover(|s| {
                                s.bg(theme::bg_control_hover())
                                    .border_color(theme::border_subtle())
                            })
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .gap_1p5()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .flex_wrap()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_weight(
                                                                gpui_kit::FontWeight::SEMIBOLD,
                                                            )
                                                            .text_color(theme::text_primary())
                                                            .child(block.name.clone()),
                                                    )
                                                    .child(widgets::status_tag(
                                                        dur_label,
                                                        theme::text_secondary(),
                                                    ))
                                                    .child(widgets::status_tag(
                                                        um_label,
                                                        theme::tone_hsla(um_tone),
                                                    ))
                                                    .when(browser_count > 0, |row| {
                                                        row.child(widgets::status_tag(
                                                            format!(
                                                                "{browser_count} browser{}",
                                                                if browser_count == 1 { "" } else { "s" }
                                                            ),
                                                            theme::text_secondary(),
                                                        ))
                                                    })
                                                    .when(yt_active, |row| {
                                                        row.child(widgets::status_tag(
                                                            "YouTube",
                                                            theme::accent(),
                                                        ))
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme::text_secondary())
                                                    .child(format_target_summary(&block.rule)),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .flex_shrink_0()
                                            .child(
                                                Button::new(ElementId::Name(
                                                    format!("edit-{}", block.id).into(),
                                                ))
                                                .small()
                                                .label("Edit")
                                                .on_click(cx.listener(move |root, _, window, cx| {
                                                    if let Some(b) = root
                                                        .find_existing_block(&block_edit_id)
                                                        .cloned()
                                                    {
                                                        root.select_editor_profile(
                                                            b,
                                                            false,
                                                            window,
                                                            cx,
                                                        );
                                                        root.switch_view(NavView::Blocks, cx);
                                                    }
                                                })),
                                            )
                                            .child(
                                                Button::new(ElementId::Name(
                                                    format!("start-{}", block.id).into(),
                                                ))
                                                .primary()
                                                .small()
                                                .icon(
                                                    Icon::default()
                                                        .path("icons/play.svg")
                                                        .size(px(12.0)),
                                                )
                                                .label("Start")
                                                .on_click(cx.listener(move |root, _, _, _| {
                                                    root.ipc.send(IpcCommand::StartBlock {
                                                        block_id: block_start.clone(),
                                                        duration_secs: None,
                                                    });
                                                })),
                                            ),
                                    ),
                            )
                    }))
                    .into_any_element()
            })
    }

    fn render_quick_lock_card(
        &self,
        active_blocks: &[&BlockProfile],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ql_active = active_blocks.iter().any(|b| b.id == "quick-lock");
        let reveal_id = ElementId::Name(format!("ql-unlock-reveal-{}", self.unlock_reveal_gen).into());

        widgets::card()
            .p_5()
            .gap_3p5()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(widgets::section_label("QUICK LOCK"))
                    .when(ql_active, |this| {
                        this.child(widgets::status_tag("RUNNING", theme::accent()))
                    }),
            )
            // Segmented duration picker + custom minutes
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        widgets::segmented_track().children(
                            [(15u64, "15m"), (30, "30m"), (60, "1h"), (120, "2h")]
                                .into_iter()
                                .map(|(mins, lbl)| {
                                    let selected = self.quick_mins == mins;
                                    widgets::segmented_button(
                                        ElementId::Name(format!("ql-dur-{mins}").into()),
                                        lbl,
                                        selected,
                                        true,
                                    )
                                    .on_click(cx.listener(move |root, _, window, cx| {
                                        root.quick_mins = mins;
                                        root.quick_mins_input.update(cx, |s, cx| {
                                            s.set_value(mins.to_string(), window, cx);
                                        });
                                        root.save_quick_lock_prefs();
                                        cx.notify();
                                    }))
                                }),
                        ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .w(px(58.0))
                                    .child(Input::new(&self.quick_mins_input).small()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child("min"),
                            ),
                    ),
            )
            // Animated Switch toggles
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Switch::new("ql-shorts")
                            .checked(self.quick_block_shorts)
                            .label("Block YouTube Shorts")
                            .on_change(cx.listener(|root, checked, _, cx| {
                                root.quick_block_shorts = *checked;
                                root.save_quick_lock_prefs();
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("ql-home")
                            .checked(self.quick_block_home)
                            .label("Block YouTube Home")
                            .on_change(cx.listener(|root, checked, _, cx| {
                                root.quick_block_home = *checked;
                                root.save_quick_lock_prefs();
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("ql-taskmgr")
                            .checked(self.quick_block_taskmgr)
                            .label("Block Task Manager & Regedit")
                            .on_change(cx.listener(|root, checked, _, cx| {
                                root.quick_block_taskmgr = *checked;
                                root.save_quick_lock_prefs();
                                cx.notify();
                            })),
                    ),
            )
            // Websites input
            .child(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme::text_secondary())
                            .child("Websites"),
                    )
                    .child(Input::new(&self.quick_sites_input).small()),
            )
            // Segmented unlock method + animated reveal
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme::text_secondary())
                            .child("Unlock Method"),
                    )
                    .child(
                        widgets::segmented_track().w_full().children(
                            [(0usize, "Random Text"), (1, "Cooldown"), (2, "Unbreakable")]
                                .into_iter()
                                .map(|(idx, lbl)| {
                                    let selected = self.quick_unlock_kind == idx;
                                    widgets::segmented_button(
                                        ElementId::Name(format!("ql-um-{idx}").into()),
                                        lbl,
                                        selected,
                                        true,
                                    )
                                    .flex_1()
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        if root.quick_unlock_kind != idx {
                                            root.quick_unlock_kind = idx;
                                            root.unlock_reveal_gen =
                                                root.unlock_reveal_gen.wrapping_add(1);
                                            root.save_quick_lock_prefs();
                                            cx.notify();
                                        }
                                    }))
                                }),
                        ),
                    )
                    .when(self.quick_unlock_kind == 0, |this| {
                        this.child(
                            v_flex()
                                .gap_1p5()
                                .pt_1()
                                .with_animation(
                                    reveal_id.clone(),
                                    Animation::new(Duration::from_millis(180))
                                        .with_easing(ease_out_quint()),
                                    move |el, d| el.opacity(d),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child("Challenge length"),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme::font_mono())
                                                .text_xs()
                                                .text_color(theme::text_primary())
                                                .child(format!("{} chars", self.quick_random_chars)),
                                        ),
                                )
                                .child(Slider::new(&self.quick_random_slider)),
                        )
                    })
                    .when(self.quick_unlock_kind == 1, |this| {
                        this.child(
                            v_flex()
                                .gap_1p5()
                                .pt_1()
                                .with_animation(
                                    reveal_id.clone(),
                                    Animation::new(Duration::from_millis(180))
                                        .with_easing(ease_out_quint()),
                                    move |el, d| el.opacity(d),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child("Cooldown wait"),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme::font_mono())
                                                .text_xs()
                                                .text_color(theme::text_primary())
                                                .child(format!("{} sec", self.quick_cooldown_secs)),
                                        ),
                                )
                                .child(Slider::new(&self.quick_cooldown_slider)),
                        )
                    }),
            )
            // Primary CTA
            .child(
                Button::new("ql-start-btn")
                    .primary()
                    .w_full()
                    .icon(Icon::default().path("icons/lock.svg").size(px(14.0)))
                    .label(if ql_active {
                        "Extend Quick Lock"
                    } else {
                        "Start Quick Lock"
                    })
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.arm_quick_lock();
                        cx.notify();
                    })),
            )
    }

    fn render_system_status_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let heartbeats: Vec<&BrowserHeartbeatStatus> = self
            .service_status
            .as_ref()
            .map(|s| s.browser_heartbeats.iter().collect())
            .unwrap_or_default();
        let verified_ct = heartbeats.iter().filter(|h| h.verified).count();

        let (svc_val, svc_col, svc_pulse) = if self.service_error.is_some() {
            ("Offline", theme::crimson(), self.window_visible)
        } else if self.service_status.is_some() {
            ("Running", theme::emerald(), false)
        } else {
            ("Connecting...", theme::amber(), self.window_visible)
        };

        let (clk_val, clk_col, clk_pulse) = if self
            .service_status
            .as_ref()
            .map(|s| s.wall_clock_tampered)
            .unwrap_or(false)
        {
            ("Time Jump Blocked", theme::amber(), self.window_visible)
        } else {
            ("Protected", theme::emerald(), false)
        };

        let (ext_val, ext_col, ext_pulse) = if verified_ct > 0 {
            (format!("{verified_ct} Connected"), theme::emerald(), false)
        } else {
            ("None Connected".to_string(), theme::text_muted(), false)
        };

        widgets::card()
            .p_5()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(widgets::section_label("SYSTEM"))
                    .child(
                        Button::new("sys-browsers-link")
                            .xsmall()
                            .label("Browsers")
                            .on_click(cx.listener(|root, _, _, cx| {
                                root.switch_view(NavView::Browsers, cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .children([
                        ("sys-svc", "Service", svc_val.to_string(), svc_col, svc_pulse),
                        ("sys-clk", "Clock Guard", clk_val.to_string(), clk_col, clk_pulse),
                        ("sys-ext", "Extensions", ext_val, ext_col, ext_pulse),
                    ].into_iter().map(|(id, key, val, col, pulse)| {
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .py_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(key),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(widgets::pulse_dot(id, col, pulse))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(col)
                                            .child(val),
                                    ),
                            )
                    })),
            )
    }
}
