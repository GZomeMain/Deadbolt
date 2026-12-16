# Deadbolt Design: Lock Till Date, Weekly 24×7 Scheduler, Long-Window Cooldowns & Extension Parity

**Date:** 2026-12-16
**Status:** Ready for Approval

## 1. Intent & Why

Deadbolt's current `Timer` mode counts monotonic PC-awake seconds (`GetTickCount64`), meaning a timer pauses whenever the computer sleeps or shuts down. Meanwhile, `LockType::Schedule` already uses SNTP-verified calendar time (`lock_end_utc`), but the UI exposes no date picker, conflates pure date-locks with empty-window schedules, cannot run ongoing weekly schedules without an end date, and offers only a basic window-list form rather than a visual weekly planner. `UnlockMethod::Cooldown` is capped at 15 minutes in Quick Lock and raw seconds in the Block Editor, and loses progress across reboots. Finally, the browser extension lacks an `Until Date` Quick Lock/Block Site flow, lacks a Quick Lock domains input and full YouTube quick toggles, formats multi-day countdowns as raw hours, and cannot quick-block the active YouTube channel or open the app from the blocked page.

This design delivers four cohesive upgrades strictly on Deadbolt's 3-tier dark aesthetic (`#0B0B0D` canvas, `#141418` card, `#1C1C22` control, `#24242C` hairline borders, Vermilion `#F05A28` / Amber `#F59E0B` / Crimson `#EF4444` / Emerald `#22C55E`, `Inter` + `JetBrains Mono` in desktop UI; matching palette & typography in the extension):

1. **Lock Till a Date (`UntilDate`)**: First-class calendar-date locking in Block Editor, Quick Lock, `blocker-ctl`, and the browser extension, powered by a compact `dd/mm/yyyy` + `HH:MM` date-time input with an auto-dismissing compact calendar popover.
2. **Integrated 24h × 7d Weekly Schedule Modal**: An in-app overlay modal (no separate OS window) displaying all 24 hours × 7 days where users can click to create a 1-hour block, click-and-drag to span any range, fine-tune times, and copy blocks/days to **Every Day** or **Selected Days**—plus support for ongoing (indefinite) or dated schedules.
3. **Long-Window Cooldowns**: Support cooldowns from seconds up to 30 days with clean presets (`30s`, `5m`, `15m`, `1h`, `6h`, `24h`, `3d`, `7d`), multi-unit inputs, and persisted reboot-resilient cooldown tracking.
4. **Browser Extension Parity & Enhancements**: `Until Date` picker in extension Quick Lock & `Block Site`, Quick Lock websites input + YouTube `Search`/`Live` toggles, 1-click "Block YouTube Channel" for the active tab, multi-day `Xd HH:MM:SS` & target-date display in popup and `blocked.html`, profile search filter, active restrictions summary, and manual sync refresh.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- **Real calendar deadlines**: `UntilDate` and dated `Schedule` profiles unlock at the target UTC instant verified by `LockClockTracker` (`trusted_utc` + SNTP), even if the PC was off/asleep.
- **Zero-friction compact calendar UX (Desktop + Extension)**:
  - Format `dd/mm/yyyy` with smart auto-fill/normalization (e.g., `3/` -> `03/`, `03012027` -> `03/01/2027`, `3/4/26` -> `03/04/2026`).
  - Compact calendar popover opens on focus/click, has **no close/done button**, and disappears immediately when a date is clicked, when the user starts typing in the input, on outside click, or on `Escape`.
- **Visual 24×7 scheduling**:
  - In-app modal (same root-overlay architecture as `unlock_modal.rs`), no new OS window.
  - Shows all 24 hours (`00:00`–`24:00`) across all 7 days (`Mon`–`Sun`).
  - Single click creates a 1-hour block; click-and-drag paints/resizes a contiguous range across hours; clicking an existing block selects it for inspection/deletion/copying.
  - Copy actions: **Copy to Every Day** and **Copy to Selected Days** (Mon–Sun toggle chips), applying either a selected block or an entire day's schedule.
  - Schedules support both **Ongoing (no end date)** and **Lock until date**.
- **Large Cooldowns**:
  - Presets and multi-unit duration controls (`d / h / m / s`) up to 30 days (`2_592_000` seconds) in both Block Editor and Quick Lock.
  - Active cooldown deadlines persist across service restarts/reboots in `PersistedState` (HMAC-protected).
