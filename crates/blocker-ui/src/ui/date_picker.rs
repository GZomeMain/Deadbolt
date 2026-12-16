use std::cell::Cell;
use std::rc::Rc;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveTime, Timelike, Utc};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    canvas, div, prelude::FluentBuilder as _, px, rgb, Bounds, Context, ElementId, Entity,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Size,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use shared::schema::LockType;

use crate::core::date_input::{
    format_dmy, format_dmy_live, month_calendar_cells, normalize_dmy_on_blur, parse_dmy,
    parse_dmy_hm_to_utc,
};
use crate::core::guards::{validate_hhmm, UiImmutabilityGuards};
use crate::theme;
use crate::ui::blocks::LOCKED_TOOLTIP;
use crate::ui::shell::DeadboltRoot;
use crate::core::actions::{EditorSubTab, NavView};

const POPOVER_W: f32 = 252.0;
const POPOVER_H: f32 = 260.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatePickerTarget {
    EditorUntilDate,
    QuickLockUntilDate,
}

impl DatePickerTarget {
    pub fn idx(self) -> usize {
        match self {
            Self::EditorUntilDate => 0,
            Self::QuickLockUntilDate => 1,
        }
    }

    fn key_prefix(self) -> &'static str {
        match self {
            Self::EditorUntilDate => "ed-dp",
            Self::QuickLockUntilDate => "ql-dp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarPopoverState {
    pub target: DatePickerTarget,
    pub view_year: i32,
    pub view_month: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickDatePreset {
    Tonight,
    TomorrowMorning,
    Plus3Days,
    Plus7Days,
}

impl QuickDatePreset {
    pub fn all() -> [Self; 4] {
        [
            Self::Tonight,
            Self::TomorrowMorning,
            Self::Plus3Days,
            Self::Plus7Days,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tonight => "Tonight 23:59",
            Self::TomorrowMorning => "Tomorrow 09:00",
            Self::Plus3Days => "+3d",
            Self::Plus7Days => "+7d",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Tonight => "tonight",
            Self::TomorrowMorning => "tomorrow",
            Self::Plus3Days => "plus3d",
            Self::Plus7Days => "plus7d",
        }
    }
}

pub fn prev_month(year: i32, month: u32) -> (i32, u32) {
    if month <= 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    }
}

pub fn next_month(year: i32, month: u32) -> (i32, u32) {
    if month >= 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    }
}

pub fn month_title(year: i32, month: u32) -> String {
    let name = match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "Month",
    };
    format!("{name} {year}")
}

/// Computes an appropriate `HH:MM` when clicking `picked` on the calendar.
///
/// Future dates default to `"23:59"` (preserving an already valid user-entered `HH:MM`);
/// selecting today bumps past/imminent times to `now + 1h` rounded up to 15 minutes (capped at `23:59`).
pub fn smart_time_for_picked_date(
    picked: NaiveDate,
    current_hm: &str,
    now_local: DateTime<Local>,
) -> String {
    let trimmed = current_hm.trim();
    let parsed_curr = if validate_hhmm(trimmed) {
        NaiveTime::parse_from_str(trimmed, "%H:%M").ok()
    } else {
        None
    };

    if picked == now_local.date_naive() {
        let min_future = now_local.time() + chrono::TimeDelta::minutes(5);
        if let Some(t) = parsed_curr {
            if t > min_future {
                return t.format("%H:%M").to_string();
            }
        }
        let target_dt = now_local + chrono::TimeDelta::hours(1);
        if target_dt.date_naive() > picked {
            return "23:59".to_string();
        }
        let total_mins = target_dt.hour() * 60 + target_dt.minute();
        let rounded_mins = ((total_mins + 14) / 15) * 15;
        if rounded_mins >= 24 * 60 {
            "23:59".to_string()
        } else {
            format!("{:02}:{:02}", rounded_mins / 60, rounded_mins % 60)
        }
    } else if let Some(t) = parsed_curr {
        t.format("%H:%M").to_string()
    } else {
        "23:59".to_string()
    }
}

