import { api, sendRuntimeMessage, storageGet } from "./shared/browser-shim";
import type {
  PopupBroadcastMessage,
  PopupCommandResponse,
  PopupStateSnapshot,
} from "./shared/popup-protocol";
import {
  formatCountdown,
  isSyncStale,
  parseQuickLockMinutes,
  tickRemainingSecs,
} from "./shared/popup-utils";
import {
  isRuleLocked,
  type BlockProfileSummary,
  type EffectiveRule,
  type RoutinePhase,
} from "./shared/rules";

const DEFAULT_STATE: PopupStateSnapshot = {
  connected: false,
  lastSyncAtMs: null,
  lastError: null,
  rulesVersion: 0,
  activeRule: null,
  profiles: [],
  allowanceRemainingSecs: null,
  routinePhase: null,
  routinePhaseRemainingSecs: null,
  routineRemainingCycles: null,
};

let currentState: PopupStateSnapshot = { ...DEFAULT_STATE };
let commandInFlight = false;
let zeroRefreshTriggeredForSync: number | null = null;
let feedbackTimer: number | null = null;

const brandSubtitleEl = document.getElementById("brand-subtitle");
const connBadgeEl = document.getElementById("conn-badge");
const connLabelEl = document.getElementById("conn-label");
const summaryPanelEl = document.getElementById("active-summary");
const summaryPillEl = document.getElementById("summary-state-pill");
const primaryCountdownEl = document.getElementById("primary-countdown");
const summaryMetaEl = document.getElementById("summary-meta");
const activeHighlightsEl = document.getElementById("active-highlights");
const feedbackBannerEl = document.getElementById("feedback-banner");
const profilesCountEl = document.getElementById("profiles-count");
const profilesListEl = document.getElementById("profiles-list");
const customFormEl = document.getElementById("custom-quick-lock-form") as HTMLFormElement | null;
const customInputEl = document.getElementById("custom-minutes-input") as HTMLInputElement | null;
const customBtnEl = document.getElementById("custom-lock-btn") as HTMLButtonElement | null;
const presetButtons = Array.from(
  document.querySelectorAll<HTMLButtonElement>(".btn-preset[data-minutes]")
);

function setFeedback(text: string | null, kind: "success" | "error" | "info" = "info"): void {
  if (!feedbackBannerEl) return;
  if (feedbackTimer !== null) {
    clearTimeout(feedbackTimer);
    feedbackTimer = null;
  }
  if (!text) {
    feedbackBannerEl.hidden = true;
    feedbackBannerEl.textContent = "";
    feedbackBannerEl.className = "feedback-banner";
    return;
  }
  feedbackBannerEl.hidden = false;
  feedbackBannerEl.textContent = text;
  feedbackBannerEl.className = `feedback-banner ${
    kind === "error" ? "is-error" : kind === "success" ? "is-success" : ""
  }`.trim();
  if (kind !== "error") {
    feedbackTimer = window.setTimeout(() => {
      if (feedbackBannerEl) {
        feedbackBannerEl.hidden = true;
      }
      feedbackTimer = null;
    }, 3500);
  }
}

function getProfileBaseSecs(p: BlockProfileSummary): number {
  if (p.lock_type === "routine") {
    return p.routine_phase_remaining_secs ?? p.remaining_secs ?? 0;
  }
  if (p.lock_type === "allowance") {
    return p.allowance_remaining_secs ?? p.remaining_secs ?? 0;
  }
  return p.remaining_secs ?? 0;
}

function shouldProfileTick(p: BlockProfileSummary): boolean {
  return p.locked && p.lock_type !== "allowance";
}

