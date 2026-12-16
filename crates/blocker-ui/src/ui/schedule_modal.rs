use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use chrono::{Datelike, Local, Timelike, Weekday};
use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    canvas, div, prelude::FluentBuilder as _, px, rgb, Animation, AnimationExt as _, Bounds,
    Context, ElementId, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Pixels, StatefulInteractiveElement as _, Styled as _, Window,
};
use shared::schema::{LockType, ScheduleWindow};

use crate::core::schedule_grid::{format_grid_hhmm, DayBlock, SchedulePreset, WeeklyGridState};
use crate::theme;
use crate::ui::blocks::LOCKED_TOOLTIP;
use crate::ui::shell::DeadboltRoot;
use crate::ui::widgets;

pub const HOUR_ROW_H: f32 = 20.0;
pub const GRID_TOTAL_H: f32 = 24.0 * HOUR_ROW_H;
const DAY_LABELS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const DAY_LETTERS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];

#[derive(Debug, Clone)]
pub struct ScheduleModalState {
    pub profile_name: String,
    pub grid: WeeklyGridState,
    pub locked: bool,
    pub drag: Option<(usize, u8, u8)>,
    pub active_day: usize,
    pub copy_scope_whole_day: bool,
    pub copy_days: [bool; 7],
    pub edit_start_hhmm: String,
    pub edit_end_hhmm: String,
    pub error: Option<String>,
    pub anim_gen: u64,
}

pub fn make_grid_bounds_cell() -> Rc<Cell<Option<Bounds<Pixels>>>> {
    Rc::new(Cell::new(None))
}

pub fn format_utc_offset(offset_mins: i32) -> String {
    let sign = if offset_mins >= 0 { '+' } else { '-' };
    let abs = offset_mins.abs();
    format!("UTC{sign}{:02}:{:02}", abs / 60, abs % 60)
}

pub fn format_weekly_hours(total_mins: u32, window_count: usize) -> String {
    if total_mins == 0 {
        return "24/7 · Always active when locked".to_string();
    }
    let hrs = total_mins / 60;
    let rem_m = total_mins % 60;
    let win_suffix = if window_count == 1 { "" } else { "s" };
    if rem_m == 0 {
        format!("{hrs}h/wk · {window_count} window{win_suffix}")
    } else {
        format!("{hrs}h {rem_m}m/wk · {window_count} window{win_suffix}")
    }
}

pub fn pixel_y_to_hour(y: Pixels, grid_top: Pixels, row_h: f32) -> u8 {
    let rel: f32 = (y - grid_top).into();
    (rel / row_h.max(1.0)).floor().clamp(0.0, 23.0) as u8
}

pub fn normalize_drag_range(anchor: u8, current: u8) -> (u8, u8) {
    let lo = anchor.min(current).min(23);
    let hi = anchor.max(current).min(23);
    (lo, hi)
}