/// Computes local `(NaiveDate, "HH:MM")` for a quick target preset relative to `now_local`.
pub fn quick_date_preset_local(
    preset: QuickDatePreset,
    current_hm: &str,
    now_local: DateTime<Local>,
) -> (NaiveDate, String) {
    let today = now_local.date_naive();
    let valid_hm = if validate_hhmm(current_hm.trim()) {
        Some(current_hm.trim().to_string())
    } else {
        None
    };

    match preset {
        QuickDatePreset::Tonight => {
            if now_local.hour() == 23 && now_local.minute() >= 55 {
                (today + chrono::Days::new(1), "23:59".to_string())
            } else {
                (today, "23:59".to_string())
            }
        }
        QuickDatePreset::TomorrowMorning => (today + chrono::Days::new(1), "09:00".to_string()),
        QuickDatePreset::Plus3Days => (
            today + chrono::Days::new(3),
            valid_hm.unwrap_or_else(|| "23:59".to_string()),
        ),
        QuickDatePreset::Plus7Days => (
            today + chrono::Days::new(7),
            valid_hm.unwrap_or_else(|| "23:59".to_string()),
        ),
    }
}

/// Normalizes typed time strings like `"9:5"` or `"0930"` on blur into `"HH:MM"`.
pub fn normalize_hm_on_blur(raw: &str) -> Option<String> {
    let t = raw.trim();
    if validate_hhmm(t) {
        return Some(t.to_string());
    }
    if let Some((h_s, m_s)) = t.split_once(':') {
        if (1..=2).contains(&h_s.len())
            && (1..=2).contains(&m_s.len())
            && h_s.bytes().all(|b| b.is_ascii_digit())
            && m_s.bytes().all(|b| b.is_ascii_digit())
        {
            let h: u32 = h_s.parse().ok()?;
            let m: u32 = m_s.parse().ok()?;
            let nt = NaiveTime::from_hms_opt(h, m, 0)?;
            return Some(nt.format("%H:%M").to_string());
        }
    } else if t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()) {
        let h: u32 = t[0..2].parse().ok()?;
        let m: u32 = t[2..4].parse().ok()?;
        let nt = NaiveTime::from_hms_opt(h, m, 0)?;
        return Some(nt.format("%H:%M").to_string());
    }
    None
}

/// Evaluates `(date_str, time_str)` against `now` and optional lock-immutability `min_utc`.
pub fn eval_until_preview(
    date_str: &str,
    time_str: &str,
    now: DateTime<Utc>,
    min_utc: Option<DateTime<Utc>>,
) -> Result<(DateTime<Utc>, u64), String> {
    let target = parse_dmy_hm_to_utc(date_str, time_str)?;
    if target <= now {
        return Err("Target date/time must be in the future.".to_string());
    }
    if min_utc.is_some_and(|m| target < m) {
        return Err("Locked: cannot move unlock date earlier than active deadline.".to_string());
    }
    let rem = (target - now).num_seconds().max(0) as u64;
    Ok((target, rem))
}

/// Computes `(left, top)` in window coordinates so the compact calendar stays within viewport bounds.
pub fn compute_popover_position(
    anchor: Bounds<Pixels>,
    viewport: Size<Pixels>,
    pop_w: f32,
    pop_h: f32,
) -> (Pixels, Pixels) {
    let vw: f32 = viewport.width.into();
    let vh: f32 = viewport.height.into();
    let a_left: f32 = anchor.origin.x.into();
    let a_top: f32 = anchor.origin.y.into();
    let a_bottom: f32 = (anchor.origin.y + anchor.size.height).into();

    let max_left = (vw - pop_w - 8.0).max(8.0);
    let left = a_left.clamp(8.0, max_left);

    let below_top = a_bottom + 6.0;
    let top = if below_top + pop_h <= vh - 8.0 || a_top - pop_h - 6.0 < 54.0 {
        below_top.min((vh - pop_h - 8.0).max(54.0))
    } else {
        (a_top - pop_h - 6.0).max(54.0)
    };
    (px(left), px(top))
}