function computeHeroBaseSecs(state: PopupStateSnapshot): { baseSecs: number; shouldTick: boolean } {
  let maxSecs = 0;
  let anyTick = false;

  for (const p of state.profiles) {
    if (!p.locked) continue;
    if (p.lock_type === "allowance" && !p.actively_blocking) continue;
    const secs = getProfileBaseSecs(p);
    if (secs >= maxSecs) {
      maxSecs = secs;
    }
    if (shouldProfileTick(p) && secs > 0) {
      anyTick = true;
    }
  }

  const ruleSecs = state.activeRule?.remaining_monotonic_secs ?? 0;
  if (isRuleLocked(state.activeRule) && ruleSecs > maxSecs) {
    maxSecs = ruleSecs;
    anyTick = true;
  }

  return { baseSecs: maxSecs, shouldTick: anyTick };
}

function createEl<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
}

function renderConnectionHeader(state: PopupStateSnapshot, nowMs: number): void {
  const stale = state.connected && isSyncStale(state.lastSyncAtMs, nowMs);
  if (connBadgeEl && connLabelEl) {
    if (!state.connected) {
      connBadgeEl.className = "conn-badge conn-disconnected";
      connLabelEl.textContent = "DISCONNECTED";
      connBadgeEl.title = state.lastError || "Deadbolt native host is disconnected";
    } else if (stale) {
      connBadgeEl.className = "conn-badge conn-stale";
      connLabelEl.textContent = "STALE";
      connBadgeEl.title = "Connected, waiting for fresh sync from Deadbolt service";
    } else {
      connBadgeEl.className = "conn-badge conn-connected";
      connLabelEl.textContent = "CONNECTED";
      connBadgeEl.title = "Connected to Deadbolt service";
    }
  }

  if (brandSubtitleEl) {
    const lockedCount = state.profiles.filter((p) => p.locked).length;
    if (lockedCount > 0) {
      brandSubtitleEl.textContent = `${lockedCount} ACTIVE LOCK${lockedCount > 1 ? "S" : ""}`;
    } else if (isRuleLocked(state.activeRule)) {
      brandSubtitleEl.textContent = "LOCK ACTIVE";
    } else {
      brandSubtitleEl.textContent = "ENFORCER";
    }
  }
}

