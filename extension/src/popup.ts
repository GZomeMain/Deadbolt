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
  evaluateWebsiteAccess,
  isRuleLocked,
  normalizeDomain,
  type BlockProfileSummary,
  type EffectiveRule,
  type RoutinePhase,
  type UnlockKind,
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
let activeTabDomain: string | null = null;
let activeTabUrl: string | null = null;
let lastRenderedProfilesSig = "";

interface DurationPref {
  mode: string; // "default" | "15" | "30" | "60" | "120" | "240" | "custom"
  customMins: string;
}

const profileDurationPrefs = new Map<string, DurationPref>();
const profileExtendMins = new Map<string, string>();

const brandSubtitleEl = document.getElementById("brand-subtitle");
const connBadgeEl = document.getElementById("conn-badge");
const connLabelEl = document.getElementById("conn-label");
const summaryPanelEl = document.getElementById("active-summary");
const summaryPillEl = document.getElementById("summary-state-pill");
const primaryCountdownEl = document.getElementById("primary-countdown");
const summaryMetaEl = document.getElementById("summary-meta");
const heroProgressFillEl = document.getElementById("hero-progress-fill");
const heroExtendRowEl = document.getElementById("hero-extend-row");
const heroExtend15mBtn = document.getElementById("hero-extend-15m") as HTMLButtonElement | null;
const heroExtend1hBtn = document.getElementById("hero-extend-1h") as HTMLButtonElement | null;
const heroExtendMinsInput = document.getElementById("hero-extend-mins") as HTMLInputElement | null;
const heroExtendCustomBtn = document.getElementById("hero-extend-custom-btn") as HTMLButtonElement | null;
const activeHighlightsEl = document.getElementById("active-highlights");
const currentSitePanelEl = document.getElementById("current-site-panel");
const currentSiteHostEl = document.getElementById("current-site-host");
const blockSiteDurationEl = document.getElementById("block-site-duration") as HTMLSelectElement | null;
const blockCurrentSiteBtn = document.getElementById("block-current-site-btn") as HTMLButtonElement | null;
const quickLockHintEl = document.getElementById("quick-lock-hint");
const qlShortsEl = document.getElementById("ql-shorts") as HTMLInputElement | null;
const qlHomeEl = document.getElementById("ql-home") as HTMLInputElement | null;
const qlPipEl = document.getElementById("ql-pip") as HTMLInputElement | null;
const feedbackBannerEl = document.getElementById("feedback-banner");
const profilesCountEl = document.getElementById("profiles-count");
const profilesListEl = document.getElementById("profiles-list");
const customFormEl = document.getElementById("custom-quick-lock-form") as HTMLFormElement | null;
const customInputEl = document.getElementById("custom-minutes-input") as HTMLInputElement | null;
const customBtnEl = document.getElementById("custom-lock-btn") as HTMLButtonElement | null;
const footerMetaEl = document.getElementById("footer-meta");
const openAppBtn = document.getElementById("open-app-btn") as HTMLButtonElement | null;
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

