# Deadbolt v0.3.2 — Lock Till Date, Weekly 24×7 Scheduler, Long Cooldowns & Extension Parity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement first-class `UntilDate` locking with a compact auto-dismissing `dd/mm/yyyy` calendar, an integrated 24h×7d drag-and-copy weekly schedule modal with optional ongoing recurrence, reboot-persistent multi-day cooldowns, full browser extension parity, and prepare release `0.3.2`.

**Architecture:** `crates/shared` adds `LockType::UntilDate`, makes `Schedule.lock_end_utc` optional with 7×1440 minute-coverage immutability validation, and persists `active_cooldowns` in `PersistedState` keyed against `trusted_utc`. `crates/blocker-svc` and `crates/blocker-nmh` handle `until_utc`, persistent cooldown deadlines, and extension YouTube/domain quick-locks, while `crates/blocker-ui` and `extension/src/` render matching dark-themed compact calendars, the in-app 24×7 grid modal, and expanded cooldown/extension controls.

**Tech Stack:** Rust (`x86_64-pc-windows-msvc`), `gpui-kit` v1.0.0 (`gpui-pre`, `component`), `chrono`, `serde`, Plain TypeScript + `esbuild` + Node test runner (`extension/`).

**Spec:** `docs/superpowers/specs/2026-12-16-date-lock-schedule-cooldown-design.md`

## Global Constraints

- Native Rust core (`blocker-svc`, `blocker-watchdog`, `blocker-nmh`, `blocker-ctl`, `blocker-ui`) targeting `x86_64-pc-windows-msvc`; zero Electron, WebView, or Python runtime.
- Plain TypeScript extension (`extension/src/`) compiled into `chromium-mv3`, `chromium-mv2`, `gecko-mv2` with zero runtime UI frameworks or external runtime JS dependencies.
- Release builds contain NO backdoors, unlock overrides, or debug flags; any dev helper stays behind `#[cfg(feature = "dev-bypass")]`.
- NEVER run `sc.exe sdset`, `icacls`, `bcdedit`, or policy lockdowns automatically during coding/tests.
- All OS primitives remain trait-abstracted so `cargo test --workspace` passes without Administrator privileges.
- Lock immutability: active locks (`UntilDate`, `Schedule`, `Cooldown`, etc.) can only be extended/hardened, never shortened or weakened; `state.json` remains backwards-compatible via `serde(default)`.

## Review Focus

1. **Overnight & `"24:00"` schedule transitions across `utc_offset_mins`**: Ensure `22:00`–`24:00`, `00:00`–`24:00`, and `22:00`–`06:00` evaluate identically in `ScheduleWindow::matches`, the 7×1440 coverage bitset, and the 24×7 grid round-trip without dropping the `23:59`–`00:00` minute or overflowing `NaiveTime`.
2. **DST / invalid local times in `dd/mm/yyyy` + `HH:MM` conversion**: Ensure `Local.from_local_datetime` handles ambiguous/non-existent DST hours cleanly with a user-facing validation error rather than panicking.
3. **Backspace & cursor ergonomics in `dd/mm/yyyy` auto-formatter**: Ensure typing `3/` -> `03/` and `03012027` -> `03/01/2027` never traps the user when pressing Backspace across a `/`.
4. **Offline wall-clock jump vs persisted `active_cooldowns`**: Ensure an offline forward Windows clock jump does NOT reduce `active_cooldowns` remaining seconds until SNTP verifies real UTC time.
5. **Active `quick-lock` mode mismatch**: Ensure triggering Quick Lock in `Until Date` mode while a `Timer` Quick Lock is already running is cleanly rejected by `blocker-svc` and blocked in UI/extension.

---

### Task 1: Core Schema, `"24:00"` Windows & Semantic Schedule Immutability (`crates/shared/src/schema.rs`)

**Files:**
- Modify: `crates/shared/src/schema.rs`

**Interfaces:**
- Produces:
  - `LockType::UntilDate { lock_end_utc: DateTime<Utc> }`
  - `LockType::Schedule { windows: Vec<ScheduleWindow>, lock_end_utc: Option<DateTime<Utc>> }`
  - `PersistedState::active_cooldowns: HashMap<String, DateTime<Utc>>`
  - `pub fn parse_schedule_hhmm(raw: &str) -> Option<(u16, bool)>` (returns minutes `0..=1440` and `is_24h`)
  - Semantic 7×1440 minute-coverage verification inside `validate_lock_type_transition`