function renderSummary(state: PopupStateSnapshot, nowMs: number): void {
  const activeProfiles = state.profiles.filter((p) => p.locked);
  const effectiveLocked = isRuleLocked(state.activeRule);
  const anyLocked = activeProfiles.length > 0 || effectiveLocked;

  if (summaryPanelEl) {
    summaryPanelEl.classList.toggle("is-locked", anyLocked);
  }

  if (summaryPillEl) {
    if (effectiveLocked) {
      summaryPillEl.className = "tag tag-vermilion";
      summaryPillEl.textContent = "ENFORCING";
    } else if (activeProfiles.length > 0) {
      summaryPillEl.className = "tag tag-ochre";
      summaryPillEl.textContent = "LOCKED";
    } else {
      summaryPillEl.className = "tag tag-muted";
      summaryPillEl.textContent = "IDLE";
    }
  }

  const { baseSecs, shouldTick } = computeHeroBaseSecs(state);
  if (primaryCountdownEl) {
    primaryCountdownEl.dataset.baseSecs = String(baseSecs);
    primaryCountdownEl.dataset.shouldTick = shouldTick ? "1" : "0";
    primaryCountdownEl.textContent = formatCountdown(
      tickRemainingSecs(baseSecs, state.lastSyncAtMs, nowMs, shouldTick)
    );
  }

  if (summaryMetaEl) {
    if (!anyLocked) {
      summaryMetaEl.textContent = "No active lock";
    } else if (activeProfiles.length > 0) {
      const blockingCount = activeProfiles.filter((p) => p.actively_blocking).length;
      summaryMetaEl.textContent =
        blockingCount > 0
          ? `${blockingCount} enforcing · ${activeProfiles.length} locked`
          : `${activeProfiles.length} locked profile${activeProfiles.length > 1 ? "s" : ""}`;
    } else {
      summaryMetaEl.textContent = "Strict lock active";
    }
  }

  if (!activeHighlightsEl) return;
  activeHighlightsEl.replaceChildren();

  const highlightRows: HTMLElement[] = [];

  if (typeof state.allowanceRemainingSecs === "number") {
    const row = createEl("div", "highlight-item");
    row.appendChild(createEl("span", "highlight-name", "Allowance remaining"));
    const val = createEl(
      "span",
      "highlight-value",
      state.allowanceRemainingSecs > 0
        ? formatCountdown(state.allowanceRemainingSecs)
        : "00:00:00 (exhausted)"
    );
    row.appendChild(val);
    highlightRows.push(row);
  }

  if (state.routinePhase) {
    const row = createEl("div", "highlight-item");
    const phaseLabel = state.routinePhase === "break" ? "Break" : "Work";
    const cyclesSuffix =
      typeof state.routineRemainingCycles === "number"
        ? ` · ${state.routineRemainingCycles} cycle${state.routineRemainingCycles === 1 ? "" : "s"}`
        : "";
    row.appendChild(createEl("span", "highlight-name", `Routine (${phaseLabel}${cyclesSuffix})`));
    const baseRoutineSecs = state.routinePhaseRemainingSecs ?? 0;
    const val = createEl(
      "span",
      "highlight-value js-tick",
      formatCountdown(tickRemainingSecs(baseRoutineSecs, state.lastSyncAtMs, nowMs, baseRoutineSecs > 0))
    );
    val.dataset.baseSecs = String(baseRoutineSecs);
    val.dataset.shouldTick = baseRoutineSecs > 0 ? "1" : "0";
    row.appendChild(val);
    highlightRows.push(row);
  }

  for (const p of activeProfiles) {
    if (p.lock_type === "allowance" || p.lock_type === "routine") continue;
    if (activeProfiles.length <= 1 && highlightRows.length === 0) break;
    const row = createEl("div", "highlight-item");
    row.appendChild(createEl("span", "highlight-name", p.name));
    const base = getProfileBaseSecs(p);
    const tick = shouldProfileTick(p);
    const val = createEl(
      "span",
      "highlight-value js-tick",
      formatCountdown(tickRemainingSecs(base, state.lastSyncAtMs, nowMs, tick))
    );
    val.dataset.baseSecs = String(base);
    val.dataset.shouldTick = tick ? "1" : "0";
    row.appendChild(val);
    highlightRows.push(row);
  }

  if (highlightRows.length > 0) {
    activeHighlightsEl.hidden = false;
    for (const row of highlightRows) {
      activeHighlightsEl.appendChild(row);
    }
  } else {
    activeHighlightsEl.hidden = true;
  }
}

function renderQuickLockControls(state: PopupStateSnapshot): void {
  const disabled = commandInFlight || !state.connected;
  for (const btn of presetButtons) {
    btn.disabled = disabled;
  }
  if (customInputEl) customInputEl.disabled = disabled;
  if (customBtnEl) customBtnEl.disabled = disabled;
}

function buildProfileSubline(p: BlockProfileSummary): HTMLElement {
  const sub = createEl("div", "profile-subline");
  sub.appendChild(createEl("span", "tag tag-muted", p.lock_type.toUpperCase()));

  if (p.lock_type === "routine") {
    if (p.locked && p.routine_phase) {
      const isBreak = p.routine_phase === "break";
      sub.appendChild(
        createEl("span", isBreak ? "tag tag-sage" : "tag tag-vermilion", p.routine_phase.toUpperCase())
      );
    }
    if (typeof p.routine_remaining_cycles === "number") {
      sub.appendChild(
        createEl(
          "span",
          undefined,
          `${p.routine_remaining_cycles} cycle${p.routine_remaining_cycles === 1 ? "" : "s"}`
        )
      );
    }
  } else if (p.lock_type === "allowance") {
    const rem = p.allowance_remaining_secs ?? p.remaining_secs;
    if (p.locked) {
      sub.appendChild(
        createEl(
          "span",
          p.actively_blocking ? "tag tag-crimson" : "tag tag-ochre",
          p.actively_blocking ? "BLOCKING" : "TRACKING"
        )
      );
      sub.appendChild(createEl("span", undefined, `Left: ${formatCountdown(rem)}`));
    } else if (typeof p.allowance_daily_budget_secs === "number") {
      sub.appendChild(
        createEl("span", undefined, `Budget: ${formatCountdown(p.allowance_daily_budget_secs)}`)
      );
    }
  } else if (p.locked) {
    sub.appendChild(
      createEl(
        "span",
        p.actively_blocking ? "tag tag-vermilion" : "tag tag-ochre",
        p.actively_blocking ? "LOCKED" : "ARMED"
      )
    );
  } else {
    sub.appendChild(createEl("span", undefined, "Ready"));
  }

  return sub;
}