pub fn make_bounds_cells() -> [Rc<Cell<Option<Bounds<Pixels>>>>; 2] {
    [Rc::new(Cell::new(None)), Rc::new(Cell::new(None))]
}

impl DeadboltRoot {
    fn date_time_inputs(&self, target: DatePickerTarget) -> (&Entity<InputState>, &Entity<InputState>) {
        match target {
            DatePickerTarget::EditorUntilDate => {
                (&self.ed_until_date_input, &self.ed_until_time_input)
            }
            DatePickerTarget::QuickLockUntilDate => {
                (&self.ql_until_date_input, &self.ql_until_time_input)
            }
        }
    }

    fn current_target_dmy_hm(&self, target: DatePickerTarget) -> (String, String) {
        match target {
            DatePickerTarget::EditorUntilDate => self
                .editor
                .as_ref()
                .map(|ed| (ed.until_date_str.clone(), ed.until_time_str.clone()))
                .unwrap_or_default(),
            DatePickerTarget::QuickLockUntilDate => (
                self.quick_until_date_str.clone(),
                self.quick_until_time_str.clone(),
            ),
        }
    }

    fn target_min_utc(&self, target: DatePickerTarget) -> Option<DateTime<Utc>> {
        let now = Utc::now();
        match target {
            DatePickerTarget::EditorUntilDate => {
                let ed = self.editor.as_ref()?;
                let existing = self.find_existing_block(&ed.profile.id)?;
                if !existing.is_locked_at(now) {
                    return None;
                }
                match &existing.lock_type {
                    LockType::UntilDate { lock_end_utc } => Some(*lock_end_utc),
                    LockType::Schedule { lock_end_utc, .. } => *lock_end_utc,
                    _ => None,
                }
            }
            DatePickerTarget::QuickLockUntilDate => {
                let ql = self.find_existing_block("quick-lock")?;
                if !ql.is_locked_at(now) {
                    return None;
                }
                match &ql.lock_type {
                    LockType::UntilDate { lock_end_utc } => Some(*lock_end_utc),
                    _ => None,
                }
            }
        }
    }

    fn sync_target_profile_from_strings(&mut self, target: DatePickerTarget) {
        match target {
            DatePickerTarget::EditorUntilDate => {
                let min_utc = self.target_min_utc(target);
                let Some(ed) = self.editor.as_mut() else {
                    return;
                };
                if let Ok(parsed) = parse_dmy_hm_to_utc(&ed.until_date_str, &ed.until_time_str) {
                    let locked = min_utc.is_some();
                    match &mut ed.profile.lock_type {
                        LockType::UntilDate { lock_end_utc } => {
                            if UiImmutabilityGuards::can_set_until_date(locked, min_utc, parsed) {
                                *lock_end_utc = parsed;
                            }
                        }
                        LockType::Schedule {
                            lock_end_utc: Some(end),
                            ..
                        } => {
                            if UiImmutabilityGuards::can_set_schedule_end(
                                locked,
                                min_utc,
                                Some(parsed),
                            ) {
                                *end = parsed;
                            }
                        }
                        _ => {}
                    }
                }
            }
            DatePickerTarget::QuickLockUntilDate => {
                self.save_quick_lock_prefs();
            }
        }
    }

    pub fn set_input_value_suppressed(
        &mut self,
        input: &Entity<InputState>,
        val: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suppress_date_change = true;
        input.update(cx, |s, cx| s.set_value(val, window, cx));
        self.suppress_date_change = false;
    }

    pub fn open_calendar_popover(&mut self, target: DatePickerTarget, cx: &mut Context<Self>) {
        let (date_str, _) = self.current_target_dmy_hm(target);
        let base_date = parse_dmy(&date_str).unwrap_or_else(|| Local::now().date_naive());
        self.calendar_popover = Some(CalendarPopoverState {
            target,
            view_year: base_date.year(),
            view_month: base_date.month(),
        });
        cx.notify();
    }