- [ ] **Step 1: Write failing tests in `crates/shared/src/schema.rs`**

Add unit tests covering:
- `until_date_locks_blocks_and_prevents_shortening` (`is_locked_at`, `is_actively_blocking`, `display_remaining_secs`, `validate_rule_transition` rejecting earlier `lock_end_utc` and allowing later `lock_end_utc`).
- `ongoing_schedule_and_legacy_schedule_deserialization` (`Schedule { windows, lock_end_utc: None }` stays locked indefinitely when enabled; legacy JSON with `"lock_end_utc": "2026-12-20T00:00:00Z"` deserializes into `Some(...)`; `None -> Some` rejected when locked while `Some -> None` allowed).
- `schedule_24_00_and_semantic_coverage_immutability` (`22:00`–`24:00` matches `23:30` and not `00:05`; merging `09:00–12:00` + `12:00–15:00` into `09:00–15:00` and expanding `[Mon]` to `[Mon, Tue]` pass `validate_rule_transition`, while shrinking `09:00–15:00` to `09:00–14:00` fails with `TransitionError::RelaxedScheduleWindows`).

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p shared until_date_locks_blocks_and_prevents_shortening`
Expected: FAIL to compile (`LockType::UntilDate` not defined).

- [ ] **Step 3: Implement schema updates in `crates/shared/src/schema.rs`**

- Add `LockType::UntilDate { lock_end_utc: DateTime<Utc> }` and change `LockType::Schedule.lock_end_utc` to `#[serde(default, skip_serializing_if = "Option::is_none")] Option<DateTime<Utc>>`.
- Update `ScheduleWindow::matches` and add `parse_schedule_hhmm(raw: &str) -> Option<u32>` supporting `"00:00"`..`"23:59"` (`0..1439`) plus `"24:00"` (`1440` as end-of-day: `today && now_mins >= start && now_mins < 1440`).
- Update `BlockProfile::{is_locked_at, is_actively_blocking, display_remaining_secs, mark_unlocked}` and `EffectiveRule::compute_union` for `UntilDate` and optional `Schedule.lock_end_utc`.
- Add `#[serde(default, skip_serializing_if = "HashMap::is_empty")] pub active_cooldowns: HashMap<String, DateTime<Utc>>` to `PersistedState` (and legacy v1 loader).
- Implement `schedule_coverage_bitset(windows: &[ScheduleWindow]) -> [bool; 10_080]` mapping each local `(weekday, minute)` shifted by `-utc_offset_mins` into canonical UTC `[0..10_080)` (all `true` when `windows.is_empty()`); enforce in `validate_lock_type_transition` that every `true` minute in `old_w` remains `true` in `new_w`.
- Update existing `schema.rs` tests that construct `LockType::Schedule` to wrap `lock_end_utc` in `Some(...)`.

- [ ] **Step 4: Run `cargo test -p shared`**

Run: `cargo test -p shared`
Expected: PASS (all existing + new `schema.rs` tests pass).

- [ ] **Step 5: Commit**

```bash
git add crates/shared/src/schema.rs
git commit -m "feat(shared): add UntilDate lock type, ongoing schedules, 24:00 windows, and active_cooldowns"
```

---

### Task 2: Clock Tracker & Protocol Updates (`crates/shared/src/clock.rs`, `crates/shared/src/protocol.rs`)

**Files:**
- Modify: `crates/shared/src/clock.rs`
- Modify: `crates/shared/src/protocol.rs`

**Interfaces:**
- Consumes: `LockType::UntilDate`, `LockType::Schedule { windows, lock_end_utc: Option<DateTime<Utc>> }`, `PersistedState::active_cooldowns`
- Produces:
  - `LockKind::UntilDate`
  - `BlockProfileSummary { ..., lock_end_utc: Option<DateTime<Utc>>, is_ongoing_schedule: bool }`
  - `HbClientMessage::StartQuickLock` (`until_utc`, `block_search`, `block_live`, `yt_channels`), `HbClientMessage::BlockSite` (`until_utc`), `HbClientMessage::BlockYoutubeChannel`
  - `AdminRequest::StartQuickLock` (`until_utc`, `block_search`, `block_live`, `yt_channels`)

