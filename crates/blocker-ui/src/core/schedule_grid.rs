use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, Timelike, Utc, Weekday};
use shared::schema::{parse_schedule_hhmm, ScheduleWindow};

use super::guards::{validate_end_hhmm, validate_hhmm};

const WEEKDAYS_MON_FIRST: [Weekday; 7] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
    Weekday::Sat,
    Weekday::Sun,
];

const DAY_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MINUTES_PER_DAY: u16 = 1440;
const MINUTES_PER_WEEK: i64 = 10_080;

/// Single contiguous blocked interval `[start_min, end_min)` within one local day (`0..=1440`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayBlock {
    pub start_min: u16,
    pub end_min: u16,
    /// `true` when covered by an already-active locked `Schedule`; cannot be deleted or shrunk.
    pub locked_base: bool,
}

/// Built-in weekly schedule presets for the 24×7 modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulePreset {
    Workdays9To17,
    Weeknights20To07,
    Study08To22,
    Clear,
}

/// Pure, UI-independent 24h × 7d weekly grid state with locked-interval protection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeeklyGridState {
    pub days: [Vec<DayBlock>; 7],
    pub utc_offset_mins: i32,
    pub selected: Option<(usize, usize)>,
}

/// Formats minute-of-day (`0..=1440`) as `HH:MM` (with `1440` formatted as `"24:00"`).
pub fn format_grid_hhmm(min: u16) -> String {
    if min >= MINUTES_PER_DAY {
        "24:00".to_string()
    } else {
        format!("{:02}:{:02}", min / 60, min % 60)
    }
}

fn push_shifted_range(days: &mut [Vec<(u16, u16)>; 7], abs_start: i64, abs_end: i64, delta: i64) {
    let mut cur = abs_start + delta;
    let end = abs_end + delta;
    while cur < end {
        let wrapped = cur.rem_euclid(MINUTES_PER_WEEK);
        let day_idx = (wrapped / i64::from(MINUTES_PER_DAY)) as usize;
        let min_in_day = (wrapped % i64::from(MINUTES_PER_DAY)) as u16;
        let room_in_day = i64::from(MINUTES_PER_DAY - min_in_day);
        let slice = (end - cur).min(room_in_day) as u16;
        days[day_idx].push((min_in_day, min_in_day + slice));
        cur += i64::from(slice);
    }
}