- **Full-featured Extension Popup & Blocked Page**:
  - Support `Until Date` in Quick Lock and `THIS SITE`, Quick Lock website domain entry, YouTube channel quick-block from active YouTube tabs, full YouTube flags (`Shorts`, `Home`, `Search`, `Live`, `No PiP`), multi-day countdowns, profile search, active enforcement summary, and target-date/open-app info on `blocked.html`.

### Non-Goals
- No separate OS window for the scheduler.
- No relaxation of lock immutability invariants (`AGENTS.md`): locked `UntilDate` deadlines cannot be shortened; locked `Schedule` minutes cannot be removed; locked `Cooldown` wait times cannot be reduced.
- No breaking migration of existing `state.json` v2 files.

### Anti-Goals
- Do not leave Quick Lock's cooldown capped at a 15-minute slider.
- Do not allow offline wall-clock jumps to prematurely finish an `UntilDate`, `Schedule`, or persisted `Cooldown`.

---

## 3. Approaches Considered

- **Approach A (Selected): First-class `LockType::UntilDate`, optional `Schedule::lock_end_utc`, persisted `Cooldown` deadlines, & full Extension Parity.**
  - Separates pure date-locking (`UntilDate { lock_end_utc }`) from recurring weekly schedules (`Schedule { windows, lock_end_utc: Option<DateTime<Utc>> }`), adds `active_cooldowns` to `PersistedState`, updates `validate_lock_type_transition` to verify semantic minute-level coverage, and brings the extension popup up to parity with `Until Date` + missing Quick Lock / YouTube controls.
  - *Trade-off*: Touches `schema.rs`, `protocol.rs`, `clock.rs`, `ipc.rs`, `blocker-nmh`, `blocker-ctl`, `blocker-ui`, and `extension/src/`, but keeps all modes conceptually clean, prevents multi-day cooldowns from resetting on reboot, and stays 100% backwards-compatible with existing `state.json` files.
- **Approach B (Rejected): Reuse `LockType::Schedule { windows: [], lock_end_utc }` + in-memory cooldowns.**
  - *Why rejected*: Conflates recurring schedules with one-off date locks, forces sentinel far-future dates for ongoing schedules, and loses multi-hour cooldown progress on reboot.

---

## 4. Architecture & Data Model (`crates/shared`, `crates/blocker-svc`, `crates/blocker-nmh`)

### 4.1 `LockType` & `BlockProfile` (`crates/shared/src/schema.rs`)
1. Add `LockType::UntilDate { lock_end_utc: DateTime<Utc> }`.
2. Update `LockType::Schedule`:
   ```rust
   Schedule {
       #[serde(default)]
       windows: Vec<ScheduleWindow>,
       #[serde(default, skip_serializing_if = "Option::is_none")]
       lock_end_utc: Option<DateTime<Utc>>,
   }
   ```
   - Existing `state.json` v2 files serialize `lock_end_utc` as an RFC3339 string, deserializing into `Some(DateTime<Utc>)` automatically.
   - `ScheduleWindow::matches(now_utc)` & `parse_hhmm`: explicitly support `"24:00"` as end-of-day (`1440` minutes = midnight end of that day) alongside `00:00`..`23:59`, keeping `00:00`–`00:00` (all day) and `22:00`–`06:00` (overnight) working identically.
   - `is_locked_at(now_utc)`:
     - `UntilDate { lock_end_utc }`: `now_utc < *lock_end_utc`
     - `Schedule { lock_end_utc, .. }`: `lock_end_utc.map(|end| now_utc < end).unwrap_or(true)`
   - `is_actively_blocking(now_utc)`:
     - `UntilDate { lock_end_utc }`: `now_utc < *lock_end_utc`
     - `Schedule { windows, lock_end_utc }`: `lock_end_utc.map(|end| now_utc < end).unwrap_or(true) && (windows.is_empty() || windows.iter().any(|w| w.matches(now_utc)))`
   - `display_remaining_secs(now_utc)`:
     - `UntilDate { lock_end_utc }`: `(*lock_end_utc - now_utc).num_seconds().max(0) as u64`
     - `Schedule { lock_end_utc, .. }`: `lock_end_utc.map(|end| (end - now_utc).num_seconds().max(0) as u64).unwrap_or(0)`
   - `mark_unlocked()`: sets `self.enabled = false`.