- [ ] **Step 1: Write failing tests in `clock.rs` and `protocol.rs`**

- In `clock.rs`:
  - `until_date_expires_at_trusted_utc_and_ignores_offline_jump`: `UntilDate` stays locked on offline forward wall-clock jump, unlocks when SNTP verifies time past `lock_end_utc`.
  - `persisted_cooldown_survives_reboot_and_resists_offline_jump`: `active_cooldowns` entry remains accurate across `LockClockTracker::from_persisted` reboot simulation and offline forward jump, and cleans up expired block cooldown entries when a block expires.
- In `protocol.rs`:
  - `until_date_and_ongoing_schedule_sync_roundtrip`: `BlockProfileSummary::from_profile` sets `LockKind::UntilDate` + `lock_end_utc: Some(...)` + `can_extend: true`, and sets `is_ongoing_schedule: true` + `can_extend: false` for ongoing `Schedule`.
  - `extension_until_utc_and_channel_messages_roundtrip`: serde round-trip for `HbClientMessage::StartQuickLock { until_utc, block_search, block_live, yt_channels, .. }`, `BlockSite { until_utc, .. }`, and `BlockYoutubeChannel`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p shared clock::tests protocol::tests`
Expected: FAIL to compile missing fields/variants.

- [ ] **Step 3: Implement `clock.rs` and `protocol.rs` updates**

- In `clock.rs`:
  - Handle `LockType::UntilDate { lock_end_utc }` (if `self.trusted_utc >= *lock_end_utc && prev_effective.locked { lock_expired = true; }`) and `LockType::Schedule { lock_end_utc: Some(end), .. }` in `tick_with_sntp_result`.
  - Prune `state.active_cooldowns` for any `block_id` whose block is no longer locked (`!b.is_locked_at(self.trusted_utc)`).
  - Add `active_cooldowns: HashMap::new()` in `clock.rs` test fixtures.
- In `protocol.rs`:
  - Add `LockKind::UntilDate`, `BlockProfileSummary::{lock_end_utc, is_ongoing_schedule}` (`can_extend = !matches!(profile.lock_type, LockType::Allowance { .. } | LockType::Schedule { lock_end_utc: None, .. })`).
  - Add `#[serde(default, skip_serializing_if = "Option::is_none")]` fields on `HbClientMessage` (`StartQuickLock`, `BlockSite`, new `BlockYoutubeChannel`) and `AdminRequest::StartQuickLock`.

- [ ] **Step 4: Run `cargo test -p shared`**

Run: `cargo test -p shared`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/shared/src/clock.rs crates/shared/src/protocol.rs
git commit -m "feat(shared): update LockClockTracker and IPC protocol for UntilDate, ongoing Schedule, and cooldowns"
```

---

### Task 3: Service IPC, Cooldown Persistence, NMH & CLI (`blocker-svc`, `blocker-nmh`, `blocker-ctl`)

**Files:**
- Modify: `crates/blocker-svc/src/ipc.rs`
- Modify: `crates/blocker-nmh/src/main.rs`
- Modify: `crates/blocker-ctl/src/main.rs`

**Interfaces:**
- Consumes: Task 1 & Task 2 types
- Produces:
  - Service handlers in `ipc.rs` for persistent `active_cooldowns` (with `5..=2_592_000` bounds & monotonic deadline extension on `UpsertBlock`), `UntilDate` in `StartBlock`/`StartQuickLock`/`extend_lock_duration`, ongoing `Schedule`, `block_search`/`block_live`/`yt_channels` in `StartQuickLock`.
  - NMH forwarding for `until_utc`, `block_search`, `block_live`, `yt_channels`, `BlockYoutubeChannel`.
  - CLI display/syntax updates in `blocker-ctl`.

- [ ] **Step 1: Write failing tests in `blocker-svc/src/ipc.rs` and `blocker-nmh/src/main.rs`**

- In `blocker-svc/src/ipc.rs`:
  - `persisted_cooldown_survives_restart_and_extends_on_hardening`: start cooldown (`wait_secs: 3600`), verify `state.active_cooldowns` persisted; construct a fresh `SharedServiceState` + `UnlockCoordinator` from the saved `StateStore`, verify `RequestUnlockChallenge` resumes remaining seconds; send `UpsertBlock` increasing `wait_secs` to `7200`, verify `active_cooldowns` deadline extended by `+3600s`.
  - `quick_lock_until_date_and_mode_consistency`: `StartQuickLock` with `until_utc: Some(t + 48h)` creates `LockType::UntilDate`; subsequent `StartQuickLock` with `duration_secs: 900, until_utc: None` extends `lock_end_utc` by `+900s`; subsequent `StartQuickLock` with earlier `until_utc` is rejected; starting `Timer` then sending `until_utc: Some(...)` fails with `LockTypeChanged`.
  - `start_block_rejects_past_until_date_and_duration_override`: `StartBlock` with past `UntilDate` fails; `StartBlock` with `duration_secs: Some(60)` on `UntilDate` fails.
- In `blocker-nmh/src/main.rs`:
  - Unit test verifying `BlockYoutubeChannel` and `StartQuickLock { until_utc, yt_channels, block_search, block_live }` map to the expected `AdminRequest::StartQuickLock`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p blocker-svc -p blocker-nmh`