fn coalesce_intervals(intervals: &mut Vec<(u16, u16)>) {
    if intervals.is_empty() {
        return;
    }
    intervals.sort_unstable();
    let mut merged: Vec<(u16, u16)> = Vec::with_capacity(intervals.len());
    for &(s, e) in intervals.iter() {
        if s >= e {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    *intervals = merged;
}

fn expand_windows_to_day_intervals(
    windows: &[ScheduleWindow],
    target_offset_mins: i32,
) -> [Vec<(u16, u16)>; 7] {
    let mut out: [Vec<(u16, u16)>; 7] = Default::default();
    for w in windows {
        let Some(start) = parse_schedule_hhmm(&w.start_hhmm) else {
            continue;
        };
        let Some(end) = parse_schedule_hhmm(&w.end_hhmm) else {
            continue;
        };
        if start >= u32::from(MINUTES_PER_DAY) {
            continue;
        }
        let delta = i64::from(target_offset_mins) - i64::from(w.utc_offset_mins);
        for (day_idx, &weekday) in WEEKDAYS_MON_FIRST.iter().enumerate() {
            if !w.days.is_empty() && !w.days.contains(&weekday) {
                continue;
            }
            let base = (day_idx as i64) * i64::from(MINUTES_PER_DAY);
            if start == end {
                push_shifted_range(&mut out, base, base + i64::from(MINUTES_PER_DAY), delta);
            } else if start < end {
                push_shifted_range(
                    &mut out,
                    base + i64::from(start),
                    base + i64::from(end),
                    delta,
                );
            } else {
                push_shifted_range(
                    &mut out,
                    base + i64::from(start),
                    base + i64::from(MINUTES_PER_DAY) + i64::from(end),
                    delta,
                );
            }
        }
    }
    for day in &mut out {
        coalesce_intervals(day);
    }
    out
}

impl WeeklyGridState {
    /// Builds a 24×7 grid in `utc_offset_mins` from `windows`, protecting any active `locked_windows`.
    /// When `locked_windows` is `Some(&[])`, empty baseline windows represent an active 24/7 lock.
    pub fn from_windows(
        windows: &[ScheduleWindow],
        locked_windows: Option<&[ScheduleWindow]>,
        utc_offset_mins: i32,
    ) -> Self {
        let mut grid = Self {
            days: Default::default(),
            utc_offset_mins,
            selected: None,
        };

        let locked_intervals: [Vec<(u16, u16)>; 7] = match locked_windows {
            Some(lw) if lw.is_empty() => std::array::from_fn(|_| vec![(0, MINUTES_PER_DAY)]),
            Some(lw) => expand_windows_to_day_intervals(lw, utc_offset_mins),
            None => Default::default(),
        };

        for (d, day_locks) in locked_intervals.iter().enumerate() {
            for &(s, e) in day_locks {
                grid.days[d].push(DayBlock {
                    start_min: s,
                    end_min: e,
                    locked_base: true,
                });
            }
        }

        let win_intervals = if windows.is_empty() && locked_windows.is_some_and(<[ScheduleWindow]>::is_empty) {
            std::array::from_fn(|_| vec![(0, MINUTES_PER_DAY)])
        } else {
            expand_windows_to_day_intervals(windows, utc_offset_mins)
        };

        for (d, day_wins) in win_intervals.iter().enumerate() {
            for &(s, e) in day_wins {
                let _ = grid.insert_unlocked_interval(d, s, e);
            }
        }

        grid.selected = None;
        grid
    }

    /// Inserts unlocked interval `[start, end)` on `day`, clipping around `locked_base` blocks
    /// and coalescing touching or overlapping unlocked blocks.
    fn insert_unlocked_interval(&mut self, day: usize, start: u16, end: u16) -> Option<(usize, usize)> {
        if day >= 7 || start >= end || end > MINUTES_PER_DAY {
            return None;
        }

        let locked: Vec<DayBlock> = self.days[day]
            .iter()
            .copied()
            .filter(|b| b.locked_base)
            .collect();

        // Subtract any locked_base intervals from [start, end).
        let mut pending = vec![(start, end)];
        for lb in &locked {
            let mut next_pending = Vec::new();
            for (ps, pe) in pending {
                if pe <= lb.start_min || ps >= lb.end_min {
                    next_pending.push((ps, pe));
                } else {
                    if ps < lb.start_min {
                        next_pending.push((ps, lb.start_min));
                    }
                    if pe > lb.end_min {
                        next_pending.push((lb.end_min, pe));
                    }
                }
            }
            pending = next_pending;
        }

        if pending.is_empty() {
            // Clicked/dragged entirely inside an existing locked block -> select that locked block.
            if let Some(pos) = self.days[day]
                .iter()
                .position(|b| b.locked_base && b.start_min <= start && b.end_min >= end)
            {
                self.selected = Some((day, pos));
                return self.selected;
            }
            return None;
        }

        let mut unlocked: Vec<(u16, u16)> = self.days[day]
            .iter()
            .filter(|b| !b.locked_base)
            .map(|b| (b.start_min, b.end_min))
            .collect();
        let target_marker = pending[0];
        unlocked.extend(pending);
        coalesce_intervals(&mut unlocked);

        let mut combined: Vec<DayBlock> = locked;
        combined.extend(unlocked.into_iter().map(|(s, e)| DayBlock {
            start_min: s,
            end_min: e,
            locked_base: false,
        }));
        combined.sort_unstable_by_key(|b| (b.start_min, b.end_min));
        self.days[day] = combined;

        let idx = self.days[day].iter().position(|b| {
            !b.locked_base && b.start_min <= target_marker.0 && b.end_min >= target_marker.1
        });
        self.selected = idx.map(|i| (day, i));
        self.selected
    }

    /// Adds or merges an hour-cell range `[min_h:00, (max_h + 1):00)` on `day`.
    pub fn add_or_merge_hour_range(
        &mut self,
        day: usize,
        start_hour: u8,
        end_hour_inclusive: u8,
    ) -> Option<(usize, usize)> {
        if day >= 7 {
            return None;
        }
        let lo = u16::from(start_hour.min(end_hour_inclusive).min(23));
        let hi = u16::from(start_hour.max(end_hour_inclusive).min(23));
        self.insert_unlocked_interval(day, lo * 60, (hi + 1) * 60)
    }

    /// Removes block `(day, idx)` unless it is `locked_base`.
    pub fn remove_block(&mut self, day: usize, idx: usize) -> Result<(), String> {
        if day >= 7 || idx >= self.days[day].len() {
            return Err("No schedule block selected.".into());
        }
        if self.days[day][idx].locked_base {
            return Err("Locked schedule intervals cannot be removed while active.".into());
        }
        self.days[day].remove(idx);
        if let Some((sd, si)) = self.selected {
            if sd == day {
                if si == idx {
                    self.selected = None;
                } else if si > idx {
                    self.selected = Some((sd, si - 1));
                }
            }
        }
        Ok(())
    }

    /// Updates exact `Start HH:MM` and `End HH:MM` (allowing `"24:00"`) for block `(day, idx)`.
    /// Locked blocks may only expand (`new_start <= old_start && new_end >= old_end`).
    pub fn update_block_times(
        &mut self,
        day: usize,
        idx: usize,
        start_hhmm: &str,
        end_hhmm: &str,
    ) -> Result<(usize, usize), String> {
        if day >= 7 || idx >= self.days[day].len() {
            return Err("No schedule block selected.".into());
        }
        if !validate_hhmm(start_hhmm) {
            return Err("Start time must be 24h HH:MM (00:00-23:59).".into());
        }
        if !validate_end_hhmm(end_hhmm) {
            return Err("End time must be 24h HH:MM (00:00-24:00).".into());
        }
        let new_start = parse_schedule_hhmm(start_hhmm)
            .ok_or_else(|| "Invalid start time.".to_string())? as u16;
        let new_end = parse_schedule_hhmm(end_hhmm)
            .ok_or_else(|| "Invalid end time.".to_string())? as u16;
        if new_start >= new_end {
            return Err("End time must be after start time (use 24:00 for midnight).".into());
        }

        let curr = self.days[day][idx];
        if curr.locked_base {
            if new_start > curr.start_min || new_end < curr.end_min {
                return Err("Locked schedule intervals cannot be shortened while active.".into());
            }
            self.insert_unlocked_interval(day, new_start, new_end);
            return Ok(self.selected.unwrap_or((day, idx)));
        }

        self.days[day].remove(idx);
        let pos = self
            .insert_unlocked_interval(day, new_start, new_end)
            .unwrap_or((day, 0));
        Ok(pos)
    }

    /// Copies a single block `(src_day, src_idx)` onto each day in `target_days`.
    pub fn copy_block_to_days(&mut self, src_day: usize, src_idx: usize, target_days: &[usize]) {
        let Some(src) = self.days.get(src_day).and_then(|d| d.get(src_idx)).copied() else {
            return;
        };
        for &td in target_days {
            if td < 7 && td != src_day {
                let _ = self.insert_unlocked_interval(td, src.start_min, src.end_min);
            }
        }
        self.selected = Some((src_day, src_idx));
    }

    /// Copies all intervals from `src_day` onto each day in `target_days`, preserving `locked_base` blocks.
    pub fn copy_day_to_days(&mut self, src_day: usize, target_days: &[usize]) {
        if src_day >= 7 {
            return;
        }
        let prev_selected = self.selected;
        let src_intervals: Vec<(u16, u16)> = self.days[src_day]
            .iter()
            .map(|b| (b.start_min, b.end_min))
            .collect();
        let mut overwritten_selected = false;
        for &td in target_days {
            if td < 7 && td != src_day {
                self.days[td].retain(|b| b.locked_base);
                for &(s, e) in &src_intervals {
                    let _ = self.insert_unlocked_interval(td, s, e);
                }
                if prev_selected.is_some_and(|(sd, _)| sd == td) {
                    overwritten_selected = true;
                }
            }
        }
        self.selected = if overwritten_selected {
            None
        } else {
            prev_selected
        };
    }

    /// Applies a built-in preset while preserving any `locked_base` intervals.
    pub fn apply_preset(&mut self, preset: SchedulePreset) {
        for d in 0..7 {
            self.days[d].retain(|b| b.locked_base);
        }
        self.selected = None;

        match preset {
            SchedulePreset::Workdays9To17 => {
                for d in 0..5 {
                    let _ = self.insert_unlocked_interval(d, 9 * 60, 17 * 60);
                }
            }
            SchedulePreset::Weeknights20To07 => {
                for d in 0..5 {
                    let _ = self.insert_unlocked_interval(d, 20 * 60, 24 * 60);
                    let next = (d + 1) % 7;
                    let _ = self.insert_unlocked_interval(next, 0, 7 * 60);
                }
            }
            SchedulePreset::Study08To22 => {
                for d in 0..7 {
                    let _ = self.insert_unlocked_interval(d, 8 * 60, 22 * 60);
                }
            }
            SchedulePreset::Clear => {}
        }
        self.selected = None;
    }

    /// Exports coalesced grid intervals grouped by `(start_hhmm, end_hhmm)` into `ScheduleWindow`s.
    pub fn to_windows(&self) -> Vec<ScheduleWindow> {
        let mut grouped: BTreeMap<(u16, u16), Vec<Weekday>> = BTreeMap::new();
        for (day_idx, blocks) in self.days.iter().enumerate() {
            let mut intervals: Vec<(u16, u16)> =
                blocks.iter().map(|b| (b.start_min, b.end_min)).collect();
            coalesce_intervals(&mut intervals);
            for (s, e) in intervals {
                grouped
                    .entry((s, e))
                    .or_default()
                    .push(WEEKDAYS_MON_FIRST[day_idx]);
            }
        }

        grouped
            .into_iter()
            .map(|((s, e), days)| ScheduleWindow {
                days,
                start_hhmm: format_grid_hhmm(s),
                end_hhmm: format_grid_hhmm(e),
                utc_offset_mins: self.utc_offset_mins,
            })
            .collect()
    }

    /// Returns total scheduled minutes across the week (`0..=10_080`).
    pub fn total_weekly_minutes(&self) -> u32 {
        self.days
            .iter()
            .flat_map(|d| d.iter())
            .map(|b| u32::from(b.end_min.saturating_sub(b.start_min)))
            .sum()
    }

    /// Returns `true` if `now_utc` falls inside any scheduled block (or if `days` is empty = 24/7).
    pub fn is_active_at(&self, now_utc: DateTime<Utc>) -> bool {
        let windows = self.to_windows();
        windows.is_empty() || windows.iter().any(|w| w.matches(now_utc))
    }

    /// Summarizes whether the schedule is `24/7`, `ACTIVE NOW`, or `ARMED · Next ...` at `now_utc`.
    pub fn next_status_summary(&self, now_utc: DateTime<Utc>) -> String {
        let windows = self.to_windows();
        if windows.is_empty() {
            return "24/7 (Always active when locked)".to_string();
        }

        let local_dt = now_utc + chrono::Duration::minutes(i64::from(self.utc_offset_mins));
        let now_day = local_dt.weekday().num_days_from_monday() as usize;
        let now_min = (local_dt.hour() * 60 + local_dt.minute()) as u16;

        let mut merged_days: [Vec<(u16, u16)>; 7] = Default::default();
        for (d, blocks) in self.days.iter().enumerate() {
            merged_days[d] = blocks.iter().map(|b| (b.start_min, b.end_min)).collect();
            coalesce_intervals(&mut merged_days[d]);
        }

        if let Some(mut cur_end) = merged_days[now_day]
            .iter()
            .find(|&&(s, e)| s <= now_min && now_min < e)
            .map(|&(_, e)| e)
        {
            if self.total_weekly_minutes() >= 10_080 {
                return "ACTIVE NOW · 24/7".to_string();
            }
            let mut end_day = now_day;
            let mut hops = 0;
            while cur_end == MINUTES_PER_DAY && hops < 7 {
                let next_day = (end_day + 1) % 7;
                if let Some(&(_, next_end)) = merged_days[next_day].iter().find(|&&(s, _)| s == 0) {
                    end_day = next_day;
                    cur_end = next_end;
                    hops += 1;
                } else {
                    break;
                }
            }
            return if end_day == now_day {
                format!("ACTIVE NOW · until {}", format_grid_hhmm(cur_end))
            } else {
                format!(
                    "ACTIVE NOW · until {} {}",
                    DAY_SHORT[end_day],
                    format_grid_hhmm(cur_end)
                )
            };
        }

        for offset in 0..=7 {
            let d = (now_day + offset) % 7;
            let next_block = merged_days[d].iter().find(|&&(s, _)| {
                if offset == 0 {
                    s > now_min
                } else {
                    true
                }
            });
            if let Some(&(start_min, _)) = next_block {
                let label = match offset {
                    0 => "Today",
                    1 => "Tomorrow",
                    _ => DAY_SHORT[d],
                };
                return format!("ARMED · Next {label} {}", format_grid_hhmm(start_min));
            }
        }

        "ARMED".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc, Weekday};
    use shared::schema::ScheduleWindow;

    #[test]
    fn grid_click_drag_merge_copy_and_locked_preservation() {
        let mut grid = WeeklyGridState::from_windows(&[], None, 0);

        // Click hour 9 -> [540, 600)
        let sel = grid.add_or_merge_hour_range(0, 9, 9);
        assert_eq!(sel, Some((0, 0)));
        assert_eq!(
            grid.days[0],
            vec![DayBlock {
                start_min: 540,
                end_min: 600,
                locked_base: false,
            }]
        );

        // Drag 10..=12 -> merges with [540, 600) to [540, 780) (09:00-13:00)
        let sel = grid.add_or_merge_hour_range(0, 10, 12);
        assert_eq!(sel, Some((0, 0)));
        assert_eq!(
            grid.days[0],
            vec![DayBlock {
                start_min: 540,
                end_min: 780,
                locked_base: false,
            }]
        );

        // Copy Monday to Tue/Wed
        grid.copy_day_to_days(0, &[1, 2]);
        assert_eq!(grid.days[1], grid.days[0]);
        assert_eq!(grid.days[2], grid.days[0]);
        assert_eq!(grid.total_weekly_minutes(), 3 * 240);

        // Export groups [Mon, Tue, Wed] 09:00-13:00
        let wins = grid.to_windows();
        assert_eq!(
            wins,
            vec![ScheduleWindow {
                days: vec![Weekday::Mon, Weekday::Tue, Weekday::Wed],
                start_hhmm: "09:00".into(),
                end_hhmm: "13:00".into(),
                utc_offset_mins: 0,
            }]
        );

        // Locked base preservation: cannot be deleted or shrunk
        let mut locked_grid = WeeklyGridState::from_windows(&wins, Some(&wins), 0);
        assert!(locked_grid.days[0][0].locked_base);
        assert!(locked_grid.remove_block(0, 0).is_err());
        assert!(locked_grid
            .update_block_times(0, 0, "10:00", "13:00")
            .is_err());
        assert!(locked_grid
            .update_block_times(0, 0, "09:00", "12:00")
            .is_err());
        // Expanding a locked block is allowed and preserves locked_base
        assert!(locked_grid
            .update_block_times(0, 0, "09:00", "15:00")
            .is_ok());
        let exported = locked_grid.to_windows();
        assert!(exported
            .iter()
            .any(|w| w.days.contains(&Weekday::Mon) && w.start_hhmm == "09:00" && w.end_hhmm == "15:00"));
    }

    #[test]
    fn grid_handles_24_00_overnight_presets_and_status_summary() {
        let windows = vec![ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "22:00".into(),
            end_hhmm: "06:00".into(),
            utc_offset_mins: 0,
        }];
        let mut grid = WeeklyGridState::from_windows(&windows, None, 0);
        assert_eq!(
            grid.days[0],
            vec![DayBlock {
                start_min: 1320,
                end_min: 1440,
                locked_base: false,
            }]
        );
        assert_eq!(
            grid.days[1],
            vec![DayBlock {
                start_min: 0,
                end_min: 360,
                locked_base: false,
            }]
        );
        let re_exported = grid.to_windows();
        assert!(re_exported.iter().any(|w| w.end_hhmm == "24:00"));

        // Status summary at Mon 10:00 UTC -> ARMED
        let mon_10 = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
        let armed = grid.next_status_summary(mon_10);
        assert!(armed.starts_with("ARMED"), "got: {armed}");

        // Status summary at Mon 23:00 UTC -> ACTIVE NOW
        let mon_23 = Utc.with_ymd_and_hms(2026, 12, 14, 23, 0, 0).unwrap();
        let active = grid.next_status_summary(mon_23);
        assert!(active.starts_with("ACTIVE NOW"), "got: {active}");

        // Presets
        grid.apply_preset(SchedulePreset::Workdays9To17);
        assert_eq!(grid.total_weekly_minutes(), 5 * 8 * 60);

        grid.apply_preset(SchedulePreset::Weeknights20To07);
        assert_eq!(grid.total_weekly_minutes(), 5 * 11 * 60);

        grid.apply_preset(SchedulePreset::Study08To22);
        assert_eq!(grid.total_weekly_minutes(), 7 * 14 * 60);

        grid.apply_preset(SchedulePreset::Clear);
        assert_eq!(grid.total_weekly_minutes(), 0);
        assert!(grid.next_status_summary(mon_10).starts_with("24/7"));
        assert!(grid.is_active_at(mon_10));
    }

    #[test]
    fn grid_preserves_locked_base_across_copy_clear_and_offset_roundtrip() {
        let base_wins = vec![ScheduleWindow {
            days: vec![Weekday::Mon],
            start_hhmm: "00:00".into(),
            end_hhmm: "02:00".into(),
            utc_offset_mins: 0,
        }];
        // Open UTC 00:00-02:00 Mon in UTC-02:00 -> Sun 22:00-24:00 (-120 mins)
        let mut grid = WeeklyGridState::from_windows(&base_wins, Some(&base_wins), -120);
        assert_eq!(
            grid.days[6],
            vec![DayBlock {
                start_min: 1320,
                end_min: 1440,
                locked_base: true,
            }]
        );
        let roundtrip = grid.to_windows();
        assert_eq!(
            shared::schema::schedule_coverage_bitset(&base_wins),
            shared::schema::schedule_coverage_bitset(&roundtrip)
        );

        // Add unlocked block on Mon and copy it to Wed & Sun (Sun already has locked [22:00-24:00))
        grid.add_or_merge_hour_range(0, 9, 10);
        grid.copy_block_to_days(0, 0, &[2, 6]);
        assert!(grid.days[2].iter().any(|b| b.start_min == 540 && b.end_min == 660));
        assert!(grid.days[6].iter().any(|b| b.locked_base && b.start_min == 1320 && b.end_min == 1440));
        assert!(grid.days[6].iter().any(|b| !b.locked_base && b.start_min == 540 && b.end_min == 660));

        // Clear removes only unlocked blocks, keeping Sun locked_base
        grid.apply_preset(SchedulePreset::Clear);
        assert!(grid.days[0].is_empty());
        assert_eq!(
            grid.days[6],
            vec![DayBlock {
                start_min: 1320,
                end_min: 1440,
                locked_base: true,
            }]
        );
    }

    #[test]
    fn copy_day_to_days_preserves_source_selection_and_clears_overwritten_target_selection() {
        let mut grid = WeeklyGridState::from_windows(&[], None, 0);
        grid.add_or_merge_hour_range(0, 9, 10);
        grid.add_or_merge_hour_range(1, 14, 15);
        // Select block on Mon (src_day = 0)
        grid.selected = Some((0, 0));
        grid.copy_day_to_days(0, &[1, 2]);
        assert_eq!(grid.selected, Some((0, 0)));

        // Select block on Tue (day 1), then overwrite Tue & Wed from Mon -> selection on Tue must clear
        grid.selected = Some((1, 0));
        grid.copy_day_to_days(0, &[1, 2]);
        assert_eq!(grid.selected, None);

        // Select block on Fri (day 4), copy Mon to Tue -> Fri selection stays intact
        grid.add_or_merge_hour_range(4, 18, 19);
        grid.selected = Some((4, 0));
        grid.copy_day_to_days(0, &[1]);
        assert_eq!(grid.selected, Some((4, 0)));
    }
}