function renderProfiles(state: PopupStateSnapshot, nowMs: number): void {
  if (profilesCountEl) {
    profilesCountEl.textContent = String(state.profiles.length);
  }
  if (!profilesListEl) return;

  profilesListEl.replaceChildren();
  if (state.profiles.length === 0) {
    profilesListEl.appendChild(
      createEl(
        "div",
        "empty-state",
        state.connected
          ? "No saved profiles configured yet."
          : "Connect Deadbolt service to load profiles."
      )
    );
    return;
  }

  for (const profile of state.profiles) {
    const row = createEl("div", `profile-row${profile.locked ? " is-locked" : ""}`);

    const info = createEl("div", "profile-info");
    const titleLine = createEl("div", "profile-title-line");
    titleLine.appendChild(createEl("span", "profile-name", profile.name));
    info.appendChild(titleLine);
    info.appendChild(buildProfileSubline(profile));
    row.appendChild(info);

    const actions = createEl("div", "profile-actions");
    if (profile.locked) {
      const base = getProfileBaseSecs(profile);
      const tick = shouldProfileTick(profile);
      const countdown = createEl(
        "span",
        "countdown-cell js-tick",
        formatCountdown(tickRemainingSecs(base, state.lastSyncAtMs, nowMs, tick))
      );
      countdown.dataset.baseSecs = String(base);
      countdown.dataset.shouldTick = tick ? "1" : "0";
      actions.appendChild(countdown);
    } else {
      const startBtn = createEl("button", "btn btn-start", "Start");
      startBtn.type = "button";
      startBtn.disabled = commandInFlight || !state.connected;
      startBtn.addEventListener("click", () => {
        void handleStartBlock(profile);
      });
      actions.appendChild(startBtn);
    }
    row.appendChild(actions);

    profilesListEl.appendChild(row);
  }
}

function renderAll(): void {
  const nowMs = Date.now();
  renderConnectionHeader(currentState, nowMs);
  renderSummary(currentState, nowMs);
  renderQuickLockControls(currentState);
  renderProfiles(currentState, nowMs);
}

function renderTickingCountdowns(): void {
  const nowMs = Date.now();
  let hitZero = false;

  const tickEls: HTMLElement[] = [];
  if (primaryCountdownEl) tickEls.push(primaryCountdownEl);
  document.querySelectorAll<HTMLElement>(".js-tick").forEach((el) => tickEls.push(el));

  for (const el of tickEls) {
    const base = Number(el.dataset.baseSecs ?? "0");
    const shouldTick = el.dataset.shouldTick === "1";
    const rem = tickRemainingSecs(base, currentState.lastSyncAtMs, nowMs, shouldTick);
    el.textContent = formatCountdown(rem);
    if (shouldTick && base > 0 && rem === 0) {
      hitZero = true;
    }
  }

  renderConnectionHeader(currentState, nowMs);

  if (
    hitZero &&
    currentState.connected &&
    currentState.lastSyncAtMs !== null &&
    zeroRefreshTriggeredForSync !== currentState.lastSyncAtMs
  ) {
    zeroRefreshTriggeredForSync = currentState.lastSyncAtMs;
    void fetchState(true);
  }
}

function applySnapshot(snapshot: PopupStateSnapshot): void {
  currentState = snapshot;
  renderAll();
}

async function fetchState(refresh = true): Promise<void> {
  const res = await sendRuntimeMessage<PopupCommandResponse>({
    type: "popup_get_state",
    refresh,
  });
  if (res && res.state) {
    applySnapshot(res.state);
  }
}