    pub fn apply_picked_until_date_time(
        &mut self,
        target: DatePickerTarget,
        date_str: String,
        time_str: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            DatePickerTarget::EditorUntilDate => {
                if let Some(ed) = self.editor.as_mut() {
                    ed.until_date_str = date_str.clone();
                    ed.until_time_str = time_str.clone();
                }
            }
            DatePickerTarget::QuickLockUntilDate => {
                self.quick_until_date_str = date_str.clone();
                self.quick_until_time_str = time_str.clone();
            }
        }
        let (d_inp, t_inp) = {
            let (d, t) = self.date_time_inputs(target);
            (d.clone(), t.clone())
        };
        self.set_input_value_suppressed(&d_inp, date_str, window, cx);
        self.set_input_value_suppressed(&t_inp, time_str, window, cx);
        self.sync_target_profile_from_strings(target);
        self.calendar_popover = None;
        cx.notify();
    }

    pub fn handle_date_input_event(
        &mut self,
        target: DatePickerTarget,
        state: Entity<InputState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Focus => {
                self.open_calendar_popover(target, cx);
            }
            InputEvent::Change => {
                if self.suppress_date_change {
                    return;
                }
                self.calendar_popover = None;
                let raw = state.read(cx).value().to_string();
                let (prev, _) = self.current_target_dmy_hm(target);
                let next = format_dmy_live(&prev, &raw);
                match target {
                    DatePickerTarget::EditorUntilDate => {
                        if let Some(ed) = self.editor.as_mut() {
                            ed.until_date_str = next.clone();
                        }
                    }
                    DatePickerTarget::QuickLockUntilDate => {
                        self.quick_until_date_str = next.clone();
                    }
                }
                if next != raw {
                    self.set_input_value_suppressed(&state, next, window, cx);
                }
                self.sync_target_profile_from_strings(target);
                cx.notify();
            }
            InputEvent::Blur => {
                let raw = state.read(cx).value().to_string();
                if let Some(norm) = normalize_dmy_on_blur(&raw, Local::now().date_naive()) {
                    match target {
                        DatePickerTarget::EditorUntilDate => {
                            if let Some(ed) = self.editor.as_mut() {
                                ed.until_date_str = norm.clone();
                            }
                        }
                        DatePickerTarget::QuickLockUntilDate => {
                            self.quick_until_date_str = norm.clone();
                        }
                    }
                    if norm != raw {
                        self.set_input_value_suppressed(&state, norm, window, cx);
                    }
                    self.sync_target_profile_from_strings(target);
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                self.calendar_popover = None;
                cx.notify();
            }
        }
    }

    pub fn handle_time_input_event(
        &mut self,
        target: DatePickerTarget,
        state: Entity<InputState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Focus => {
                if self.calendar_popover.is_some() {
                    self.calendar_popover = None;
                    cx.notify();
                }
            }
            InputEvent::Change => {
                if self.suppress_date_change {
                    return;
                }
                let raw = state.read(cx).value().to_string();
                let mut filtered = String::with_capacity(5);
                for ch in raw.chars() {
                    if ch.is_ascii_digit() || (ch == ':' && !filtered.contains(':')) {
                        filtered.push(ch);
                    }
                    if filtered.len() >= 5 {
                        break;
                    }
                }
                if filtered != raw {
                    self.set_input_value_suppressed(&state, filtered.clone(), window, cx);
                }
                match target {
                    DatePickerTarget::EditorUntilDate => {
                        if let Some(ed) = self.editor.as_mut() {
                            ed.until_time_str = filtered;
                        }
                    }
                    DatePickerTarget::QuickLockUntilDate => {
                        self.quick_until_time_str = filtered;
                    }
                }
                self.sync_target_profile_from_strings(target);
                cx.notify();
            }
            InputEvent::Blur => {
                let raw = state.read(cx).value().to_string();
                if let Some(norm) = normalize_hm_on_blur(&raw) {
                    match target {
                        DatePickerTarget::EditorUntilDate => {
                            if let Some(ed) = self.editor.as_mut() {
                                ed.until_time_str = norm.clone();
                            }
                        }
                        DatePickerTarget::QuickLockUntilDate => {
                            self.quick_until_time_str = norm.clone();
                        }
                    }
                    if norm != raw {
                        self.set_input_value_suppressed(&state, norm, window, cx);
                    }
                    self.sync_target_profile_from_strings(target);
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {}
        }
    }

    pub fn render_date_time_picker(
        &self,
        target: DatePickerTarget,
        date_str: &str,
        time_str: &str,
        min_utc: Option<DateTime<Utc>>,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (date_input, time_input) = self.date_time_inputs(target);
        let bounds_cell = self.date_picker_bounds[target.idx()].clone();
        let prefix_id = target.key_prefix();
        let now_local = Local::now();
        let time_str_owned = time_str.to_string();
        let _ = date_str;

        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .id(ElementId::Name(format!("{prefix_id}-date-wrap").into()))
                            .relative()
                            .w(px(136.0))
                            .when(!disabled, |this| {
                                this.capture_any_mouse_down(cx.listener(
                                    move |root, _, _, cx| {
                                        root.open_calendar_popover(target, cx);
                                    },
                                ))
                            })
                            .child(
                                Input::new(date_input)
                                    .small()
                                    .disabled(disabled)
                                    .prefix(
                                        Icon::default()
                                            .path("icons/calendar.svg")
                                            .size(px(13.0))
                                            .text_color(theme::text_muted()),
                                    ),
                            )
                            .child(
                                canvas(
                                    move |bounds, _, _| bounds_cell.set(Some(bounds)),
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full(),
                            ),
                    )
                    .child(
                        div().w(px(88.0)).child(
                            Input::new(time_input)
                                .small()
                                .disabled(disabled)
                                .prefix(
                                    Icon::default()
                                        .path("icons/clock.svg")
                                        .size(px(13.0))
                                        .text_color(theme::text_muted()),
                                ),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .flex_wrap()
                    .children(QuickDatePreset::all().into_iter().map(|preset| {
                        let (d, hm) = quick_date_preset_local(preset, &time_str_owned, now_local);
                        let d_str = format_dmy(d);
                        let candidate_utc = parse_dmy_hm_to_utc(&d_str, &hm).ok();
                        let allowed = !disabled
                            && candidate_utc.is_some_and(|cand| {
                                UiImmutabilityGuards::can_set_until_date(
                                    min_utc.is_some(),
                                    min_utc,
                                    cand,
                                )
                            });
                        let btn = Button::new(ElementId::Name(
                            format!("{prefix_id}-chip-{}", preset.key()).into(),
                        ))
                        .xsmall()
                        .disabled(!allowed)
                        .label(preset.label())
                        .when(allowed, |b| {
                            b.on_click(cx.listener(move |root, _, window, cx| {
                                root.apply_picked_until_date_time(
                                    target,
                                    d_str.clone(),
                                    hm.clone(),
                                    window,
                                    cx,
                                );
                            }))
                        });
                        if !allowed && min_utc.is_some() {
                            btn.tooltip(LOCKED_TOOLTIP)
                        } else {
                            btn
                        }
                    })),
            )
    }

    pub fn render_calendar_popover(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let pop = self.calendar_popover.as_ref()?.clone();
        let target_visible = match pop.target {
            DatePickerTarget::QuickLockUntilDate => self.active_view == NavView::Home,
            DatePickerTarget::EditorUntilDate => {
                self.active_view == NavView::Blocks
                    && self.editor.as_ref().is_some_and(|ed| {
                        ed.sub_tab == EditorSubTab::ScheduleAndTimer
                            && matches!(
                                ed.profile.lock_type,
                                LockType::UntilDate { .. }
                                    | LockType::Schedule {
                                        lock_end_utc: Some(_),
                                        ..
                                    }
                            )
                    })
            }
        };
        if !target_visible {
            return None;
        }
        let anchor = self.date_picker_bounds[pop.target.idx()].get()?;
        let (left, top) =
            compute_popover_position(anchor, window.viewport_size(), POPOVER_W, POPOVER_H);

        let now_local = Local::now();
        let today = now_local.date_naive();
        let (curr_date_str, curr_time_str) = self.current_target_dmy_hm(pop.target);
        let selected_date = parse_dmy(&curr_date_str);
        let min_utc = self.target_min_utc(pop.target);
        let min_local_date = min_utc.map(|u| u.with_timezone(&Local).date_naive());
        let earliest_day = min_local_date.map(|m| m.max(today)).unwrap_or(today);

        let cells = month_calendar_cells(pop.view_year, pop.view_month);
        let title = month_title(pop.view_year, pop.view_month);
        let (prev_y, prev_m) = prev_month(pop.view_year, pop.view_month);
        let (next_y, next_m) = next_month(pop.view_year, pop.view_month);

        Some(
            div()
                .id("calendar-popover-backdrop")
                .absolute()
                .top(px(48.0))
                .left_0()
                .right_0()
                .bottom_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|root, _, _, cx| {
                        root.calendar_popover = None;
                        cx.notify();
                    }),
                )
                .child(
                    v_flex()
                        .id("calendar-popover-card")
                        .absolute()
                        .top(top - px(48.0))
                        .left(left)
                        .w(px(POPOVER_W))
                        .p_3()
                        .gap_2()
                        .rounded(px(10.0))
                        .bg(theme::bg_card())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .id("cal-prev-month")
                                        .size(px(24.0))
                                        .rounded(px(6.0))
                                        .bg(theme::bg_control())
                                        .border_1()
                                        .border_color(theme::border_hairline())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme::bg_control_hover()))
                                        .on_click(cx.listener(move |root, _, _, cx| {
                                            if let Some(p) = root.calendar_popover.as_mut() {
                                                p.view_year = prev_y;
                                                p.view_month = prev_m;
                                                cx.notify();
                                            }
                                        }))
                                        .child(
                                            Icon::default()
                                                .path("icons/chevron-left.svg")
                                                .size(px(13.0))
                                                .text_color(theme::text_primary()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(theme::text_primary())
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .id("cal-next-month")
                                        .size(px(24.0))
                                        .rounded(px(6.0))
                                        .bg(theme::bg_control())
                                        .border_1()
                                        .border_color(theme::border_hairline())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme::bg_control_hover()))
                                        .on_click(cx.listener(move |root, _, _, cx| {
                                            if let Some(p) = root.calendar_popover.as_mut() {
                                                p.view_year = next_y;
                                                p.view_month = next_m;
                                                cx.notify();
                                            }
                                        }))
                                        .child(
                                            Icon::default()
                                                .path("icons/chevron-right.svg")
                                                .size(px(13.0))
                                                .text_color(theme::text_primary()),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(2.0))
                                .children(["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].into_iter().map(
                                    |wd| {
                                        div()
                                            .w(px(30.0))
                                            .h(px(18.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .font_family(theme::font_mono())
                                            .text_size(px(10.0))
                                            .text_color(theme::text_muted())
                                            .child(wd)
                                    },
                                )),
                        )
                        .child(v_flex().w_full().gap(px(2.0)).children(
                            cells.chunks(7).enumerate().map(|(row_idx, week)| {
                                h_flex()
                                    .id(ElementId::Name(format!("cal-row-{row_idx}").into()))
                                    .w_full()
                                    .gap(px(2.0))
                                    .children(week.iter().enumerate().map(|(col_idx, cell)| {
                                        let Some(day) = *cell else {
                                            return div().size(px(30.0)).into_any_element();
                                        };
                                        let is_disabled = day < earliest_day;
                                        let is_selected = selected_date == Some(day);
                                        let is_today = day == today;
                                        let day_num = day.day().to_string();
                                        let dmy = format_dmy(day);
                                        let time_for_day = smart_time_for_picked_date(
                                            day,
                                            &curr_time_str,
                                            now_local,
                                        );
                                        let target = pop.target;

                                        div()
                                            .id(ElementId::Name(
                                                format!("cal-day-{row_idx}-{col_idx}").into(),
                                            ))
                                            .size(px(30.0))
                                            .rounded(px(6.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .font_family(theme::font_mono())
                                            .text_xs()
                                            .when(is_selected, |el| {
                                                el.bg(theme::accent())
                                                    .text_color(rgb(0xFFFFFF))
                                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                            })
                                            .when(!is_selected && is_today, |el| {
                                                el.border_1()
                                                    .border_color(theme::accent())
                                                    .text_color(theme::text_primary())
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            })
                                            .when(!is_selected && !is_today && !is_disabled, |el| {
                                                el.text_color(theme::text_primary())
                                            })
                                            .when(is_disabled, |el| {
                                                el.text_color(theme::text_muted()).opacity(0.35)
                                            })
                                            .when(!is_disabled, |el| {
                                                el.cursor_pointer()
                                                    .when(!is_selected, |h| {
                                                        h.hover(|s| s.bg(theme::bg_control_hover()))
                                                    })
                                                    .on_click(cx.listener(
                                                        move |root, _, window, cx| {
                                                            root.apply_picked_until_date_time(
                                                                target,
                                                                dmy.clone(),
                                                                time_for_day.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                            })
                                            .child(day_num)
                                            .into_any_element()
                                    }))
                            }),
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn month_navigation_and_titles_wrap_cleanly() {
        assert_eq!(prev_month(2026, 1), (2025, 12));
        assert_eq!(prev_month(2026, 12), (2026, 11));
        assert_eq!(next_month(2026, 12), (2027, 1));
        assert_eq!(next_month(2026, 5), (2026, 6));
        assert_eq!(month_title(2026, 12), "December 2026");
        assert_eq!(month_title(2027, 1), "January 2027");
    }

    #[test]
    fn smart_time_defaults_and_normalizes_cleanly() {
        let now_local = Local
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 12, 16)
                    .unwrap()
                    .and_hms_opt(14, 20, 0)
                    .unwrap(),
            )
            .unwrap();
        let today = now_local.date_naive();
        let tomorrow = today + chrono::Days::new(1);

        // Future date defaults invalid/empty time to 23:59 and preserves valid user time
        assert_eq!(smart_time_for_picked_date(tomorrow, "", now_local), "23:59");
        assert_eq!(
            smart_time_for_picked_date(tomorrow, "09:30", now_local),
            "09:30"
        );

        // Today bumps past time to ~now+1h rounded up to 15m, preserves strictly future time
        assert_eq!(
            smart_time_for_picked_date(today, "10:00", now_local),
            "15:30"
        );
        assert_eq!(
            smart_time_for_picked_date(today, "20:00", now_local),
            "20:00"
        );

        assert_eq!(normalize_hm_on_blur("9:5"), Some("09:05".to_string()));
        assert_eq!(normalize_hm_on_blur("0930"), Some("09:30".to_string()));
        assert_eq!(normalize_hm_on_blur("24:00"), None);
    }

    #[test]
    fn quick_presets_and_eval_preview_validate_bounds() {
        let now_local = Local
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(2026, 12, 16)
                    .unwrap()
                    .and_hms_opt(10, 0, 0)
                    .unwrap(),
            )
            .unwrap();
        let (d_tonight, t_tonight) =
            quick_date_preset_local(QuickDatePreset::Tonight, "12:00", now_local);
        assert_eq!(d_tonight, NaiveDate::from_ymd_opt(2026, 12, 16).unwrap());
        assert_eq!(t_tonight, "23:59");

        let (d_tmr, t_tmr) =
            quick_date_preset_local(QuickDatePreset::TomorrowMorning, "23:59", now_local);
        assert_eq!(d_tmr, NaiveDate::from_ymd_opt(2026, 12, 17).unwrap());
        assert_eq!(t_tmr, "09:00");

        let (d_3d, t_3d) =
            quick_date_preset_local(QuickDatePreset::Plus3Days, "18:00", now_local);
        assert_eq!(d_3d, NaiveDate::from_ymd_opt(2026, 12, 19).unwrap());
        assert_eq!(t_3d, "18:00");

        let now_utc = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        assert!(eval_until_preview("01/01/2020", "09:00", now_utc, None).is_err());
        let min_utc = Some(now_utc + chrono::Duration::days(5));
        assert!(eval_until_preview("18/12/2026", "23:59", now_utc, min_utc).is_err());
        assert!(eval_until_preview("25/12/2026", "23:59", now_utc, min_utc).is_ok());
    }
}