Expected: FAIL (compile errors for missing match arms / new fields).

- [ ] **Step 3: Implement updates in `ipc.rs`, `blocker-nmh/src/main.rs`, and `blocker-ctl/src/main.rs`**

- In `crates/blocker-svc/src/ipc.rs`:
  - Validate `UnlockMethod::Cooldown { wait_secs }` is in `5..=2_592_000` on `UpsertBlock` and `StartQuickLock`.
  - In `RequestUnlockChallenge` / `SubmitUnlockChallenge`: store and read `self.state.active_cooldowns[&block_id]` against `trusted_utc` (persisting via `self.store.save(&self.state)` on first challenge start, and removing on unlock/delete/upgrade to `Unbreakable`).
  - In `UpsertBlock`: if `curr.unlock_method` and `block.unlock_method` are both `Cooldown` with `new_w > old_w`, shift `active_cooldowns[&block.id]` forward by `(new_w - old_w) as i64` seconds.
  - Update `StartBlock`, `StartQuickLock`, `merge_quick_lock_rules`, `build_quick_lock_profile`, and `extend_lock_duration` per Spec §4.3.
- In `crates/blocker-nmh/src/main.rs`:
  - Forward new fields on `StartQuickLock`, `BlockSite`, and `BlockYoutubeChannel` (using `until_utc` or `duration_secs`, `yt_channels`, `block_shorts: Some(false)`, `block_home_feed: Some(false)`).
- In `crates/blocker-ctl/src/main.rs`:
  - Handle `LockType::UntilDate` and `LockType::Schedule { lock_end_utc: Option<_>, .. }` in `format_lock_type` and human-readable `format_unlock_method`.

- [ ] **Step 4: Run workspace tests for core crates**