/// Formats a `ScheduleWindow` into a concise chip summary (e.g. `"Mon–Fri 09:00–17:00"`).
pub fn format_window_chip(win: &ScheduleWindow) -> String {
    let day_tag = if win.days.is_empty() || win.days.len() == 7 {
        "Daily".to_string()
    } else if win.days
        == [
            Weekday::Mon,
            Weekday::Tue,
            Weekday::Wed,
            Weekday::Thu,
            Weekday::Fri,
        ]
    {
        "Mon–Fri".to_string()
    } else if win.days == [Weekday::Sat, Weekday::Sun] {
        "Sat–Sun".to_string()
    } else {
        win.days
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
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("{day_tag} {}–{}", win.start_hhmm, win.end_hhmm)
}

impl DeadboltRoot {
    pub fn open_schedule_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        let LockType::Schedule { windows, .. } = &ed.profile.lock_type else {
            return;
        };
        let now = chrono::Utc::now();
        let existing = self.find_existing_block(&ed.profile.id);
        let locked = existing.is_some_and(|b| b.is_locked_at(now));
        let locked_windows = if locked {
            existing.and_then(|b| match &b.lock_type {
                LockType::Schedule { windows, .. } => Some(windows.as_slice()),
                _ => None,
            })
        } else {
            None
        };
        let local_offset_mins = Local::now().offset().local_minus_utc() / 60;
        let grid = WeeklyGridState::from_windows(windows, locked_windows, local_offset_mins);
        let active_day = Local::now().weekday().num_days_from_monday() as usize;

        self.calendar_popover = None;
        let next_gen = self
            .schedule_modal
            .as_ref()
            .map(|m| m.anim_gen.wrapping_add(1))
            .unwrap_or(1);

        self.schedule_modal = Some(ScheduleModalState {
            profile_name: ed.profile.name.clone(),
            grid,
            locked,
            drag: None,
            active_day,
            copy_scope_whole_day: false,
            copy_days: [true, true, true, true, true, false, false],
            edit_start_hhmm: String::new(),
            edit_end_hhmm: String::new(),
            error: None,
            anim_gen: next_gen,
        });
        self.sched_edit_start_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.sched_edit_end_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    pub fn close_schedule_modal(&mut self, cx: &mut Context<Self>) {
        self.schedule_modal = None;
        cx.notify();
    }

    pub fn sync_schedule_inspector_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let times = self.schedule_modal.as_mut().and_then(|m| {
            let (d, idx) = m.grid.selected?;
            let b = m.grid.days.get(d)?.get(idx)?;
            let s = format_grid_hhmm(b.start_min);
            let e = format_grid_hhmm(b.end_min);
            m.edit_start_hhmm = s.clone();
            m.edit_end_hhmm = e.clone();
            Some((s, e))
        });
        if let Some((s, e)) = times {
            self.sched_edit_start_input
                .update(cx, |inp, cx| inp.set_value(s, window, cx));
            self.sched_edit_end_input
                .update(cx, |inp, cx| inp.set_value(e, window, cx));
        } else {
            if let Some(m) = self.schedule_modal.as_mut() {
                m.edit_start_hhmm.clear();
                m.edit_end_hhmm.clear();
            }
            self.sched_edit_start_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
            self.sched_edit_end_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }
    }

    pub fn commit_schedule_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let committed = if let Some(m) = self.schedule_modal.as_mut() {
            if let Some((day, anchor, curr)) = m.drag.take() {
                let (lo, hi) = normalize_drag_range(anchor, curr);
                m.active_day = day;
                m.error = None;
                m.grid.add_or_merge_hour_range(day, lo, hi);
                true
            } else {
                false
            }
        } else {
            false
        };
        if committed {
            self.sync_schedule_inspector_inputs(window, cx);
            cx.notify();
        }
    }

    pub fn apply_schedule_inspector_times(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self
            .sched_edit_start_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let e = self
            .sched_edit_end_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let ok = if let Some(m) = self.schedule_modal.as_mut() {
            if let Some((sd, si)) = m.grid.selected {
                match m.grid.update_block_times(sd, si, &s, &e) {
                    Ok(pos) => {
                        m.grid.selected = Some(pos);
                        m.error = None;
                        true
                    }
                    Err(err) => {
                        m.error = Some(err);
                        false
                    }
                }
            } else {
                false
            }
        } else {
            false
        };
        if ok {
            self.sync_schedule_inspector_inputs(window, cx);
        }
        cx.notify();
    }

    pub fn delete_selected_schedule_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.schedule_modal.as_mut() else {
            return;
        };
        let Some((day, idx)) = m.grid.selected else {
            return;
        };
        match m.grid.remove_block(day, idx) {
            Ok(()) => {
                m.error = None;
                self.sync_schedule_inspector_inputs(window, cx);
            }
            Err(e) => {
                m.error = Some(e);
            }
        }
        cx.notify();
    }

    pub fn apply_schedule_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.schedule_modal.as_mut() {
            if let Some((sd, si)) = m.grid.selected {
                if let Some(blk) = m.grid.days.get(sd).and_then(|d| d.get(si)).copied() {
                    let cur_s = format_grid_hhmm(blk.start_min);
                    let cur_e = format_grid_hhmm(blk.end_min);
                    let inp_s = m.edit_start_hhmm.trim().to_string();
                    let inp_e = m.edit_end_hhmm.trim().to_string();
                    if (!inp_s.is_empty() && inp_s != cur_s)
                        || (!inp_e.is_empty() && inp_e != cur_e)
                    {
                        if let Err(err) = m.grid.update_block_times(sd, si, &inp_s, &inp_e) {
                            m.error = Some(err);
                            cx.notify();
                            return;
                        }
                    }
                }
            }
        }
        let Some(modal) = self.schedule_modal.take() else {
            return;
        };
        let windows = modal.grid.to_windows();
        if let Some(ed) = self.editor.as_mut() {
            if let LockType::Schedule {
                windows: ed_windows,
                ..
            } = &mut ed.profile.lock_type
            {
                *ed_windows = windows;
            }
        }
        cx.notify();
    }

    fn copy_schedule_scope(
        &mut self,
        copy_src_day: usize,
        targets: &[usize],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(m) = self.schedule_modal.as_mut() {
            if !m.copy_scope_whole_day {
                if let Some((sd, si)) = m.grid.selected {
                    m.grid.copy_block_to_days(sd, si, targets);
                } else {
                    m.grid.copy_day_to_days(copy_src_day, targets);
                }
            } else {
                m.grid.copy_day_to_days(copy_src_day, targets);
            }
        }
        self.sync_schedule_inspector_inputs(window, cx);
        cx.notify();
    }

    pub fn render_schedule_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let modal = self.schedule_modal.as_ref()?.clone();
        let vh: f32 = window.viewport_size().height.into();
        let modal_max_h = (vh - 76.0).clamp(380.0, 760.0);

        let now_local = Local::now();
        let today_idx = now_local.weekday().num_days_from_monday() as usize;
        let now_min = (now_local.hour() * 60 + now_local.minute()) as u16;
        let now_line_y = (f32::from(now_min) / 1440.0) * GRID_TOTAL_H;

        let total_mins = modal.grid.total_weekly_minutes();
        let win_count = modal.grid.to_windows().len();
        let summary_text = format_weekly_hours(total_mins, win_count);
        let tz_text = format_utc_offset(modal.grid.utc_offset_mins);
        let anim_id = ElementId::Name(format!("sched-modal-{}", modal.anim_gen).into());
        let grid_bounds_cell = self.schedule_grid_bounds.clone();

        let selected_block: Option<(usize, DayBlock)> = modal.grid.selected.and_then(|(d, i)| {
            modal
                .grid
                .days
                .get(d)
                .and_then(|v| v.get(i))
                .copied()
                .map(|b| (d, b))
        });

        let whole_day_effective = modal.copy_scope_whole_day || selected_block.is_none();
        let copy_src_day = selected_block
            .map(|(d, _)| d)
            .unwrap_or(modal.active_day);

        Some(
            div()
                .id("schedule-modal-backdrop")
                .absolute()
                .top(px(48.0))
                .left_0()
                .right_0()
                .bottom_0()
                .p_4()
                .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.72))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_move(cx.listener(|root, ev: &gpui_kit::MouseMoveEvent, window, cx| {
                    let Some(m) = root.schedule_modal.as_mut() else {
                        return;
                    };
                    let Some((drag_day, anchor, curr)) = m.drag else {
                        return;
                    };
                    if !ev.dragging() {
                        root.commit_schedule_drag(window, cx);
                        return;
                    }
                    if let Some(bounds) = root.schedule_grid_bounds.get() {
                        let next_h = pixel_y_to_hour(ev.position.y, bounds.origin.y, HOUR_ROW_H);
                        if next_h != curr {
                            if let Some(m2) = root.schedule_modal.as_mut() {
                                m2.drag = Some((drag_day, anchor, next_h));
                            }
                            cx.notify();
                        }
                    }
                }))
                .capture_any_mouse_up(cx.listener(|root, ev: &gpui_kit::MouseUpEvent, window, cx| {
                    if ev.button == MouseButton::Left
                        && root
                            .schedule_modal
                            .as_ref()
                            .is_some_and(|m| m.drag.is_some())
                    {
                        root.commit_schedule_drag(window, cx);
                    }
                }))
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|root, _, window, cx| {
                        if root
                            .schedule_modal
                            .as_ref()
                            .is_some_and(|m| m.drag.is_some())
                        {
                            root.commit_schedule_drag(window, cx);
                        }
                    }),
                )
                .child(
                    widgets::card()
                        .id("schedule-modal-card")
                        .w_full()
                        .max_w(px(880.0))
                        .max_h(px(modal_max_h))
                        .p_4()
                        .gap_3()
                        .border_color(theme::border_subtle())
                        .with_animation(
                            anim_id,
                            Animation::new(Duration::from_millis(180))
                                .with_easing(|t| cubic_bezier(0.16, 1.0, 0.3, 1.0)(t)),
                            move |el, d| el.opacity(0.35 + 0.65 * d).mt(px((1.0 - d) * 10.0)),
                        )
                        // Top bar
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
                                        .flex_wrap()
                                        .child(
                                            div()
                                                .text_base()
                                                .font_weight(gpui_kit::FontWeight::BOLD)
                                                .text_color(theme::text_primary())
                                                .child(format!(
                                                    "Weekly Schedule — {}",
                                                    modal.profile_name
                                                )),
                                        )
                                        .child(widgets::status_tag(tz_text, theme::text_secondary()))
                                        .child(
                                            div()
                                                .font_family(theme::font_mono())
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child(summary_text),
                                        )
                                        .when(modal.locked, |r| {
                                            r.child(widgets::status_tag(
                                                "LOCKED BASE PROTECTED",
                                                theme::crimson(),
                                            ))
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new("sched-modal-cancel")
                                                .small()
                                                .label("Cancel")
                                                .on_click(cx.listener(|root, _, _, cx| {
                                                    root.close_schedule_modal(cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("sched-modal-apply")
                                                .primary()
                                                .small()
                                                .icon(
                                                    Icon::default()
                                                        .path("icons/check.svg")
                                                        .size(px(13.0)),
                                                )
                                                .label("Apply Schedule")
                                                .on_click(cx.listener(|root, _, _, cx| {
                                                    root.apply_schedule_modal(cx);
                                                })),
                                        ),
                                ),
                        )
                        // Presets bar
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .child(widgets::section_label("PRESETS"))
                                .children(
                                    [
                                        (
                                            "sched-pre-work",
                                            "Workdays 9–17",
                                            SchedulePreset::Workdays9To17,
                                        ),
                                        (
                                            "sched-pre-nights",
                                            "Weeknights 20–07",
                                            SchedulePreset::Weeknights20To07,
                                        ),
                                        (
                                            "sched-pre-study",
                                            "Study 08–22",
                                            SchedulePreset::Study08To22,
                                        ),
                                        (
                                            "sched-pre-clear",
                                            if modal.locked {
                                                "Clear Unlocked"
                                            } else {
                                                "Clear"
                                            },
                                            SchedulePreset::Clear,
                                        ),
                                    ]
                                    .into_iter()
                                    .map(|(id, lbl, preset)| {
                                        Button::new(id)
                                            .xsmall()
                                            .label(lbl)
                                            .on_click(cx.listener(move |root, _, window, cx| {
                                                if let Some(m) = root.schedule_modal.as_mut() {
                                                    m.grid.apply_preset(preset);
                                                    m.error = None;
                                                }
                                                root.sync_schedule_inspector_inputs(window, cx);
                                                cx.notify();
                                            }))
                                    }),
                                ),
                        )
                        // Day headers
                        .child(
                            h_flex()
                                .w_full()
                                .pr(px(6.0))
                                .child(div().w(px(48.0)).flex_shrink_0())
                                .children((0..7usize).map(|d| {
                                    let is_today = d == today_idx;
                                    let is_active = d == modal.active_day;
                                    div()
                                        .flex_1()
                                        .h(px(22.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.0))
                                        .when(is_active, |el| el.bg(theme::bg_control()))
                                        .text_xs()
                                        .font_weight(if is_today || is_active {
                                            gpui_kit::FontWeight::BOLD
                                        } else {
                                            gpui_kit::FontWeight::MEDIUM
                                        })
                                        .text_color(if is_today {
                                            theme::accent()
                                        } else {
                                            theme::text_secondary()
                                        })
                                        .child(DAY_LABELS[d])
                                })),
                        )
                        // Scrollable 24h x 7d grid
                        .child(
                            div()
                                .id("schedule-grid-scroll")
                                .flex_1()
                                .min_h(px(220.0))
                                .w_full()
                                .rounded(px(8.0))
                                .bg(theme::bg_canvas())
                                .border_1()
                                .border_color(theme::border_hairline())
                                .overflow_y_scrollbar()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .h(px(GRID_TOTAL_H))
                                        .child(
                                            // Hour labels gutter
                                            v_flex()
                                                .w(px(48.0))
                                                .h(px(GRID_TOTAL_H))
                                                .flex_shrink_0()
                                                .border_r_1()
                                                .border_color(theme::border_hairline())
                                                .children((0..24u8).map(|h| {
                                                    div()
                                                        .w_full()
                                                        .h(px(HOUR_ROW_H))
                                                        .pr_1p5()
                                                        .flex()
                                                        .items_start()
                                                        .justify_end()
                                                        .font_family(theme::font_mono())
                                                        .text_size(px(10.0))
                                                        .text_color(if h % 6 == 0 {
                                                            theme::text_secondary()
                                                        } else {
                                                            theme::text_muted()
                                                        })
                                                        .child(format!("{h:02}:00"))
                                                })),
                                        )
                                        .child(
                                            // 7 day columns container
                                            h_flex()
                                                .id("schedule-grid-columns")
                                                .relative()
                                                .flex_1()
                                                .h(px(GRID_TOTAL_H))
                                                .child(
                                                    canvas(
                                                        move |bounds, _, _| {
                                                            grid_bounds_cell.set(Some(bounds))
                                                        },
                                                        |_, _, _, _| {},
                                                    )
                                                    .absolute()
                                                    .top_0()
                                                    .left_0()
                                                    .size_full(),
                                                )
                                                .children((0..7usize).map(|day| {
                                                    let blocks = modal.grid.days[day].clone();
                                                    let drag_ghost = modal.drag.and_then(
                                                        |(dd, anchor, curr)| {
                                                            (dd == day).then(|| {
                                                                normalize_drag_range(anchor, curr)
                                                            })
                                                        },
                                                    );
                                                    let is_today = day == today_idx;

                                                    div()
                                                        .id(ElementId::Name(
                                                            format!("sched-day-col-{day}").into(),
                                                        ))
                                                        .relative()
                                                        .flex_1()
                                                        .h(px(GRID_TOTAL_H))
                                                        .when(day > 0, |el| {
                                                            el.border_l_1()
                                                                .border_color(theme::border_hairline())
                                                        })
                                                        // 24 interactive hour cells
                                                        .child(v_flex().size_full().children(
                                                            (0..24u8).map(|hour| {
                                                                let major_div =
                                                                    hour > 0 && hour % 6 == 0;
                                                                div()
                                                                    .id(ElementId::Name(
                                                                        format!(
                                                                            "sched-cell-{day}-{hour}"
                                                                        )
                                                                        .into(),
                                                                    ))
                                                                    .w_full()
                                                                    .h(px(HOUR_ROW_H))
                                                                    .when(hour > 0, |c| {
                                                                        c.border_t_1().border_color(
                                                                            if major_div {
                                                                                theme::border_subtle()
                                                                            } else {
                                                                                theme::with_alpha(
                                                                                    theme::border_hairline(),
                                                                                    0.55,
                                                                                )
                                                                            },
                                                                        )
                                                                    })
                                                                    .cursor_pointer()
                                                                    .hover(|s| {
                                                                        s.bg(theme::with_alpha(
                                                                            theme::accent(),
                                                                            0.08,
                                                                        ))
                                                                    })
                                                                    .on_mouse_down(
                                                                        MouseButton::Left,
                                                                        cx.listener(
                                                                            move |root, _, _, cx| {
                                                                                if let Some(m) = root
                                                                                    .schedule_modal
                                                                                    .as_mut()
                                                                                {
                                                                                    m.drag = Some((
                                                                                        day, hour,
                                                                                        hour,
                                                                                    ));
                                                                                    m.active_day =
                                                                                        day;
                                                                                    m.error = None;
                                                                                    cx.notify();
                                                                                }
                                                                            },
                                                                        ),
                                                                    )
                                                            }),
                                                        ))
                                                        // Current time accent line on today's column
                                                        .when(is_today, |col| {
                                                            col.child(
                                                                div()
                                                                    .absolute()
                                                                    .left_0()
                                                                    .right_0()
                                                                    .top(px(now_line_y))
                                                                    .h(px(2.0))
                                                                    .bg(theme::emerald()),
                                                            )
                                                        })
                                                        // Existing schedule blocks
                                                        .children(blocks.into_iter().enumerate().map(
                                                            |(idx, block)| {
                                                                let is_sel = modal.grid.selected
                                                                    == Some((day, idx));
                                                                let top_y = (f32::from(
                                                                    block.start_min,
                                                                ) / 1440.0)
                                                                    * GRID_TOTAL_H;
                                                                let span_mins = block
                                                                    .end_min
                                                                    .saturating_sub(block.start_min);
                                                                let h_px = ((f32::from(span_mins)
                                                                    / 1440.0)
                                                                    * GRID_TOTAL_H)
                                                                    .max(8.0);
                                                                let base_color = if block.locked_base
                                                                {
                                                                    theme::crimson()
                                                                } else {
                                                                    theme::accent()
                                                                };
                                                                let range_lbl = format!(
                                                                    "{}–{}",
                                                                    format_grid_hhmm(block.start_min),
                                                                    format_grid_hhmm(block.end_min),
                                                                );

                                                                div()
                                                                    .id(ElementId::Name(
                                                                        format!(
                                                                            "sched-blk-{day}-{idx}"
                                                                        )
                                                                        .into(),
                                                                    ))
                                                                    .absolute()
                                                                    .left(px(2.0))
                                                                    .right(px(2.0))
                                                                    .top(px(top_y))
                                                                    .h(px(h_px))
                                                                    .rounded(px(4.0))
                                                                    .bg(theme::with_alpha(
                                                                        base_color,
                                                                        if block.locked_base {
                                                                            0.24
                                                                        } else {
                                                                            0.30
                                                                        },
                                                                    ))
                                                                    .border_1()
                                                                    .border_color(if is_sel {
                                                                        theme::text_primary()
                                                                    } else {
                                                                        base_color
                                                                    })
                                                                    .overflow_hidden()
                                                                    .cursor_pointer()
                                                                    .on_mouse_down(
                                                                        MouseButton::Left,
                                                                        |_, _, cx| {
                                                                            cx.stop_propagation();
                                                                        },
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        move |root, _, window, cx| {
                                                                            if let Some(m) = root
                                                                                .schedule_modal
                                                                                .as_mut()
                                                                            {
                                                                                m.grid.selected =
                                                                                    Some((day, idx));
                                                                                m.active_day = day;
                                                                                m.error = None;
                                                                            }
                                                                            root.sync_schedule_inspector_inputs(window, cx);
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .when(block.locked_base, |el| {
                                                                        el.child(
                                                                            div()
                                                                                .absolute()
                                                                                .left_0()
                                                                                .top_0()
                                                                                .bottom_0()
                                                                                .w(px(3.0))
                                                                                .bg(theme::crimson()),
                                                                        )
                                                                    })
                                                                    .when(h_px >= 15.0, |el| {
                                                                        el.child(
                                                                            h_flex()
                                                                                .w_full()
                                                                                .px_1p5()
                                                                                .pt(px(1.0))
                                                                                .items_center()
                                                                                .justify_between()
                                                                                .gap_1()
                                                                                .child(
                                                                                    div()
                                                                                        .font_family(theme::font_mono())
                                                                                        .text_size(px(10.0))
                                                                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                                                        .text_color(theme::text_primary())
                                                                                        .truncate()
                                                                                        .child(range_lbl),
                                                                                )
                                                                                .when(block.locked_base, |row| {
                                                                                    row.child(
                                                                                        Icon::default()
                                                                                            .path("icons/lock.svg")
                                                                                            .size(px(9.0))
                                                                                            .text_color(theme::crimson()),
                                                                                    )
                                                                                }),
                                                                        )
                                                                    })
                                                            },
                                                        ))
                                                        // Live drag ghost overlay
                                                        .when_some(drag_ghost, |col, (lo, hi)| {
                                                            let top_y = f32::from(lo) * HOUR_ROW_H;
                                                            let h_px = f32::from(hi - lo + 1) * HOUR_ROW_H;
                                                            let ghost_lbl = format!(
                                                                "{:02}:00 – {:02}:00",
                                                                lo,
                                                                hi + 1
                                                            );
                                                            col.child(
                                                                div()
                                                                    .absolute()
                                                                    .left(px(2.0))
                                                                    .right(px(2.0))
                                                                    .top(px(top_y))
                                                                    .h(px(h_px))
                                                                    .rounded(px(4.0))
                                                                    .bg(theme::with_alpha(
                                                                        theme::accent(),
                                                                        0.46,
                                                                    ))
                                                                    .border_1()
                                                                    .border_color(
                                                                        theme::accent_hover(),
                                                                    )
                                                                    .px_1p5()
                                                                    .py(px(1.0))
                                                                    .child(
                                                                        div()
                                                                            .font_family(
                                                                                theme::font_mono(),
                                                                            )
                                                                            .text_size(px(10.0))
                                                                            .font_weight(
                                                                                gpui_kit::FontWeight::BOLD,
                                                                            )
                                                                            .text_color(rgb(0xFFFFFF))
                                                                            .child(ghost_lbl),
                                                                    ),
                                                            )
                                                        })
                                                })),
                                        ),
                                ),
                        )
                        // Selected Block Inspector + Copy Controls
                        .child(
                            widgets::inset_row()
                                .p_2p5()
                                .child(
                                    v_flex()
                                        .w_full()
                                        .gap_2()
                                        .child(match selected_block {
                                            Some((sel_day, blk)) => {
                                                let can_del = !blk.locked_base;
                                                let del_btn = Button::new("sched-delete-block-btn")
                                                    .danger()
                                                    .xsmall()
                                                    .disabled(!can_del)
                                                    .icon(
                                                        Icon::default()
                                                            .path("icons/trash.svg")
                                                            .size(px(12.0)),
                                                    )
                                                    .label("Delete")
                                                    .on_click(cx.listener(|root, _, window, cx| {
                                                        root.delete_selected_schedule_block(
                                                            window, cx,
                                                        );
                                                    }));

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
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                                    .text_color(theme::text_primary())
                                                                    .child(format!(
                                                                        "{} {}–{}",
                                                                        DAY_LABELS[sel_day],
                                                                        format_grid_hhmm(blk.start_min),
                                                                        format_grid_hhmm(blk.end_min),
                                                                    )),
                                                            )
                                                            .when(blk.locked_base, |r| {
                                                                r.child(widgets::status_tag(
                                                                    "LOCKED BASE",
                                                                    theme::crimson(),
                                                                ))
                                                            })
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme::text_muted())
                                                                    .child("Start"),
                                                            )
                                                            .child(
                                                                div().w(px(72.0)).child(
                                                                    Input::new(&self.sched_edit_start_input)
                                                                        .xsmall(),
                                                                ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme::text_muted())
                                                                    .child("End"),
                                                            )
                                                            .child(
                                                                div().w(px(72.0)).child(
                                                                    Input::new(&self.sched_edit_end_input)
                                                                        .xsmall(),
                                                                ),
                                                            )
                                                            .child(
                                                                Button::new("sched-apply-time-btn")
                                                                    .xsmall()
                                                                    .label("Set Times")
                                                                    .on_click(cx.listener(
                                                                        |root, _, window, cx| {
                                                                            root.apply_schedule_inspector_times(window, cx);
                                                                        },
                                                                    )),
                                                            ),
                                                    )
                                                    .child(if !can_del {
                                                        del_btn.tooltip(LOCKED_TOOLTIP)
                                                    } else {
                                                        del_btn
                                                    })
                                                    .into_any_element()
                                            }
                                            None => div()
                                                .text_xs()
                                                .text_color(theme::text_muted())
                                                .child("Click any hour cell to create a 1h block, drag vertically across hours to paint a range, or click an existing block to edit/copy.")
                                                .into_any_element(),
                                        })
                                        .when_some(modal.error.clone(), |col, err| {
                                            col.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme::crimson())
                                                    .child(err),
                                            )
                                        })
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .flex_wrap()
                                                .pt_1()
                                                .border_t_1()
                                                .border_color(theme::border_hairline())
                                                .child(
                                                    h_flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .flex_wrap()
                                                        .child(
                                                            widgets::segmented_track()
                                                                .child(
                                                                    widgets::segmented_button(
                                                                        "sched-copy-scope-blk",
                                                                        "Selected Block",
                                                                        !whole_day_effective,
                                                                        selected_block.is_some(),
                                                                    )
                                                                    .when(
                                                                        selected_block.is_some(),
                                                                        |b| {
                                                                            b.on_click(cx.listener(
                                                                                |root, _, _, cx| {
                                                                                    if let Some(m) =
                                                                                        root.schedule_modal
                                                                                            .as_mut()
                                                                                    {
                                                                                        m.copy_scope_whole_day = false;
                                                                                        cx.notify();
                                                                                    }
                                                                                },
                                                                            ))
                                                                        },
                                                                    ),
                                                                )
                                                                .child(
                                                                    widgets::segmented_button(
                                                                        "sched-copy-scope-day",
                                                                        format!(
                                                                            "Whole Day ({})",
                                                                            DAY_LABELS[copy_src_day]
                                                                        ),
                                                                        whole_day_effective,
                                                                        true,
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        |root, _, _, cx| {
                                                                            if let Some(m) =
                                                                                root.schedule_modal
                                                                                    .as_mut()
                                                                            {
                                                                                m.copy_scope_whole_day = true;
                                                                                cx.notify();
                                                                            }
                                                                        },
                                                                    )),
                                                                ),
                                                        )
                                                        .child(
                                                            Button::new("sched-copy-all-btn")
                                                                .xsmall()
                                                                .icon(
                                                                    Icon::default()
                                                                        .path("icons/copy.svg")
                                                                        .size(px(12.0)),
                                                                )
                                                                .label("Copy to Every Day")
                                                                .on_click(cx.listener(
                                                                    move |root, _, window, cx| {
                                                                        root.copy_schedule_scope(
                                                                            copy_src_day,
                                                                            &[0, 1, 2, 3, 4, 5, 6],
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .flex_wrap()
                                                        .child(
                                                            widgets::segmented_track().children(
                                                                (0..7usize).map(|d| {
                                                                    widgets::segmented_button(
                                                                        ElementId::Name(
                                                                            format!("sched-cp-day-{d}")
                                                                                .into(),
                                                                        ),
                                                                        DAY_LETTERS[d],
                                                                        modal.copy_days[d],
                                                                        true,
                                                                    )
                                                                    .px_2()
                                                                    .on_click(cx.listener(
                                                                        move |root, _, _, cx| {
                                                                            if let Some(m) =
                                                                                root.schedule_modal
                                                                                    .as_mut()
                                                                            {
                                                                                m.copy_days[d] =
                                                                                    !m.copy_days[d];
                                                                                cx.notify();
                                                                            }
                                                                        },
                                                                    ))
                                                                }),
                                                            ),
                                                        )
                                                        .child(
                                                            Button::new("sched-copy-sel-btn")
                                                                .xsmall()
                                                                .disabled(
                                                                    !modal.copy_days.iter().any(|&on| on),
                                                                )
                                                                .label("Copy to Selected")
                                                                .on_click(cx.listener(
                                                                    move |root, _, window, cx| {
                                                                        let targets: Vec<usize> =
                                                                            root.schedule_modal
                                                                                .as_ref()
                                                                                .map(|m| {
                                                                                    (0..7)
                                                                                        .filter(|&d| m.copy_days[d])
                                                                                        .collect()
                                                                                })
                                                                                .unwrap_or_default();
                                                                        root.copy_schedule_scope(
                                                                            copy_src_day,
                                                                            &targets,
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        ),
                                                ),
                                        ),
                                ),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_weekly_hours_and_drag_math_format_cleanly() {
        assert_eq!(format_utc_offset(0), "UTC+00:00");
        assert_eq!(format_utc_offset(330), "UTC+05:30");
        assert_eq!(format_utc_offset(-240), "UTC-04:00");

        assert_eq!(
            format_weekly_hours(0, 0),
            "24/7 · Always active when locked"
        );
        assert_eq!(format_weekly_hours(40 * 60, 1), "40h/wk · 1 window");
        assert_eq!(format_weekly_hours(90, 2), "1h 30m/wk · 2 windows");

        assert_eq!(normalize_drag_range(14, 9), (9, 14));
        assert_eq!(normalize_drag_range(3, 3), (3, 3));
        assert_eq!(normalize_drag_range(20, 28), (20, 23));

        assert_eq!(pixel_y_to_hour(px(100.0), px(100.0), 20.0), 0);
        assert_eq!(pixel_y_to_hour(px(119.0), px(100.0), 20.0), 0);
        assert_eq!(pixel_y_to_hour(px(120.0), px(100.0), 20.0), 1);
        assert_eq!(pixel_y_to_hour(px(60.0), px(100.0), 20.0), 0);
        assert_eq!(pixel_y_to_hour(px(900.0), px(100.0), 20.0), 23);
    }

    #[test]
    fn format_window_chip_groups_weekdays_weekends_and_daily() {
        assert_eq!(
            format_window_chip(&ScheduleWindow {
                days: vec![
                    Weekday::Mon,
                    Weekday::Tue,
                    Weekday::Wed,
                    Weekday::Thu,
                    Weekday::Fri,
                ],
                start_hhmm: "09:00".into(),
                end_hhmm: "17:00".into(),
                utc_offset_mins: 0,
            }),
            "Mon–Fri 09:00–17:00"
        );
        assert_eq!(
            format_window_chip(&ScheduleWindow {
                days: vec![Weekday::Sat, Weekday::Sun],
                start_hhmm: "20:00".into(),
                end_hhmm: "24:00".into(),
                utc_offset_mins: 0,
            }),
            "Sat–Sun 20:00–24:00"
        );
        assert_eq!(
            format_window_chip(&ScheduleWindow {
                days: vec![],
                start_hhmm: "08:00".into(),
                end_hhmm: "22:00".into(),
                utc_offset_mins: 0,
            }),
            "Daily 08:00–22:00"
        );
    }
}