function findPrimaryExtendableProfile(state: PopupStateSnapshot): BlockProfileSummary | null {
  const lockedExtendable = state.profiles.filter(
    (p) => p.locked && p.can_extend !== false && p.lock_type !== "allowance"
  );
  if (lockedExtendable.length === 0) return null;
  lockedExtendable.sort((a, b) => getProfileBaseSecs(b) - getProfileBaseSecs(a));
  return lockedExtendable[0];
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

function unlockKindBadge(kind: UnlockKind | undefined): { label: string; cls: string } {
  switch (kind) {
    case "unbreakable":
      return { label: "UNBREAKABLE", cls: "tag tag-crimson" };
    case "passcode":
      return { label: "PASSCODE", cls: "tag tag-ochre" };
    case "cooldown":
      return { label: "COOLDOWN", cls: "tag tag-ochre" };
    case "random_text":
      return { label: "RANDOM", cls: "tag tag-muted" };
    default:
      return { label: "UNBREAKABLE", cls: "tag tag-crimson" };
  }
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

  if (footerMetaEl) {
    if (!state.connected) {
      footerMetaEl.textContent = "Service offline — open Deadbolt app";
    } else {
      footerMetaEl.textContent = `rules v${state.rulesVersion}`;
    }
  }
  if (openAppBtn) {
    openAppBtn.disabled = commandInFlight || !state.connected;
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

  if (heroProgressFillEl) {
    let pct = 0;
    let color = "var(--accent-vermilion)";
    const allowanceP = activeProfiles.find((p) => p.lock_type === "allowance");
    if (allowanceP && typeof allowanceP.allowance_daily_budget_secs === "number") {
      const budget = Math.max(1, allowanceP.allowance_daily_budget_secs);
      const rem = allowanceP.allowance_remaining_secs ?? 0;
      pct = Math.min(100, Math.max(0, ((budget - rem) / budget) * 100));
      color = "var(--accent-ochre)";
    } else if (anyLocked) {
      pct = 100;
      if (state.routinePhase === "break") {
        color = "var(--accent-sage)";
      }
    }
    heroProgressFillEl.style.width = `${pct}%`;
    heroProgressFillEl.style.background = color;
  }

  const primaryExtendable = findPrimaryExtendableProfile(state);
  if (heroExtendRowEl && heroExtend15mBtn && heroExtend1hBtn) {
    if (primaryExtendable) {
      heroExtendRowEl.hidden = false;
      const disabled = commandInFlight || !state.connected;
      heroExtend15mBtn.disabled = disabled;
      heroExtend1hBtn.disabled = disabled;
      heroExtend15mBtn.dataset.blockId = primaryExtendable.id;
      heroExtend1hBtn.dataset.blockId = primaryExtendable.id;
      if (heroExtendMinsInput) heroExtendMinsInput.disabled = disabled;
      if (heroExtendCustomBtn) {
        heroExtendCustomBtn.disabled = disabled;
        heroExtendCustomBtn.dataset.blockId = primaryExtendable.id;
      }
    } else {
      heroExtendRowEl.hidden = true;
    }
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

function renderCurrentSiteCard(state: PopupStateSnapshot): void {
  if (!currentSitePanelEl || !currentSiteHostEl || !blockCurrentSiteBtn) return;
  if (!activeTabDomain || !activeTabUrl) {
    currentSitePanelEl.hidden = true;
    return;
  }
  currentSitePanelEl.hidden = false;
  currentSiteHostEl.textContent = activeTabDomain;

  const alreadyBlocked =
    isRuleLocked(state.activeRule) &&
    state.activeRule?.websites &&
    evaluateWebsiteAccess(state.activeRule.websites, activeTabUrl).action === "block";

  if (alreadyBlocked) {
    if (blockSiteDurationEl) blockSiteDurationEl.hidden = true;
    blockCurrentSiteBtn.textContent = "Blocked";
    blockCurrentSiteBtn.disabled = true;
  } else {
    const qlRunning = state.profiles.some((p) => p.id === "quick-lock" && p.locked);
    if (blockSiteDurationEl) {
      blockSiteDurationEl.hidden = qlRunning;
      blockSiteDurationEl.disabled = commandInFlight || !state.connected;
    }
    blockCurrentSiteBtn.textContent = qlRunning ? "Add to Quick Lock" : "Block Site";
    blockCurrentSiteBtn.disabled = commandInFlight || !state.connected;
  }
}

function renderQuickLockControls(state: PopupStateSnapshot): void {
  const disabled = commandInFlight || !state.connected;
  for (const btn of presetButtons) {
    btn.disabled = disabled;
  }
  if (customInputEl) customInputEl.disabled = disabled;
  if (customBtnEl) customBtnEl.disabled = disabled;
  if (qlShortsEl) qlShortsEl.disabled = disabled;
  if (qlHomeEl) qlHomeEl.disabled = disabled;
  if (qlPipEl) qlPipEl.disabled = disabled;

  const qlRunning = state.profiles.some((p) => p.id === "quick-lock" && p.locked);
  if (quickLockHintEl) {
    quickLockHintEl.textContent = qlRunning
      ? "Extends active Quick Lock"
      : "Synced with Deadbolt app";
  }
}

function buildProfileSubline(p: BlockProfileSummary): HTMLElement {
  const sub = createEl("div", "profile-subline");
  sub.appendChild(createEl("span", "tag tag-muted", p.lock_type.toUpperCase()));

  const um = unlockKindBadge(p.unlock_kind);
  sub.appendChild(createEl("span", um.cls, um.label));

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

function formatSavedDurationLabel(p: BlockProfileSummary): string {
  const secs = p.remaining_secs ?? 0;
  if (p.lock_type === "timer") {
    const eff = secs > 0 ? secs : 1800;
    return eff >= 3600 && eff % 3600 === 0
      ? `Saved (${eff / 3600}h)`
      : `Saved (${Math.max(1, Math.floor(eff / 60))}m)`;
  }
  if (p.lock_type === "schedule") {
    return "Saved (24h)";
  }
  if (p.lock_type === "routine") {
    const rSecs = p.routine_phase_remaining_secs ?? secs;
    return rSecs > 0 ? `Saved (${Math.max(1, Math.floor(rSecs / 60))}m)` : "Saved";
  }
  return "Saved";
}

function parseOverrideMinutes(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const mins = Number.parseInt(trimmed, 10);
  if (!Number.isFinite(mins) || mins < 1 || mins > 10080) return null;
  return mins;
}

function computeProfilesSignature(state: PopupStateSnapshot): string {
  return state.profiles
    .map((p) => `${p.id}:${p.locked ? 1 : 0}:${p.actively_blocking ? 1 : 0}:${p.lock_type}`)
    .join("|");
}

function renderProfiles(state: PopupStateSnapshot, nowMs: number): void {
  if (profilesCountEl) {
    profilesCountEl.textContent = String(state.profiles.length);
  }
  if (!profilesListEl) return;

  const sig = `${state.connected ? 1 : 0}:${commandInFlight ? 1 : 0}:${computeProfilesSignature(state)}`;
  const activeEl = document.activeElement;
  if (
    activeEl &&
    profilesListEl.contains(activeEl) &&
    sig === lastRenderedProfilesSig
  ) {
    // Keep active select/input focused during periodic syncs without rebuilding DOM.
    return;
  }
  lastRenderedProfilesSig = sig;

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
    if (profile.target_summary) {
      info.appendChild(createEl("div", "profile-target", profile.target_summary));
    }
    info.appendChild(buildProfileSubline(profile));

    if (!profile.locked && profile.lock_type !== "allowance") {
      const pref = profileDurationPrefs.get(profile.id) ?? {
        mode: "default",
        customMins: "45",
      };
      profileDurationPrefs.set(profile.id, pref);

      const durRow = createEl("div", "profile-duration-row");
      const select = document.createElement("select");
      select.className = "duration-select";
      select.disabled = commandInFlight || !state.connected;
      select.setAttribute("aria-label", `Duration for ${profile.name}`);

      const options: Array<[string, string]> = [
        ["default", formatSavedDurationLabel(profile)],
        ["15", "15m"],
        ["30", "30m"],
        ["60", "1h"],
        ["120", "2h"],
        ["240", "4h"],
        ["custom", "Custom…"],
      ];
      for (const [val, label] of options) {
        const opt = document.createElement("option");
        opt.value = val;
        opt.textContent = label;
        select.appendChild(opt);
      }
      select.value = pref.mode;

      const customInput = document.createElement("input");
      customInput.type = "number";
      customInput.min = "1";
      customInput.max = "10080";
      customInput.step = "1";
      customInput.placeholder = "min";
      customInput.className = "input-mini";
      customInput.value = pref.customMins;
      customInput.hidden = pref.mode !== "custom";
      customInput.disabled = commandInFlight || !state.connected;
      customInput.setAttribute("aria-label", `Custom minutes for ${profile.name}`);

      select.addEventListener("change", () => {
        pref.mode = select.value;
        customInput.hidden = pref.mode !== "custom";
        if (pref.mode === "custom") {
          customInput.focus();
        }
      });
      customInput.addEventListener("input", () => {
        pref.customMins = customInput.value;
      });

      durRow.appendChild(select);
      durRow.appendChild(customInput);
      info.appendChild(durRow);
    }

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

      if (profile.can_extend !== false && profile.lock_type !== "allowance") {
        const extRow = createEl("div", "profile-extend-row");
        const extBtn = createEl("button", "btn btn-mini", "+15m");
        extBtn.type = "button";
        extBtn.disabled = commandInFlight || !state.connected;
        extBtn.addEventListener("click", () => {
          void handleExtendBlock(profile.id, 900);
        });

        const extInput = document.createElement("input");
        extInput.type = "number";
        extInput.min = "1";
        extInput.max = "10080";
        extInput.step = "1";
        extInput.placeholder = "min";
        extInput.className = "input-mini";
        extInput.value = profileExtendMins.get(profile.id) ?? "30";
        extInput.disabled = commandInFlight || !state.connected;
        extInput.setAttribute("aria-label", `Custom extend minutes for ${profile.name}`);
        extInput.addEventListener("input", () => {
          profileExtendMins.set(profile.id, extInput.value);
        });

        const customExtBtn = createEl("button", "btn btn-mini", "+");
        customExtBtn.type = "button";
        customExtBtn.title = "Extend by custom minutes";
        customExtBtn.disabled = commandInFlight || !state.connected;
        customExtBtn.addEventListener("click", () => {
          const mins = parseOverrideMinutes(extInput.value);
          if (mins === null) {
            setFeedback("Enter extend minutes between 1 and 10080.", "error");
            extInput.focus();
            return;
          }
          void handleExtendBlock(profile.id, mins * 60);
        });

        extRow.appendChild(extBtn);
        extRow.appendChild(extInput);
        extRow.appendChild(customExtBtn);
        actions.appendChild(extRow);
      }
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
  renderCurrentSiteCard(currentState);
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

function refreshActiveTabDomain(): void {
  try {
    api.tabs.query({ active: true, currentWindow: true }, (tabs) => {
      const url = tabs?.[0]?.url;
      if (!url || (!url.startsWith("http://") && !url.startsWith("https://"))) {
        activeTabDomain = null;
        activeTabUrl = null;
      } else {
        try {
          const parsed = new URL(url);
          activeTabDomain = normalizeDomain(parsed.hostname);
          activeTabUrl = url;
        } catch {
          activeTabDomain = null;
          activeTabUrl = null;
        }
      }
      renderCurrentSiteCard(currentState);
    });
  } catch {
    activeTabDomain = null;
    activeTabUrl = null;
  }
}

async function runPopupCommand(
  payload: Record<string, unknown>,
  pendingLabel: string,
  successFallback: string,
  onSuccess?: () => void
): Promise<void> {
  if (commandInFlight) return;
  commandInFlight = true;
  renderAll();
  setFeedback(pendingLabel, "info");

  try {
    const res = await sendRuntimeMessage<PopupCommandResponse>(payload);
    if (!res) {
      setFeedback("No response from Deadbolt extension background.", "error");
      return;
    }
    applySnapshot(res.state);
    if (res.ok) {
      setFeedback(res.message || successFallback, "success");
      onSuccess?.();
    } else {
      setFeedback(res.message || "Command failed.", "error");
    }
  } finally {
    commandInFlight = false;
    renderAll();
  }
}

async function handleStartBlock(profile: BlockProfileSummary): Promise<void> {
  let durationSecs: number | undefined;
  if (profile.lock_type !== "allowance") {
    const pref = profileDurationPrefs.get(profile.id);
    if (pref && pref.mode === "custom") {
      const mins = parseOverrideMinutes(pref.customMins);
      if (mins === null) {
        setFeedback("Enter custom duration between 1 and 10080 minutes.", "error");
        return;
      }
      durationSecs = mins * 60;
    } else if (pref && pref.mode !== "default") {
      const mins = parseOverrideMinutes(pref.mode);
      if (mins !== null) {
        durationSecs = mins * 60;
      }
    }
  }

  const payload: Record<string, unknown> = {
    type: "popup_start_block",
    block_id: profile.id,
  };
  if (durationSecs !== undefined) {
    payload.duration_secs = durationSecs;
  }

  await runPopupCommand(
    payload,
    `Starting "${profile.name}"…`,
    `Started "${profile.name}".`
  );
}

async function handleExtendBlock(blockId: string, addSeconds: number): Promise<void> {
  const mins = Math.round(addSeconds / 60);
  await runPopupCommand(
    { type: "popup_extend_block", block_id: blockId, add_seconds: addSeconds },
    `Extending lock by ${mins}m…`,
    `Extended lock by ${mins}m.`
  );
}

async function handleQuickLock(minutes: number): Promise<void> {
  await runPopupCommand(
    {
      type: "popup_start_quick_lock",
      duration_secs: minutes * 60,
      block_shorts: qlShortsEl?.checked ?? true,
      block_home_feed: qlHomeEl?.checked ?? true,
      block_pip: qlPipEl?.checked ?? false,
    },
    `Arming ${minutes}m Quick Lock…`,
    `Quick Lock armed for ${minutes}m.`,
    () => {
      if (customInputEl) customInputEl.value = "";
    }
  );
}

async function handleBlockCurrentSite(): Promise<void> {
  if (!activeTabDomain) return;
  const qlRunning = currentState.profiles.some((p) => p.id === "quick-lock" && p.locked);
  const mins = parseOverrideMinutes(blockSiteDurationEl?.value ?? "30") ?? 30;
  await runPopupCommand(
    {
      type: "popup_block_site",
      domain: activeTabDomain,
      duration_secs: qlRunning ? 0 : mins * 60,
    },
    `Blocking ${activeTabDomain}…`,
    `Blocked ${activeTabDomain}.`
  );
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

if (heroExtend15mBtn) {
  heroExtend15mBtn.addEventListener("click", () => {
    const id = heroExtend15mBtn.dataset.blockId;
    if (id) void handleExtendBlock(id, 900);
  });
}

if (heroExtend1hBtn) {
  heroExtend1hBtn.addEventListener("click", () => {
    const id = heroExtend1hBtn.dataset.blockId;
    if (id) void handleExtendBlock(id, 3600);
  });
}

if (heroExtendCustomBtn && heroExtendMinsInput) {
  heroExtendCustomBtn.addEventListener("click", () => {
    const id = heroExtendCustomBtn.dataset.blockId;
    if (!id) return;
    const mins = parseOverrideMinutes(heroExtendMinsInput.value);
    if (mins === null) {
      setFeedback("Enter extend minutes between 1 and 10080.", "error");
      heroExtendMinsInput.focus();
      return;
    }
    void handleExtendBlock(id, mins * 60);
  });
}

if (blockCurrentSiteBtn) {
  blockCurrentSiteBtn.addEventListener("click", () => {
    void handleBlockCurrentSite();
  });
}

if (openAppBtn) {
  openAppBtn.addEventListener("click", () => {
    void runPopupCommand(
      { type: "popup_open_ui" },
      "Opening Deadbolt app…",
      "Launched Deadbolt app."
    );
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

refreshActiveTabDomain();
void fetchState(true);
window.setInterval(renderTickingCountdowns, 1000);
window.setInterval(() => {
  if (
    currentState.connected &&
    currentState.profiles.some(
      (p) => p.locked && (p.lock_type === "allowance" || p.lock_type === "routine")
    )
  ) {
    void fetchState(true);
  }
}, 5000);