Run: `cargo test -p shared -p blocker-svc -p blocker-nmh -p blocker-ctl`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/blocker-svc/src/ipc.rs crates/blocker-nmh/src/main.rs crates/blocker-ctl/src/main.rs
git commit -m "feat(svc,nmh,ctl): persist cooldown deadlines, support UntilDate and extension YT/date commands"
```

---

### Task 4: Pure Date/Time Parser, 24×7 Schedule Grid Model & UI Core Logic (`crates/blocker-ui/src/core/`)

**Files:**
- Create: `crates/blocker-ui/src/core/date_input.rs`
- Create: `crates/blocker-ui/src/core/schedule_grid.rs`
- Modify: `crates/blocker-ui/src/core/mod.rs`
- Modify: `crates/blocker-ui/src/core/actions.rs`
- Modify: `crates/blocker-ui/src/core/guards.rs`
- Modify: `crates/blocker-ui/src/core/ipc_client.rs`
- Modify: `crates/blocker-ui/src/core/prefs.rs`

**Interfaces:**
- Produces:
  - `date_input`: `format_dmy_live(prev: &str, next: &str) -> String`, `normalize_dmy_on_blur(raw: &str, today: NaiveDate) -> Option<String>`, `parse_dmy(raw: &str) -> Option<NaiveDate>`, `parse_dmy_hm_to_utc(date_str: &str, time_str: &str) -> Result<DateTime<Utc>, String>`, `month_calendar_cells(year: i32, month: u32) -> Vec<Option<NaiveDate>>` (42 cells Monday-first)
  - `schedule_grid`: `DayBlock { start_min: u16, end_min: u16, locked_base: bool }`, `WeeklyGridState { days: [Vec<DayBlock>; 7], utc_offset_mins: i32, selected: Option<(usize, usize)> }`, methods `from_windows`, `to_windows`, `add_or_merge_hour_range`, `remove_block`, `update_block_times`, `copy_block_to_days`, `copy_day_to_days`, `apply_preset`, `total_weekly_minutes`, `next_status_summary`
  - `actions`: `CooldownUnit { Secs, Mins, Hours, Days }`, `format_duration_human(secs: u64) -> String`, `cooldown_to_secs(val: u64, unit: CooldownUnit) -> u64`, `secs_to_cooldown_parts(secs: u64) -> (u64, CooldownUnit)`
  - `guards`: `validate_hhmm` allowing `"24:00"` for schedule end times (`validate_end_hhmm`), `UiImmutabilityGuards::can_set_until_date` & `can_set_schedule_end`

- [ ] **Step 1: Write failing unit tests in `date_input.rs`, `schedule_grid.rs`, `actions.rs`, and `guards.rs`**

- `date_input.rs`:
  - `live_formatter_auto_pads_and_is_backspace_safe`: `("", "3")` -> `"3"`, `("3", "3/")` -> `"03/"`, `("03/4", "03/4/")` -> `"03/04/"`, `("03/04", "03042027")` -> `"03/04/2027"`, backspace from `"03/"` to `"03"` does NOT re-insert `/`.
  - `blur_normalization_and_utc_conversion`: `"3/4/27"` -> `Some("03/04/2027")`, `"31/02/2027"` -> `None`, invalid `"25:00"` returns `Err`.
- `schedule_grid.rs`:
  - `grid_click_drag_merge_copy_and_locked_preservation`: click hour 9 -> `[540, 600)`; drag 10..=12 -> merges with `[540, 600)` to `[540, 780)` (`09:00–13:00`); `copy_day_to_days(0, &[1, 2])` copies Monday to Tue/Wed; `to_windows` groups `[Mon, Tue, Wed] 09:00-13:00`; `locked_base` blocks cannot be deleted or shrunk.
- `actions.rs` & `guards.rs`:
  - `format_duration_human_formats_days_hours_mins`, `cooldown_unit_conversion_and_bounds`, `validate_end_hhmm_accepts_24_00_and_rejects_24_01`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p blocker-ui`
Expected: FAIL (missing modules & functions).

- [ ] **Step 3: Implement `date_input.rs`, `schedule_grid.rs`, and core updates**

- Implement `date_input.rs` and `schedule_grid.rs` with clean docstrings and zero UI dependencies.
- Update `actions.rs`, `guards.rs`, `ipc_client.rs`, `prefs.rs`:
  - Add `BlockEditorState` fields for `until_date_str`, `until_time_str`, `cooldown_val`, `cooldown_unit`, and `QuickLockPrefs` fields for `until_mode`, `until_date_str`, `until_time_str`, `cooldown_unit` (with `serde(default)`).
  - Update `prepare_editor_profile_for_save`, `sync_editor_selection`, `lock_accent_tone`, `lock_type_badge_info`, `unlock_method_badge_info`, `default_duration_label`, `status_poll_flags`, and `IpcCommand::StartQuickLock` (`until_utc: Option<DateTime<Utc>>`).

- [ ] **Step 4: Run `cargo test -p blocker-ui`**