async function handleStartBlock(profile: BlockProfileSummary): Promise<void> {
  if (commandInFlight) return;
  commandInFlight = true;
  renderAll();
  setFeedback(`Starting "${profile.name}"…`, "info");

  try {
    const res = await sendRuntimeMessage<PopupCommandResponse>({
      type: "popup_start_block",
      block_id: profile.id,
    });
    if (!res) {
      setFeedback("No response from Deadbolt extension background.", "error");
      return;
    }
    applySnapshot(res.state);
    if (res.ok) {
      setFeedback(res.message || `Started "${profile.name}".`, "success");
    } else {
      setFeedback(res.message || `Could not start "${profile.name}".`, "error");
    }
  } finally {
    commandInFlight = false;
    renderAll();
  }
}

async function handleQuickLock(minutes: number): Promise<void> {
  if (commandInFlight) return;
  commandInFlight = true;
  renderAll();
  setFeedback(`Arming ${minutes}m Quick Lock…`, "info");

  try {
    const res = await sendRuntimeMessage<PopupCommandResponse>({
      type: "popup_start_quick_lock",
      duration_secs: minutes * 60,
    });
    if (!res) {
      setFeedback("No response from Deadbolt extension background.", "error");
      return;
    }
    applySnapshot(res.state);
    if (res.ok) {
      setFeedback(res.message || `Quick Lock armed for ${minutes}m.`, "success");
      if (customInputEl) customInputEl.value = "";
    } else {
      setFeedback(res.message || "Failed to arm Quick Lock.", "error");
    }
  } finally {
    commandInFlight = false;
    renderAll();
  }
}

for (const btn of presetButtons) {
  btn.addEventListener("click", () => {
    const mins = Number(btn.dataset.minutes ?? "0");
    if (Number.isFinite(mins) && mins >= 1) {
      void handleQuickLock(mins);
    }
  });
}

if (customFormEl && customInputEl) {
  customFormEl.addEventListener("submit", (ev) => {
    ev.preventDefault();
    const mins = parseQuickLockMinutes(customInputEl.value);
    if (mins === null) {
      setFeedback("Enter a whole number of minutes between 1 and 1440.", "error");
      customInputEl.focus();
      return;
    }
    void handleQuickLock(mins);
  });
}

api.runtime.onMessage.addListener((raw: unknown) => {
  if (!raw || typeof raw !== "object") return false;
  const msg = raw as Partial<PopupBroadcastMessage>;
  if (msg.type === "popup_state_update" && msg.state) {
    applySnapshot(msg.state);
  }
  return false;
});

storageGet([
  "activeRule",
  "rulesVersion",
  "profiles",
  "allowanceRemainingSecs",
  "routinePhase",
  "routinePhaseRemainingSecs",
  "routineRemainingCycles",
  "lastSyncAtMs",
]).then((data) => {
  if (currentState.lastSyncAtMs === null) {
    applySnapshot({
      ...currentState,
      rulesVersion: typeof data.rulesVersion === "number" ? data.rulesVersion : 0,
      activeRule: (data.activeRule as EffectiveRule | null) ?? null,
      profiles: Array.isArray(data.profiles) ? (data.profiles as BlockProfileSummary[]) : [],
      allowanceRemainingSecs:
        typeof data.allowanceRemainingSecs === "number" ? data.allowanceRemainingSecs : null,
      routinePhase:
        data.routinePhase === "work" || data.routinePhase === "break"
          ? (data.routinePhase as RoutinePhase)
          : null,
      routinePhaseRemainingSecs:
        typeof data.routinePhaseRemainingSecs === "number"
          ? data.routinePhaseRemainingSecs
          : null,
      routineRemainingCycles:
        typeof data.routineRemainingCycles === "number" ? data.routineRemainingCycles : null,
      lastSyncAtMs: typeof data.lastSyncAtMs === "number" ? data.lastSyncAtMs : null,
    });
  }
});

void fetchState(true);
window.setInterval(renderTickingCountdowns, 1000);