3. `EffectiveRule::compute_union`:
   - `locked_until_utc`: includes `LockType::UntilDate { lock_end_utc }` and `LockType::Schedule { lock_end_utc: Some(end), .. }`.
   - For ongoing `Schedule` (`lock_end_utc: None`), `remaining_monotonic_secs` is `0` while `locked = true`.
4. **Engineering Call — Semantic Schedule Window Coverage in `validate_lock_type_transition`**:
   - When `Schedule` is locked (`locked == true`), instead of requiring exact `ScheduleWindow` struct equality (which would block merging `09:00–12:00` + `12:00–15:00` into `09:00–15:00` or expanding `[Mon]` to `[Mon, Tue]` in the weekly grid), `validate_lock_type_transition` will evaluate a **7-day × 1440-minute coverage bitset** (mapped in UTC across the canonical week, accounting for each window's `utc_offset_mins`, overnight wrapping, and `"24:00"`).
   - Every `(weekday, minute)` covered by `old_w` (or all 10,080 minutes if `old_w` is empty) must remain covered by `new_w`; otherwise return `TransitionError::RelaxedScheduleWindows`.
   - For `Schedule.lock_end_utc`: `None -> Some(_)` (bounding an ongoing schedule) is rejected (`ShortenedUtcExpiry`), `Some(o) -> Some(n)` with `n < o` is rejected, and `Some(_) -> None` (making it ongoing) is allowed.
   - For `UntilDate`: `new_end < old_end` is rejected (`ShortenedUtcExpiry`).

### 4.2 Persisted Reboot-Resilient Cooldowns (`crates/shared/src/schema.rs`, `clock.rs`, `ipc.rs`)
1. Add to `PersistedState`:
   ```rust
   #[serde(default, skip_serializing_if = "HashMap::is_empty")]
   pub active_cooldowns: HashMap<String, DateTime<Utc>>,
   ```
   storing `unlock_at_utc` per `block_id`.
2. When `RequestUnlockChallenge` is called on a `Cooldown { wait_secs }` block:
   - Look up `state.active_cooldowns.get(&block.id)`. If absent, compute `unlock_at = trusted_utc + wait_secs`, insert into `state.active_cooldowns`, and persist `state.json` immediately so reboots preserve progress.
   - Compute `remaining_secs = (*unlock_at - trusted_utc).num_seconds().max(0) as u64`.
   - Because `LockClockTracker` advances `trusted_utc` only monotonically or via SNTP verification, offline forward clock jumps cannot shortcut multi-hour/multi-day cooldowns.
3. **Engineering Call — Cooldown `wait_secs` Hardening While Locked**:
   - If `UpsertBlock` increases `Cooldown { wait_secs }` from `old_w` to `new_w` while an entry exists in `state.active_cooldowns`, extend the deadline by `new_w - old_w` (`unlock_at + (new_w - old_w)`), so the user must wait the additional time added.
   - If upgraded to `UnlockMethod::Unbreakable`, or when a block is unlocked/deleted/expires, remove `block_id` from `state.active_cooldowns`.
   - Bounds: `wait_secs` clamped/validated between `5` seconds and `2_592_000` seconds (30 days).

### 4.3 Protocol, Service IPC, NMH & CLI (`protocol.rs`, `ipc.rs`, `blocker-nmh`, `blocker-ctl`)
- **`crates/shared/src/protocol.rs`**:
  - Add `LockKind::UntilDate`.
  - Add to `BlockProfileSummary`:
    - `#[serde(default, skip_serializing_if = "Option::is_none")] pub lock_end_utc: Option<DateTime<Utc>>`
    - `#[serde(default)] pub is_ongoing_schedule: bool`
  - Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub until_utc: Option<DateTime<Utc>>` to `AdminRequest::StartQuickLock` and `HbClientMessage::StartQuickLock`.
  - Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub until_utc: Option<DateTime<Utc>>` to `HbClientMessage::BlockSite`, plus optional YouTube quick-lock / channel-block fields:
    - `HbClientMessage::StartQuickLock`: add `#[serde(default)] block_search: Option<bool>`, `#[serde(default)] block_live: Option<bool>`, `#[serde(default)] yt_channels: Vec<String>` (canonical `UC...` or `@handle`, strictly additive in `Blocklist` mode).
    - `AdminRequest::StartQuickLock`: add matching `block_search: Option<bool>`, `block_live: Option<bool>`, `yt_channels: Vec<String>` (all `#[serde(default)]` for backwards compatibility).
    - `HbClientMessage::BlockYoutubeChannel { channel_id: Option<String>, handle: Option<String>, duration_secs: u64, until_utc: Option<DateTime<Utc>>, request_id: Option<String> }` forwarded by `blocker-nmh` to `AdminRequest::StartQuickLock` (`yt_channels`).
- **Engineering Calls — `StartQuickLock` & `StartBlock` Edge Cases (`crates/blocker-svc/src/ipc.rs`)**:
  - **Active `quick-lock` mode consistency**:
    - When `quick-lock` is **inactive/absent**: `until_utc: Some(dt)` (requiring `dt > trusted_utc`) creates `LockType::UntilDate { lock_end_utc: dt }`; `until_utc: None` creates `LockType::Timer { remaining_monotonic_secs: duration_secs }`.
    - When `quick-lock` is **already active as `UntilDate`**:
      - `StartQuickLock` with `until_utc: Some(new_dt)` sets `lock_end_utc = new_dt` if `new_dt >= old_dt` (rejects `ShortenedUtcExpiry` otherwise).
      - `StartQuickLock` with `until_utc: None, duration_secs > 0` (e.g. `+15m` or `BlockSite` add-to-quick-lock) **adds** `duration_secs` to `lock_end_utc` via `extend_lock_duration`.
    - When `quick-lock` is **already active as `Timer`**:
      - `StartQuickLock` with `until_utc: Some(_)` returns `TransitionError::LockTypeChanged` (the UI locks the `Duration | Until Date` switch while `quick-lock` is active, matching Block Editor's lock-type immutability).
  - **`StartBlock` behavior on `UntilDate` & `Schedule`**:
    - On an unlocked `UntilDate` profile whose `lock_end_utc <= trusted_utc`, `StartBlock` with `duration_secs: None` returns a clear error (`"target date is in the past; pick a future date before starting"`).
    - `StartBlock` with `duration_secs: Some(_)` rejects `UntilDate` (just like `Allowance`) and ongoing `Schedule`? Actually: for `UntilDate`, reject `duration_secs` override (use target date directly, and hide duration dropdown in extension popup for `until_date`); for `Schedule` with `Some(end)` or `None`, keep `None` untouched when starting with `duration_secs: None`, and allow `duration_secs: Some(s)` only on bounded/expired schedules or reject if ongoing.
  - **`extend_lock_duration`**: handles `UntilDate { lock_end_utc }` (adds `capped` seconds to `lock_end_utc`) and `Schedule { lock_end_utc: Some(end), .. }` (returns clear error on ongoing `Schedule { lock_end_utc: None, .. }`).
- **`crates/blocker-ctl/src/main.rs`**:
  - Update `format_lock_type`, `format_unlock_method`, and `DryRun` for `UntilDate` and `Schedule { lock_end_utc: Option<DateTime<Utc>>, .. }`, plus human-readable cooldown formatting (`Xd Xh Xm`).

---

## 5. Desktop UI Design (`crates/blocker-ui`)

All components strictly use Deadbolt's theme tokens (`theme.rs`) and helpers (`widgets.rs`).

### 5.1 Compact `dd/mm/yyyy` + `HH:MM` Date-Time Picker (`ui/date_picker.rs`)
Used in: Block Editor (`Until Date` lock type + `Schedule` end-date) and Quick Lock (`Until Date` mode).
- **Inline Controls**:
  - Date input (`dd/mm/yyyy`, monospace `JetBrains Mono`, calendar icon prefix, ~114px wide) + Time input (`HH:MM`, 24h monospace, ~68px wide) + quick target pills (`Tonight 23:59`, `Tomorrow 09:00`, `+3d`, `+7d`).
  - **No close button** on the calendar popover.
- **Popover Trigger & Auto-Dismiss**:
  - Clicking/focusing the date field opens the compact floating calendar card anchored directly below (`bg_card()` `#141418`, `1px` `border_subtle()` `#2E2E38`, `rounded(10.0)`).
  - **Closes automatically** when:
    1. Any valid date cell is clicked (populates `dd/mm/yyyy` and closes immediately),
    2. User **starts typing** in the date input (`InputEvent::Change` driven by user edit, not programmatic sync),
    3. User clicks outside the popover (full-screen transparent dismiss layer) or presses `Escape`.
- **Smart `dd/mm/yyyy` Input Formatter & Parser (Pure + Unit-Tested)**:
  - Forward-typing smart formatting (backspace-safe by comparing previous vs next string length):
    - Typing `3/` -> `03/`; typing `03/4/` -> `03/04/`.
    - Typing continuous digits (`03012027`) -> auto-inserts `/` at boundaries (`03/01/2027`).
    - On blur/submit: parses `d/m/yyyy`, `dd/mm/yyyy`, `d/m/yy` (`yy` -> `2000 + yy`), or `ddmmyyyy`, validates via `NaiveDate::from_ymd_opt`, and normalizes to `dd/mm/yyyy`.
  - `HH:MM` defaults to `23:59` when picking a future date (or `now + 1h` rounded up if today's date is selected and current time is already close/past).

### 5.2 Integrated 24h × 7d Weekly Schedule Modal (`ui/schedule_modal.rs`)
Launched via **"Open Weekly Grid"** in the Schedule tab (which also displays a sleek inline 7×24 mini-heatmap bar preview + status pill `ACTIVE NOW` / `ARMED · Next ...` / `24/7`).
- **In-App Overlay Modal**:
  - Centered modal over dark scrim (`rgba(0,0,0,0.72)`), elevated `widgets::card()` (`max_w 880px`), no OS window.
- **Header & Presets**:
  - Shows profile name, local timezone (`UTC+05:30`), active weekly hours summary (`e.g. 40h/wk · 5 windows`), preset pills (`Workdays 9–17`, `Weeknights 20–07`, `Study 08–22`, `Clear`), `Cancel`, and `Apply Schedule`.
- **Interactive 24h × 7d Grid**:
  - 7 columns (`Mon`–`Sun`) × 24 hour rows (`00:00`–`23:00`, ~21px per hour row so all 24 hours fit cleanly with smooth scroll fallback on compact viewports), subtle dividers at `06:00`, `12:00`, `18:00`, and a live current-time accent line on today's column.
  - **Click empty hour cell**: Creates a default **1-hour block** `[h:00, (h+1):00)` on that day and selects it.
  - **Click-and-drag across cells**: Tracks `drag_day` + `(anchor_hour, current_hour)`, renders a glowing translucent Vermilion (`#F05A28`) ghost block with live `HH:MM - HH:MM` readout, and on mouse-up commits `[min_h:00, max_h+1:00)` merged cleanly into that day's intervals.
  - **Click existing block**: Selects it (highlighted border) to edit exact `Start HH:MM` / `End HH:MM`, delete (`Delete` button or `Backspace`/`Delete` key), or copy.
  - **Copy to Every Day / Selected Days**:
    - Contextual bar below the grid with target scope (`Selected block` vs `Entire day` for the active day):
      - **Copy to Every Day** (one click).
      - **Selected Days** toggle pills (`M T W T F S S`) + **Copy to Selected**.
  - **Lock Immutability**:
    - Saved locked intervals from `existing_block` are tagged `locked_base` (crimson-accented stripe), cannot be removed or shrunk, and are always preserved when merging/saving; users can freely paint additional blocks or copy to more days.

### 5.3 Schedule Sub-Tab, Quick Lock & Cooldown UI Updates
- **Schedule Sub-Tab (`ui/blocks/schedule.rs`)**:
  - Segmented lock types: `Timer` | `Until Date` | `Schedule` | `Daily Cap` | `Work / Break`.
  - `Until Date`: compact `dd/mm/yyyy` + `HH:MM` picker, quick chips, and live target + remaining countdown readout.
  - `Schedule`: mini 7×24 preview card + **"Open Weekly Grid"** button + window chips + `Ongoing (No End Date)` | `Lock Until Date` toggle (with the same compact `dd/mm/yyyy` + `HH:MM` picker when `Lock Until Date` is active).
- **Quick Lock (`ui/home.rs`)**:
  - `Duration` | `Until Date` mode toggle (disabled while `quick-lock` is running so mode can't mismatch active lock).
  - `Cooldown` unlock method: replaces the 15m slider with presets (`30s`, `5m`, `15m`, `1h`, `6h`, `24h`, `3d`) + numeric input + unit selector (`s` | `m` | `h` | `d`) up to 30 days.
- **Block Editor Unlock Tab (`ui/blocks/unlock.rs`), Unlock Modal (`unlock_modal.rs`), & Badges (`actions.rs`)**:
  - Cooldown presets (`30s`, `2m`, `5m`, `15m`, `1h`, `6h`, `24h`, `3d`, `7d`) + value & unit (`s`/`m`/`h`/`d`) input up to 30 days (`2_592_000s`).
  - Human-readable multi-day countdowns (`2d 04:15:00`, `COOLDOWN 6H`, `UNTIL 24 Dec 09:00`).

---

## 6. Browser Extension Design (`extension/src/`)

Styled seamlessly with Deadbolt's dark palette and monospace counters (`popup.css`, `blocked.css`):
1. **Quick Lock `Until Date` + Compact Calendar Popover (`popup.html`, `popup.ts`)**:
   - `Duration` | `Until Date` mode toggle in Quick Lock (locks to active `quick-lock` type when running).
   - Compact `dd/mm/yyyy` + `HH:MM` inputs with the same auto-formatting and auto-closing dark calendar popover (opens on focus/click, closes immediately on date pick, typing, outside click, or Escape—no close button).
   - Quick target chips (`Tonight`, `Tomorrow 9am`, `+3d`, `+7d`).
2. **Other Missing Extension Features**:
   - **Quick Lock Websites Input & Full YouTube Toggles**: Text input (`reddit.com, x.com`) wired to `StartQuickLock.domains`, plus `Search` and `Live` YouTube toggles alongside `Shorts`, `Home Feed`, `No PiP`.
   - **`THIS SITE` Enhancements**:
     - Duration selector expanded (`15m`, `30m`, `1h`, `2h`, `4h`, `24h`, `Until Date`) — when `Until Date` is picked, blocks the domain until the selected date/time.
     - **YouTube Channel Quick-Block**: When the active tab is a YouTube page (`youtube.com/watch`, `/@handle`, `/channel/UC...`, `/shorts/...`), `yt-isolated.ts` responds to a runtime query with `{ channelId, handle, channelName }` so `THIS SITE` offers a 1-click **"Block Channel"** button right alongside **"Block Site"**.
   - **Multi-Day Countdowns & Target Date Display**:
     - `formatCountdown` formats `>= 86400s` as `Xd HH:MM:SS` across `popup.ts` and `blocked.ts`.
     - `UntilDate` profiles show `UNTIL dd/mm HH:MM`; ongoing `Schedule` profiles show `ONGOING` / `ARMED` / `BLOCKING`; `popup.ts` hides the duration-override dropdown on `until_date` profiles.
   - **Active Enforcement Summary & Profile Search**:
     - Expandable/compact chips in Active Enforcement showing active domains / YouTube rules / blocked apps count.
     - Search filter input in Saved Profiles when `profiles.length > 4`.
     - Manual sync refresh button on the connection header pill.
   - **Enhanced `blocked.html` / `blocked.ts`**:
     - Shows `Xd HH:MM:SS` countdown + exact unlock timestamp (`Unlocks 20/12/2026 09:00`) when `locked_until_utc` is present, shows `"ONGOING SCHEDULE"` when ongoing, and adds an **"Open Deadbolt App"** button (`popup_open_ui`).
   - Update `MAX_QUICK_LOCK_SECS` / `MAX_OVERRIDE_SECS` in `popup-protocol.ts` to 30 days (`2_592_000`) and validate `until_utc` RFC3339 timestamps cleanly.

---

## 7. Verification Plan

- **Rust workspace tests (`cargo test --workspace`)**:
  - `shared`: `UntilDate` locking/expiry/immutability, `Schedule` ongoing (`None`), `"24:00"` window matching, 7×1440 minute-coverage immutability (merging/copying allowed, shrinking/removing rejected), `active_cooldowns` persistence & offline clock-tamper resistance across simulated reboot.
  - `blocker-svc`: `StartQuickLock` (`until_utc` + extending `UntilDate` + `yt_channels` + `block_search`/`block_live`), `StartBlock` past-date rejection, `UpsertBlock` cooldown deadline extension when `wait_secs` increases while locked.
  - `blocker-ui`: `dd/mm/yyyy` smart auto-fill/parser edge cases, weekly grid ↔ `ScheduleWindow` coalescing/round-trip & copy-to-days & locked-interval protection, cooldown unit conversion & immutability guards.
- **Extension build & tests (`cd extension && npm run build && npm test`)**:
  - Tests for `popup-protocol.ts` (`until_utc`, `block_youtube_channel`, 30-day cap), `popup-utils.ts` (`Xd HH:MM:SS` formatting, `dd/mm/yyyy` helper), and `rules.ts`.
- **Release build check**: `cargo build --release --workspace` passes with zero errors or release-backdoor violations.