Run: `cargo test -p blocker-ui`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/blocker-ui/src/core/
git commit -m "feat(ui-core): add dd/mm/yyyy parser, 24x7 schedule grid model, and cooldown unit helpers"
```

---

### Task 5: Desktop UI — Compact Calendar Picker, 24×7 Weekly Schedule Modal & Cooldown/QuickLock Views (`crates/blocker-ui/src/ui/`)

**Files:**
- Create: `crates/blocker-ui/src/ui/date_picker.rs`
- Create: `crates/blocker-ui/src/ui/schedule_modal.rs`
- Modify: `crates/blocker-ui/src/ui/mod.rs`
- Modify: `crates/blocker-ui/src/ui/blocks/mod.rs`
- Modify: `crates/blocker-ui/src/ui/blocks/schedule.rs`
- Modify: `crates/blocker-ui/src/ui/blocks/unlock.rs`
- Modify: `crates/blocker-ui/src/ui/home.rs`
- Modify: `crates/blocker-ui/src/ui/unlock_modal.rs`
- Modify: `crates/blocker-ui/src/ui/shell.rs`

**Interfaces:**
- Consumes: Task 4 `date_input`, `schedule_grid`, `actions`, `guards`, `ipc_client`, `prefs`
- Produces:
  - `DeadboltRoot::render_date_time_picker` + `render_calendar_popover` (reusable for Editor `UntilDate`, Editor `Schedule` end-date, and Home `QuickLock`)
  - `DeadboltRoot::render_schedule_modal` (in-app overlay 24×7 grid)
  - Updated `schedule.rs`, `unlock.rs`, `home.rs`, `unlock_modal.rs`, `shell.rs`

- [ ] **Step 1: Verify `crates/blocker-ui` builds cleanly with existing tests before UI refactor**

Run: `cargo check -p blocker-ui`
Expected: Check succeeds or shows only untouched call-site mismatches from Task 4 (if any `LockType::UntilDate` match arms remain in `ui/`).

- [ ] **Step 2: Implement `ui/date_picker.rs` (Compact `dd/mm/yyyy` + `HH:MM` Picker + Auto-Closing Calendar Popover)**

- Add `DatePickerTarget` enum (`EditorUntilDate`, `QuickLockUntilDate`) and `CalendarPopoverState { target, view_year, view_month }` on `DeadboltRoot`.
- Date `Input` (`dd/mm/yyyy`) + Time `Input` (`HH:MM`) + quick target chips (`Tonight 23:59`, `Tomorrow 09:00`, `+3d`, `+7d`).
- Clicking/focusing date input opens `CalendarPopoverState` anchored below the input (rendered at root layer so it floats cleanly above cards without clipping!).
- Popover has **zero close buttons**:
  - Clicking a date cell fills `dd/mm/yyyy` and immediately clears `calendar_popover = None`.
  - Typing in the date `Input` (`InputEvent::Change` when not suppressed by programmatic `set_value`) immediately sets `calendar_popover = None` and runs `format_dmy_live`.
  - Clicking the transparent backdrop behind the popover or pressing `Escape` closes it.
- Style strictly with `theme::bg_card()`, `theme::border_subtle()`, `theme::accent()` selected day, today ring, dimmed past days, `Inter` + `JetBrains Mono`.

- [ ] **Step 3: Implement `ui/schedule_modal.rs` (Integrated 24h × 7d Weekly Schedule Modal)**

- Add `ScheduleModalState { grid: WeeklyGridState, locked: bool, drag: Option<(usize, u8, u8)>, copy_scope_whole_day: bool, copy_days: [bool; 7], edit_start_hhmm: String, edit_end_hhmm: String, anim_gen: u64 }` on `DeadboltRoot`.
- Render root overlay modal matching `unlock_modal.rs` (`rgba(0,0,0,0.72)` scrim, `widgets::card()` up to `880px` wide).
- Top bar: title, local timezone pill, weekly total hours summary, preset buttons (`Workdays 9–17`, `Weeknights 20–07`, `Study 08–22`, `Clear`), `Cancel`, `Apply Schedule`.
- 7 day columns × 24 hour rows (`00:00`–`23:00`):
  - Hour cell `on_mouse_down(MouseButton::Left)` starts `drag = Some((day, hour, hour))`; `on_mouse_move` updates `(day, anchor, hour)` while mouse button pressed; root `on_mouse_up` commits: if `anchor == hour` (click), adds 1-hour block `[hour*60, (hour+1)*60)` and selects it; if `anchor != hour` (drag), adds `[min*60, (max+1)*60)` and selects it.
  - Existing blocks rendered with Vermilion `#F05A28` (or Crimson `#EF4444` striped when `locked_base`), crisp border when selected, clickable to select, with `Delete` button and inline `Start HH:MM` / `End HH:MM` fields.
  - Copy bar below grid: toggle `Selected Block` | `Whole Day`, **"Copy to Every Day"** button, 7 day chips (`M T W T F S S`) + **"Copy to Selected"** button.

