use chrono::{DateTime, Local, Utc, Weekday};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{div, prelude::FluentBuilder as _, px, Context, ElementId, IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _};
use shared::schema::{BlockProfile, LockType, ScheduleWindow};
use crate::core::actions::format_hms;
use crate::core::guards::{validate_hhmm, UiImmutabilityGuards};
use crate::theme;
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

        let variants = [
            (
                "lt-timer",
                "Timer",
                LockType::Timer {
                    remaining_monotonic_secs: 3600,
                },
            ),
            (
                "lt-schedule",
                "Schedule",
                LockType::Schedule {
                    windows: vec![],
                    lock_end_utc: Some(now + chrono::Duration::days(7)),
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
            widgets::segmented_track().children(variants.into_iter().map(|(id, lbl, proto)| {
                let selected =
                    std::mem::discriminant(&ed.profile.lock_type) == std::mem::discriminant(&proto);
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
            })),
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

            LockType::UntilDate { lock_end_utc } => {
                let local_end = lock_end_utc.with_timezone(&Local);
                root_col = root_col.child(
                    div()
                        .font_family(theme::font_mono())
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .child(format!("Locked until {}", local_end.format("%d/%m/%Y %H:%M"))),
                );
            }

            LockType::Schedule {
                windows,
                lock_end_utc,
            } => {
                let local_offset_mins = Local::now().offset().local_minus_utc() / 60;
                let sign = if local_offset_mins >= 0 { "+" } else { "-" };
                let abs_m = local_offset_mins.abs();
                let local_tz = format!("UTC{sign}{:02}:{:02}", abs_m / 60, abs_m % 60);
                let day_names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                let weekdays = [
                    Weekday::Mon,
                    Weekday::Tue,
                    Weekday::Wed,
                    Weekday::Thu,
                    Weekday::Fri,
                    Weekday::Sat,
                    Weekday::Sun,
                ];
                let valid_win =
                    validate_hhmm(&ed.new_win_start) && validate_hhmm(&ed.new_win_end);
                let end_label = match lock_end_utc {
                    Some(end) => {
                        let local_end = end.with_timezone(&Local);
                        format!("Ends {}", local_end.format("%Y-%m-%d %H:%M"))
                    }
                    None => "Ongoing (no end date)".to_string(),
                };

                root_col = root_col
                    .child(widgets::section_label(format!("WINDOWS ({local_tz})")))
                    .children(windows.iter().enumerate().map(|(idx, win)| {
                        let days_str: Vec<&str> = win
                            .days
                            .iter()
                            .map(|d| match d {
                                Weekday::Mon => "Mon",
                                Weekday::Tue => "Tue",
                                Weekday::Wed => "Wed",
                                Weekday::Thu => "Thu",
                                Weekday::Fri => "Fri",
                                Weekday::Sat => "Sat",
                                Weekday::Sun => "Sun",
                            })
                            .collect();
                        let tz_tag = if win.utc_offset_mins == 0 {
                            "UTC"
                        } else {
                            "Local"
                        };
                        let can_rm = UiImmutabilityGuards::can_remove_schedule_window(locked);
                        let btn = Button::new(ElementId::Name(format!("rm-win-{idx}").into()))
                            .ghost()
                            .xsmall()
                            .disabled(!can_rm)
                            .icon(Icon::default().path("icons/x.svg").size(px(12.0)))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                if let Some(ed) = &mut root.editor {
                                    if let LockType::Schedule { windows, .. } =
                                        &mut ed.profile.lock_type
                                    {
                                        if idx < windows.len() {
                                            windows.remove(idx);
                                            cx.notify();
                                        }
                                    }
                                }
                            }));

                        widgets::inset_row().px_3().py_2().child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(theme::font_mono())
                                        .text_xs()
                                        .text_color(theme::text_primary())
                                        .child(format!(
                                            "{}  |  {} - {} ({tz_tag})",
                                            if days_str.is_empty() {
                                                "Every day".to_string()
                                            } else {
                                                days_str.join(", ")
                                            },
                                            win.start_hhmm,
                                            win.end_hhmm
                                        )),
                                )
                                .child(if !can_rm {
                                    btn.tooltip(LOCKED_TOOLTIP)
                                } else {
                                    btn
                                }),
                        )
                    }))
                    .child(
                        widgets::inset_row()
                            .p_3()
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap_2p5()
                                    .child(widgets::segmented_track().children(
                                        day_names.iter().enumerate().map(|(i, dlabel)| {
                                            widgets::segmented_button(
                                                ElementId::Name(format!("win-day-{i}").into()),
                                                *dlabel,
                                                ed.new_win_days[i],
                                                true,
                                            )
                                            .on_click(cx.listener(move |root, _, _, cx| {
                                                if let Some(ed) = &mut root.editor {
                                                    ed.new_win_days[i] = !ed.new_win_days[i];
                                                    cx.notify();
                                                }
                                            }))
                                        }),
                                    ))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme::text_secondary())
                                                    .child("Start"),
                                            )
                                            .child(
                                                div().w(px(74.0)).child(
                                                    Input::new(&self.ed_win_start_input).small(),
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme::text_secondary())
                                                    .child("End"),
                                            )
                                            .child(
                                                div().w(px(74.0)).child(
                                                    Input::new(&self.ed_win_end_input).small(),
                                                ),
                                            )
                                            .child(
                                                Button::new("add-sched-window")
                                                    .small()
                                                    .disabled(!valid_win)
                                                    .label("Add Window")
                                                    .on_click(cx.listener(move |root, _, _, cx| {
                                                        if let Some(ed) = &mut root.editor {
                                                            let days: Vec<Weekday> = weekdays
                                                                .iter()
                                                                .zip(ed.new_win_days.iter())
                                                                .filter_map(|(w, on)| {
                                                                    on.then_some(*w)
                                                                })
                                                                .collect();
                                                            if let LockType::Schedule {
                                                                windows,
                                                                ..
                                                            } = &mut ed.profile.lock_type
                                                            {
                                                                windows.push(ScheduleWindow {
                                                                    days,
                                                                    start_hhmm: ed
                                                                        .new_win_start
                                                                        .trim()
                                                                        .to_string(),
                                                                    end_hhmm: ed
                                                                        .new_win_end
                                                                        .trim()
                                                                        .to_string(),
                                                                    utc_offset_mins:
                                                                        local_offset_mins,
                                                                });
                                                            }
                                                            cx.notify();
                                                        }
                                                    })),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Lock end"),
                            )
                            .child(
                                div()
                                    .w(px(68.0))
                                    .child(Input::new(&self.ed_sched_days_input).small()),
                            )
                            .child(div().text_xs().text_color(theme::text_muted()).child("days"))
                            .child(
                                div()
                                    .w(px(62.0))
                                    .child(Input::new(&self.ed_sched_hours_input).small()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child("hours"),
                            )
                            .child(
                                div()
                                    .font_family(theme::font_mono())
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child(end_label),
                            ),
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
