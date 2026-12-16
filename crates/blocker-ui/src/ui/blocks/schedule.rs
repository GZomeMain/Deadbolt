use chrono::{DateTime, Local, Utc};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, Icon, Sizable as _};
use gpui_kit::{
    div, prelude::FluentBuilder as _, px, relative, Context, ElementId, InteractiveElement as _,
    IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
};
use shared::schema::{BlockProfile, LockType};

use crate::core::actions::{format_duration_human, format_hms};
use crate::core::date_input::{default_until_local_dmy_hm, parse_dmy_hm_to_utc};
use crate::core::guards::UiImmutabilityGuards;
use crate::core::schedule_grid::WeeklyGridState;
use crate::theme;
use crate::ui::date_picker::{eval_until_preview, DatePickerTarget};
use crate::ui::schedule_modal::{format_utc_offset, format_weekly_hours, format_window_chip};
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

use super::LOCKED_TOOLTIP;

impl DeadboltRoot {
    pub(super) fn render_editor_schedule_tab(
        &self,
        locked: bool,
        existing_block: Option<&BlockProfile>,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(ed) = &self.editor else {
            return div().into_any_element();
        };
        let curr_lt = existing_block.map(|b| &b.lock_type);
        let default_until_utc = parse_dmy_hm_to_utc(&ed.until_date_str, &ed.until_time_str)
            .ok()
            .filter(|dt| *dt > now)
            .unwrap_or_else(|| {
                let (d, t) = default_until_local_dmy_hm(now);
                parse_dmy_hm_to_utc(&d, &t)
                    .unwrap_or_else(|_| now + chrono::Duration::days(1))
            });

        let variants = [
            (
                "lt-timer",
                "Timer",
                LockType::Timer {
                    remaining_monotonic_secs: 3600,
                },
            ),
            (
                "lt-until-date",
                "Until Date",
                LockType::UntilDate {
                    lock_end_utc: default_until_utc,
                },
            ),
            (
                "lt-schedule",
                "Schedule",
                LockType::Schedule {
                    windows: vec![],
                    lock_end_utc: None,
                },
            ),
            (
                "lt-allowance",
                "Daily Cap",
                LockType::Allowance {
                    daily_budget_secs: 30 * 60,
                    used_today_secs: 0,
                    last_reset_day: now.format("%Y-%m-%d").to_string(),
                },
            ),
            (
                "lt-routine",
                "Work / Break",
                LockType::Routine {
                    work_secs: 25 * 60,
                    break_secs: 5 * 60,
                    remaining_cycles: 4,
                    in_break: false,
                    phase_remaining_secs: 25 * 60,
                },
            ),
        ];

        let mut root_col = v_flex().w_full().gap_3().child(
            widgets::segmented_track().flex_wrap().children(
                variants.into_iter().map(|(id, lbl, proto)| {
                    let selected = std::mem::discriminant(&ed.profile.lock_type)
                        == std::mem::discriminant(&proto);
                    let allowed = curr_lt
                        .map(|c| UiImmutabilityGuards::can_switch_lock_type(locked, c, &proto))
                        .unwrap_or(true);
                    let btn = widgets::segmented_button(id, lbl, selected, allowed).when(
                        allowed && !selected,
                        |b| {
                            let proto_c = proto.clone();
                            b.on_click(cx.listener(move |root, _, window, cx| {
                                if let Some(ed) = &mut root.editor {
                                    ed.profile.lock_type = proto_c.clone();
                                    let snap = ed.clone();
                                    root.sync_editor_inputs(&snap, window, cx);
                                    cx.notify();
                                }
                            }))
                        },
                    );
                    if !allowed {
                        btn.tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                    } else {
                        btn
                    }
                }),
            ),
        );

        match &ed.profile.lock_type {
            LockType::Timer {
                remaining_monotonic_secs,
            } => {
                let rem = *remaining_monotonic_secs;
                root_col = root_col
                    .child(
                        widgets::segmented_track().children(
                            [
                                ("15m", 15u64),
                                ("30m", 30),
                                ("1h", 60),
                                ("2h", 120),
                                ("24h", 1440),
                                ("7d", 10_080),
                            ]
                            .into_iter()
                            .map(|(lbl, mins)| {
                                let candidate = mins * 60;
                                let allowed = !locked || candidate >= rem;
                                let selected = rem == candidate;
                                let btn = widgets::segmented_button(
                                    ElementId::Name(format!("ed-t-{lbl}").into()),
                                    lbl,
                                    selected,
                                    allowed,
                                )
                                .when(allowed, |b| {
                                    b.on_click(cx.listener(move |root, _, window, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            ed.timer_hours = mins / 60;
                                            ed.timer_mins = mins % 60;
                                            ed.profile.lock_type = LockType::Timer {
                                                remaining_monotonic_secs: candidate,
                                            };
                                            let snap = ed.clone();
                                            root.sync_editor_inputs(&snap, window, cx);
                                            cx.notify();
                                        }
                                    }))
                                });
                                if !allowed {
                                    btn.tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                                } else {
                                    btn
                                }
                            }),
                        ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Hours"),
                            )
                            .child(
                                div()
                                    .w(px(74.0))
                                    .child(Input::new(&self.ed_timer_hours_input).small()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Minutes"),
                            )
                            .child(
                                div()
                                    .w(px(74.0))
                                    .child(Input::new(&self.ed_timer_mins_input).small()),
                            ),
                    );
            }

            LockType::UntilDate { .. } => {
                let min_utc = existing_block.filter(|_| locked).and_then(|b| {
                    if let LockType::UntilDate { lock_end_utc } = b.lock_type {
                        Some(lock_end_utc)
                    } else {
                        None
                    }
                });
                let preview = eval_until_preview(
                    &ed.until_date_str,
                    &ed.until_time_str,
                    now,
                    min_utc,
                );

                root_col = root_col
                    .child(self.render_date_time_picker(
                        DatePickerTarget::EditorUntilDate,
                        &ed.until_date_str,
                        &ed.until_time_str,
                        min_utc,
                        false,
                        cx,
                    ))
                    .child(
                        widgets::inset_row().p_3().child(match preview {
                            Ok((target, rem_secs)) => {
                                let local_target = target.with_timezone(&Local);
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(widgets::section_label("UNLOCK DEADLINE"))
                                            .child(
                                                div()
                                                    .font_family(theme::font_mono())
                                                    .text_sm()
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                    .text_color(theme::text_primary())
                                                    .child(
                                                        local_target
                                                            .format("%d/%m/%Y %H:%M")
                                                            .to_string(),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .items_end()
                                            .gap_0p5()
                                            .child(widgets::section_label("REMAINING"))
                                            .child(
                                                div()
                                                    .font_family(theme::font_mono())
                                                    .text_sm()
                                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                                    .text_color(theme::accent())
                                                    .child(format!(
                                                        "{} ({})",
                                                        format_hms(rem_secs),
                                                        format_duration_human(rem_secs),
                                                    )),
                                            ),
                                    )
                                    .into_any_element()
                            }
                            Err(msg) => div()
                                .text_xs()
                                .text_color(theme::crimson())
                                .child(msg)
                                .into_any_element(),
                        }),
                    );
            }

            LockType::Schedule {
                windows,
                lock_end_utc,
            } => {
                let local_offset_mins = Local::now().offset().local_minus_utc() / 60;
                let local_tz = format_utc_offset(local_offset_mins);
                let grid = WeeklyGridState::from_windows(windows, None, local_offset_mins);
                let status_summary = grid.next_status_summary(now);
                let is_active_now = grid.is_active_at(now);
                let total_mins = grid.total_weekly_minutes();
                let summary_str = format_weekly_hours(total_mins, windows.len());
                let status_color = if windows.is_empty() {
                    theme::amber()
                } else if is_active_now {
                    theme::accent()
                } else {
                    theme::emerald()
                };

                let curr_sched_end = existing_block.and_then(|b| match b.lock_type {
                    LockType::Schedule { lock_end_utc, .. } => lock_end_utc,
                    _ => None,
                });
                let is_dated = lock_end_utc.is_some();
                let can_ongoing =
                    UiImmutabilityGuards::can_set_schedule_end(locked, curr_sched_end, None);
                let can_dated = UiImmutabilityGuards::can_set_schedule_end(
                    locked,
                    curr_sched_end,
                    Some(default_until_utc),
                );
                let day_names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                let windows_empty = windows.is_empty();

                root_col = root_col
                    .child(
                        widgets::inset_row()
                            .p_3()
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .flex_wrap()
                                                    .child(widgets::status_tag(
                                                        status_summary,
                                                        status_color,
                                                    ))
                                                    .child(
                                                        div()
                                                            .font_family(theme::font_mono())
                                                            .text_xs()
                                                            .text_color(theme::text_secondary())
                                                            .child(format!(
                                                                "{summary_str} · {local_tz}"
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                Button::new("ed-open-weekly-grid")
                                                    .primary()
                                                    .small()
                                                    .icon(
                                                        Icon::default()
                                                            .path("icons/calendar.svg")
                                                            .size(px(13.0)),
                                                    )
                                                    .label("Open Weekly Grid")
                                                    .on_click(cx.listener(|root, _, window, cx| {
                                                        root.open_schedule_modal(window, cx);
                                                    })),
                                            ),
                                    )
                                    // Inline 7x24 mini-heatmap bar
                                    .child(
                                        v_flex()
                                            .id("ed-sched-mini-heatmap")
                                            .w_full()
                                            .gap(px(4.0))
                                            .p_2()
                                            .rounded(px(6.0))
                                            .bg(theme::bg_canvas())
                                            .border_1()
                                            .border_color(theme::border_hairline())
                                            .cursor_pointer()
                                            .hover(|s| s.border_color(theme::border_subtle()))
                                            .on_click(cx.listener(|root, _, window, cx| {
                                                root.open_schedule_modal(window, cx);
                                            }))
                                            .children((0..7usize).map(|d| {
                                                let day_blocks = &grid.days[d];
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .w(px(28.0))
                                                            .font_family(theme::font_mono())
                                                            .text_size(px(10.0))
                                                            .text_color(theme::text_muted())
                                                            .child(day_names[d]),
                                                    )
                                                    .child(
                                                        div()
                                                            .relative()
                                                            .flex_1()
                                                            .h(px(8.0))
                                                            .rounded(px(3.0))
                                                            .bg(theme::bg_card())
                                                            .overflow_hidden()
                                                            .children([0.25f32, 0.50, 0.75].into_iter().map(|tick| {
                                                                div()
                                                                    .absolute()
                                                                    .top_0()
                                                                    .bottom_0()
                                                                    .left(relative(tick))
                                                                    .w(px(1.0))
                                                                    .bg(theme::with_alpha(
                                                                        theme::border_hairline(),
                                                                        0.7,
                                                                    ))
                                                            }))
                                                            .when(windows_empty, |track| {
                                                                track.child(
                                                                    div()
                                                                        .size_full()
                                                                        .bg(theme::with_alpha(
                                                                            theme::amber(),
                                                                            0.55,
                                                                        )),
                                                                )
                                                            })
                                                            .children(day_blocks.iter().map(|b| {
                                                                let start_f =
                                                                    f32::from(b.start_min) / 1440.0;
                                                                let span_f = f32::from(
                                                                    b.end_min
                                                                        .saturating_sub(b.start_min),
                                                                ) / 1440.0;
                                                                div()
                                                                    .absolute()
                                                                    .top_0()
                                                                    .bottom_0()
                                                                    .left(relative(start_f))
                                                                    .w(relative(span_f.max(0.01)))
                                                                    .bg(if locked {
                                                                        theme::crimson()
                                                                    } else {
                                                                        theme::accent()
                                                                    })
                                                            })),
                                                    )
                                            })),
                                    )
                                    // Window summary chips
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .gap_1p5()
                                            .flex_wrap()
                                            .when(windows.is_empty(), |row| {
                                                row.child(widgets::status_tag(
                                                    "24/7 (No windows — active all week when locked)",
                                                    theme::amber(),
                                                ))
                                            })
                                            .children(windows.iter().map(|win| {
                                                widgets::status_tag(
                                                    format_window_chip(win),
                                                    theme::text_secondary(),
                                                )
                                            })),
                                    ),
                            ),
                    )
                    // Ongoing vs Lock Until Date end-policy toggle
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(widgets::section_label("SCHEDULE END POLICY"))
                            .child({
                                let ongoing_btn = widgets::segmented_button(
                                    "sched-end-ongoing",
                                    "Ongoing (No End Date)",
                                    !is_dated,
                                    can_ongoing,
                                )
                                .when(can_ongoing && is_dated, |b| {
                                    b.on_click(cx.listener(|root, _, _, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            if let LockType::Schedule { lock_end_utc, .. } =
                                                &mut ed.profile.lock_type
                                            {
                                                *lock_end_utc = None;
                                            }
                                            cx.notify();
                                        }
                                    }))
                                });
                                let ongoing_el = if !can_ongoing {
                                    ongoing_btn
                                        .tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                                        .into_any_element()
                                } else {
                                    ongoing_btn.into_any_element()
                                };

                                let dated_btn = widgets::segmented_button(
                                    "sched-end-until",
                                    "Lock Until Date",
                                    is_dated,
                                    can_dated,
                                )
                                .when(can_dated && !is_dated, |b| {
                                    b.on_click(cx.listener(move |root, _, window, cx| {
                                        if let Some(ed) = &mut root.editor {
                                            if let LockType::Schedule { lock_end_utc, .. } =
                                                &mut ed.profile.lock_type
                                            {
                                                *lock_end_utc = Some(default_until_utc);
                                            }
                                            let snap = ed.clone();
                                            root.sync_editor_inputs(&snap, window, cx);
                                            cx.notify();
                                        }
                                    }))
                                });
                                let dated_el = if !can_dated {
                                    dated_btn
                                        .tooltip(|w, cx| Tooltip::new(LOCKED_TOOLTIP).build(w, cx))
                                        .into_any_element()
                                } else {
                                    dated_btn.into_any_element()
                                };

                                widgets::segmented_track()
                                    .child(ongoing_el)
                                    .child(dated_el)
                            })
                            .when(is_dated, |col| {
                                let min_end = existing_block.filter(|_| locked).and_then(|b| {
                                    if let LockType::Schedule { lock_end_utc, .. } = b.lock_type {
                                        lock_end_utc
                                    } else {
                                        None
                                    }
                                });
                                let preview = eval_until_preview(
                                    &ed.until_date_str,
                                    &ed.until_time_str,
                                    now,
                                    min_end,
                                );
                                col.child(self.render_date_time_picker(
                                    DatePickerTarget::EditorUntilDate,
                                    &ed.until_date_str,
                                    &ed.until_time_str,
                                    min_end,
                                    false,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .font_family(theme::font_mono())
                                        .text_xs()
                                        .text_color(if preview.is_ok() {
                                            theme::text_secondary()
                                        } else {
                                            theme::crimson()
                                        })
                                        .child(match preview {
                                            Ok((t, rem)) => format!(
                                                "Ends {} · {} ({})",
                                                t.with_timezone(&Local).format("%d/%m/%Y %H:%M"),
                                                format_hms(rem),
                                                format_duration_human(rem),
                                            ),
                                            Err(e) => e,
                                        }),
                                )
                            })
                            .when(!is_dated, |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child("Ongoing schedule runs indefinitely on its weekly windows until unlocked or disabled."),
                                )
                            }),
                    );
            }

            LockType::Allowance {
                daily_budget_secs,
                used_today_secs,
                ..
            } => {
                let budget = *daily_budget_secs;
                let used = *used_today_secs;
                let frac = (used as f32 / budget.max(1) as f32).clamp(0.0, 1.0);
                root_col = root_col
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                widgets::segmented_track().children(
                                    [15u64, 30, 60, 120].into_iter().map(|mins| {
                                        let cand = mins * 60;
                                        let allowed = UiImmutabilityGuards::can_relax_allowance(
                                            locked, budget, cand,
                                        );
                                        let btn = widgets::segmented_button(
                                            ElementId::Name(format!("ed-allow-{mins}").into()),
                                            format!("{mins}m/day"),
                                            budget == cand,
                                            allowed,
                                        )
                                        .when(allowed, |b| {
                                            b.on_click(cx.listener(move |root, _, window, cx| {
                                                if let Some(ed) = &mut root.editor {
                                                    ed.allowance_mins = mins;
                                                    if let LockType::Allowance {
                                                        daily_budget_secs,
                                                        ..
                                                    } = &mut ed.profile.lock_type
                                                    {
                                                        *daily_budget_secs = cand;
                                                    }
                                                    let snap = ed.clone();
                                                    root.sync_editor_inputs(&snap, window, cx);
                                                    cx.notify();
                                                }
                                            }))
                                        });
                                        if !allowed {
                                            btn.tooltip(|w, cx| {
                                                Tooltip::new(LOCKED_TOOLTIP).build(w, cx)
                                            })
                                        } else {
                                            btn
                                        }
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Custom (min)"),
                            )
                            .child(
                                div()
                                    .w(px(74.0))
                                    .child(Input::new(&self.ed_allowance_mins_input).small()),
                            ),
                    )
                    .child(
                        div()
                            .font_family(theme::font_mono())
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(format!(
                                "Used today: {} / {}",
                                format_hms(used),
                                format_hms(budget)
                            )),
                    )
                    .child(
                        Progress::new("ed-allowance-progress")
                            .value(frac * 100.0)
                            .color(theme::amber())
                            .h(px(6.0)),
                    );
            }

            LockType::Routine {
                work_secs,
                break_secs,
                remaining_cycles,
                phase_remaining_secs,
                in_break,
            } => {
                let cycles = *remaining_cycles;
                let work_m = ed.routine_work_mins;
                let break_m = ed.routine_break_mins;
                root_col = root_col
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Work (min)"),
                            )
                            .child(
                                div().w(px(68.0)).child(
                                    Input::new(&self.ed_routine_work_input)
                                        .small()
                                        .disabled(locked),
                                ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Break (min)"),
                            )
                            .child(
                                div().w(px(68.0)).child(
                                    Input::new(&self.ed_routine_break_input)
                                        .small()
                                        .disabled(locked),
                                ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Cycles"),
                            )
                            .child(
                                div().w(px(64.0)).child(
                                    Input::new(&self.ed_routine_cycles_input)
                                        .small()
                                        .disabled(locked),
                                ),
                            ),
                    )
                    .when(locked, |this| {
                        let phase_lbl = if *in_break { "BREAK" } else { "WORK" };
                        let phase_col = if *in_break {
                            theme::emerald()
                        } else {
                            theme::accent()
                        };
                        let tot = if *in_break { *break_secs } else { *work_secs }.max(1) as f32;
                        let frac = (1.0 - (*phase_remaining_secs as f32 / tot)).clamp(0.0, 1.0);
                        this.child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(widgets::status_tag(phase_lbl, phase_col))
                                .child(
                                    div()
                                        .font_family(theme::font_mono())
                                        .text_xs()
                                        .text_color(theme::text_primary())
                                        .child(format!(
                                            "{} · {} cycles left",
                                            format_hms(*phase_remaining_secs),
                                            cycles
                                        )),
                                ),
                        )
                        .child(
                            Progress::new("ed-routine-progress")
                                .value(frac * 100.0)
                                .color(phase_col)
                                .h(px(6.0)),
                        )
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .children((0..cycles.min(8)).flat_map(|c| {
                                let w_px = (work_m as f32).clamp(16.0, 44.0);
                                let mut items = vec![div()
                                    .w(px(w_px))
                                    .h(px(8.0))
                                    .rounded_full()
                                    .bg(theme::accent())];
                                if break_m > 0 && c + 1 < cycles {
                                    let b_px = (break_m as f32).clamp(8.0, 24.0);
                                    items.push(
                                        div()
                                            .w(px(b_px))
                                            .h(px(8.0))
                                            .rounded_full()
                                            .bg(theme::emerald()),
                                    );
                                }
                                items
                            })),
                    );
            }
        }

        root_col.into_any_element()
    }
}