- [ ] **Step 4: Wire `schedule.rs`, `unlock.rs`, `home.rs`, `unlock_modal.rs`, and `shell.rs`**

- `schedule.rs`: 5-way lock-type selector (`Timer`, `Until Date`, `Schedule`, `Daily Cap`, `Work / Break`); `Until Date` uses `render_date_time_picker` + live countdown preview; `Schedule` shows inline 7×24 mini-heatmap bar + status tag (`ACTIVE NOW` / `ARMED` / `24/7`) + **"Open Weekly Grid"** button + window summary chips + `Ongoing` | `Lock Until Date` toggle with `render_date_time_picker`.
- `unlock.rs` & `home.rs`: Upgrade Cooldown to presets (`30s`, `2m`, `5m`, `15m`, `1h`, `6h`, `24h`, `3d`, `7d`) + numeric input + unit selector (`s` | `m` | `h` | `d`) up to 30 days; add `Duration` | `Until Date` mode toggle to Quick Lock (disabled while `quick-lock` is running); format countdowns with `format_duration_human`.
- `unlock_modal.rs`: Format Cooldown countdown & total wait using `format_duration_human`.
- `shell.rs`: Subscribe new inputs (`ed_until_date`, `ed_until_time`, `ql_until_date`, `ql_until_time`, `ed_cooldown_val`, `ql_cooldown_val`, `sched_edit_start`, `sched_edit_end`), handle Escape & mouse-up drag commit, stack `render_schedule_modal` and `render_calendar_popover` in `DeadboltRoot::render`.

- [ ] **Step 5: Build & test `blocker-ui`**

Run: `cargo test -p blocker-ui`
Expected: PASS with zero warnings or errors.

- [ ] **Step 6: Commit**

```bash
git add crates/blocker-ui/src/
git commit -m "feat(ui): add compact dd/mm/yyyy calendar, 24x7 weekly schedule modal, UntilDate, and multi-day cooldown UI"
```

---

### Task 6: Browser Extension Parity & Enhancements (`extension/src/`, `extension/tests/`)

**Files:**
- Modify: `extension/src/shared/rules.ts`
- Modify: `extension/src/shared/popup-protocol.ts`
- Modify: `extension/src/shared/popup-utils.ts`
- Modify: `extension/src/yt-isolated.ts`
- Modify: `extension/src/background.ts`
- Modify: `extension/src/popup.html`
- Modify: `extension/src/popup.css`
- Modify: `extension/src/popup.ts`
- Modify: `extension/src/blocked.html`
- Modify: `extension/src/blocked.css`
- Modify: `extension/src/blocked.ts`
- Modify: `extension/tests/` (add unit tests for new protocol/utils/date helpers)

**Interfaces:**
- Consumes: Task 2 `HbClientMessage` (`until_utc`, `block_search`, `block_live`, `yt_channels`, `block_youtube_channel`), `BlockProfileSummary` (`until_date`, `lock_end_utc`, `is_ongoing_schedule`)
- Produces: Updated compiled extension bundles (`chromium-mv3`, `chromium-mv2`, `gecko-mv2`)

- [ ] **Step 1: Write failing extension tests in `extension/tests/`**

Inspect existing test files in `extension/tests/` and add tests covering:
- `formatCountdown` multi-day formatting (`90061` -> `"1d 01:01:01"`).
- `formatDmyLive` / `parseDmyToUtcIso` smart `dd/mm/yyyy` rules (`"3/"` -> `"03/"`, `"03/4/27"` -> `"03/04/2027"`, past/invalid rejection).
- `buildNmhClientCommand` for `popup_start_quick_lock` with `until_utc`, `domains`, `block_search`, `block_live`, 30-day `MAX_QUICK_LOCK_SECS`, `popup_block_site` with `until_utc`, and `popup_block_youtube_channel`.

- [ ] **Step 2: Run extension tests to verify failure**

Run: `npm --prefix extension test`
Expected: FAIL on missing functions/types.

- [ ] **Step 3: Implement shared TS types/utils, background/content-script channel query, and popup/blocked UI**

- Update `rules.ts`, `popup-protocol.ts` (`MAX_QUICK_LOCK_SECS = 2_592_000`, `MAX_OVERRIDE_SECS = 2_592_000`, `until_utc`, `popup_block_youtube_channel`), `popup-utils.ts` (`Xd HH:MM:SS`, `dd/mm/yyyy` formatter/parser & calendar cell generator).
- In `yt-isolated.ts` + `background.ts`: respond to `{ type: "deadbolt_query_yt_channel" }` with `{ channelId: currentChannelId, handle: currentHandle }` so popup's `THIS SITE` shows a 1-click **"Block Channel"** button on YouTube tabs; handle `popup_block_youtube_channel` and `popup_refresh_sync`.
- In `popup.html` / `popup.css` / `popup.ts`:
  - Quick Lock: `Duration` | `Until Date` mode toggle (locked while `quick-lock` runs), compact `dd/mm/yyyy` + `HH:MM` + auto-closing compact dark calendar popover (zero close button, closes on pick/typing/outside-click/Escape), quick target chips (`Tonight`, `Tomorrow 9am`, `+3d`, `+7d`), Websites input (`domains`), YouTube `Search` & `Live` toggles.
  - `THIS SITE`: add `24h` & `Until Date` options + 1-click **Block Channel** button when on a resolved YouTube channel.
  - Active Enforcement: show active rules summary chips (`N sites`, `YT`, `N apps`) + manual Sync refresh icon in topbar.
  - Saved Profiles: search filter input (when `profiles.length > 4`), `UNTIL dd/mm HH:MM` & `ONGOING` badges, hide duration-override select on `until_date` and `is_ongoing_schedule` profiles.
- In `blocked.html` / `blocked.css` / `blocked.ts`:
  - Multi-day `Xd HH:MM:SS` countdown, unlock target timestamp (`Unlocks dd/mm/yyyy HH:MM`) from `activeRule.locked_until_utc`, `"ONGOING SCHEDULE"` state when `locked && !locked_until_utc && baseSecs === 0`, and **"Open Deadbolt App"** button wired to `popup_open_ui`.

- [ ] **Step 4: Build & test extension**

Run: `node extension/build.mjs && npm --prefix extension test`
Expected: Build outputs all 3 manifest targets cleanly; all tests PASS.

- [ ] **Step 5: Commit**

```bash
git add extension/
git commit -m "feat(extension): add Until Date quick lock, compact calendar, channel quick-block, and popup enhancements"
```

---

### Task 7: Version Bump `0.3.2`, Full Verification & Release Tagging

**Files:**
- Modify: `Cargo.toml:13` (`version = "0.3.2"`)
- Modify: `installer/deadbolt.iss:7` (`#define MyAppVersion "0.3.2"`)
- Modify: `extension/package.json:3` (`"version": "0.3.2"`)
- Modify: `extension/package-lock.json` (if version field present)
- Modify: `Cargo.lock` (refreshed by `cargo test --workspace`)

- [ ] **Step 1: Bump version numbers to `0.3.2`**

Update `Cargo.toml`, `installer/deadbolt.iss`, `extension/package.json`, and `extension/package-lock.json` (sync via `npm --prefix extension install --package-lock-only` or edit) to `0.3.2`, then rebuild extension (`node extension/build.mjs`).

- [ ] **Step 2: Run full Rust & Extension verification**

Run:
- `cargo test --workspace`
- `cargo build --workspace --release --locked`
- `node extension/build.mjs && npm --prefix extension test`
Expected: 100% pass across all Rust crates and extension tests, and clean `--locked` release build.

- [ ] **Step 3: Check release artifacts / installer script**

Run `.\scripts\build-installer.ps1 -SkipRustBuild -SkipExtensionBuild` if Inno Setup / signed XPI is available locally (or note local signing status cleanly).

- [ ] **Step 4: Commit, tag `v0.3.2`, and push (only if user confirms remote push / or commit & tag locally ready for push)**

```bash
git add Cargo.toml Cargo.lock installer/deadbolt.iss extension/
git commit -m "Release v0.3.2: UntilDate lock, 24x7 weekly scheduler, long cooldowns, and extension parity"
git tag v0.3.2
```
