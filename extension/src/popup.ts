import { api, sendRuntimeMessage, storageGet } from "./shared/browser-shim";
import type {
  PopupBroadcastMessage,
  PopupCommandResponse,
  PopupStateSnapshot,
} from "./shared/popup-protocol";
import {
  formatCountdown,
  formatDmyLive,
  formatShortLocalDateTime,
  isSyncStale,
  monthCalendarCells,
  normalizeDmyOnBlur,
  parseDmyHmToUtcIso,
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
let activeTabId: number | null = null;
let activeYtChannel: { channelId: string | null; handle: string | null } | null = null;
let lastRenderedProfilesSig = "";
let quickLockMode: "duration" | "until" = "duration";
let profileSearchQuery = "";

type CalendarTarget = "ql" | "site";
let calendarTarget: CalendarTarget | null = null;
let calendarYear = new Date().getFullYear();
let calendarMonth = new Date().getMonth() + 1;

interface DurationPref {
  mode: string;
  customMins: string;
}

const profileDurationPrefs = new Map<string, DurationPref>();
const profileExtendMins = new Map<string, string>();

const brandSubtitleEl = document.getElementById("brand-subtitle");
const syncRefreshBtn = document.getElementById("sync-refresh-btn") as HTMLButtonElement | null;
const connBadgeEl = document.getElementById("conn-badge");
const connLabelEl = document.getElementById("conn-label");
const summaryPanelEl = document.getElementById("active-summary");
const summaryPillEl = document.getElementById("summary-state-pill");
const primaryCountdownEl = document.getElementById("primary-countdown");
const summaryMetaEl = document.getElementById("summary-meta");
const activeRulesChipsEl = document.getElementById("active-rules-chips");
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
const siteUntilRowEl = document.getElementById("site-until-row");
const siteUntilDateEl = document.getElementById("site-until-date") as HTMLInputElement | null;
const siteUntilTimeEl = document.getElementById("site-until-time") as HTMLInputElement | null;
const currentYtRowEl = document.getElementById("current-yt-row");
const currentYtLabelEl = document.getElementById("current-yt-label");
const blockYtChannelBtn = document.getElementById("block-yt-channel-btn") as HTMLButtonElement | null;
const quickLockHintEl = document.getElementById("quick-lock-hint");
const qlModeDurationBtn = document.getElementById("ql-mode-duration") as HTMLButtonElement | null;
const qlModeUntilBtn = document.getElementById("ql-mode-until") as HTMLButtonElement | null;
const qlDurationPaneEl = document.getElementById("ql-duration-pane");
const qlUntilPaneEl = document.getElementById("ql-until-pane");
const qlUntilDateEl = document.getElementById("ql-until-date") as HTMLInputElement | null;
const qlUntilTimeEl = document.getElementById("ql-until-time") as HTMLInputElement | null;
const qlUntilSubmitBtn = document.getElementById("ql-until-submit") as HTMLButtonElement | null;
const qlDomainsInputEl = document.getElementById("ql-domains-input") as HTMLInputElement | null;
const qlShortsEl = document.getElementById("ql-shorts") as HTMLInputElement | null;
const qlHomeEl = document.getElementById("ql-home") as HTMLInputElement | null;
const qlSearchEl = document.getElementById("ql-search") as HTMLInputElement | null;
const qlLiveEl = document.getElementById("ql-live") as HTMLInputElement | null;
const qlPipEl = document.getElementById("ql-pip") as HTMLInputElement | null;
const feedbackBannerEl = document.getElementById("feedback-banner");
const profilesCountEl = document.getElementById("profiles-count");
const profilesSearchWrapEl = document.getElementById("profiles-search-wrap");
const profilesSearchInputEl = document.getElementById("profiles-search-input") as HTMLInputElement | null;
const profilesListEl = document.getElementById("profiles-list");
const customFormEl = document.getElementById("custom-quick-lock-form") as HTMLFormElement | null;
const customInputEl = document.getElementById("custom-minutes-input") as HTMLInputElement | null;
const customBtnEl = document.getElementById("custom-lock-btn") as HTMLButtonElement | null;
const footerMetaEl = document.getElementById("footer-meta");
const openAppBtn = document.getElementById("open-app-btn") as HTMLButtonElement | null;
const calendarPopoverEl = document.getElementById("calendar-popover");
const calPrevMonthBtn = document.getElementById("cal-prev-month") as HTMLButtonElement | null;
const calNextMonthBtn = document.getElementById("cal-next-month") as HTMLButtonElement | null;
const calMonthLabelEl = document.getElementById("cal-month-label");
const calGridEl = document.getElementById("cal-grid");
const presetButtons = Array.from(
  document.querySelectorAll<HTMLButtonElement>(".btn-preset[data-minutes]")
);
const untilPresetChips = Array.from(
  document.querySelectorAll<HTMLButtonElement>(".btn-chip[data-until-preset]")
);

function formatLocalDmy(d: Date): string {
  const dd = String(d.getDate()).padStart(2, "0");
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const yyyy = String(d.getFullYear()).padStart(4, "0");
  return `${dd}/${mm}/${yyyy}`;
}

function initDefaultUntilInputs(): void {
  const tomorrow = new Date(Date.now() + 86_400_000);
  const defDate = formatLocalDmy(tomorrow);
  if (qlUntilDateEl && !qlUntilDateEl.value) qlUntilDateEl.value = defDate;
  if (qlUntilTimeEl && !qlUntilTimeEl.value) qlUntilTimeEl.value = "09:00";
  if (siteUntilDateEl && !siteUntilDateEl.value) siteUntilDateEl.value = defDate;
  if (siteUntilTimeEl && !siteUntilTimeEl.value) siteUntilTimeEl.value = "23:59";
}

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
  return p.locked && p.lock_type !== "allowance" && !p.is_ongoing_schedule;
}

function computeHeroBaseSecs(state: PopupStateSnapshot): {
  baseSecs: number;
  shouldTick: boolean;
  isOngoing: boolean;
} {
  let maxSecs = 0;
  let anyTick = false;
  let anyLocked = false;

  for (const p of state.profiles) {
    if (!p.locked) continue;
    anyLocked = true;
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

  return {
    baseSecs: maxSecs,
    shouldTick: anyTick,
    isOngoing: (anyLocked || isRuleLocked(state.activeRule)) && maxSecs === 0,
  };
}

function findPrimaryExtendableProfile(state: PopupStateSnapshot): BlockProfileSummary | null {
  const lockedExtendable = state.profiles.filter(
    (p) =>
      p.locked &&
      p.can_extend !== false &&
      p.lock_type !== "allowance" &&
      !p.is_ongoing_schedule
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
  if (syncRefreshBtn) {
    syncRefreshBtn.disabled = commandInFlight;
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

  const { baseSecs, shouldTick, isOngoing } = computeHeroBaseSecs(state);
  if (primaryCountdownEl) {
    primaryCountdownEl.dataset.baseSecs = String(baseSecs);
    primaryCountdownEl.dataset.shouldTick = shouldTick ? "1" : "0";
    primaryCountdownEl.dataset.isOngoing = isOngoing ? "1" : "0";
    primaryCountdownEl.textContent = isOngoing
      ? "SCHEDULED"
      : formatCountdown(tickRemainingSecs(baseSecs, state.lastSyncAtMs, nowMs, shouldTick));
  }

  if (activeRulesChipsEl) {
    activeRulesChipsEl.replaceChildren();
    const rule = state.activeRule;
    if (effectiveLocked && rule) {
      const chips: string[] = [];
      if (rule.websites?.domains?.length) {
        const label = rule.websites.mode === "allowlist" ? "allowed sites" : "sites";
        chips.push(`${rule.websites.domains.length} ${label}`);
      }
      if (rule.youtube) {
        const ytParts: string[] = [];
        if (rule.youtube.block_shorts) ytParts.push("Shorts");
        if (rule.youtube.block_home_feed) ytParts.push("Home");
        if (rule.youtube.block_search) ytParts.push("Search");
        if (rule.youtube.block_live) ytParts.push("Live");
        if (rule.youtube.channel_ids.length || rule.youtube.handles.length) {
          ytParts.push(
            `${rule.youtube.channel_ids.length + rule.youtube.handles.length} ch`
          );
        }
        chips.push(ytParts.length ? `YT: ${ytParts.join(" · ")}` : "YT active");
      }
      if (rule.blocked_exes?.length) {
        chips.push(`${rule.blocked_exes.length} apps`);
      }
      if (rule.block_pip) {
        chips.push("No PiP");
      }
      if (chips.length > 0) {
        activeRulesChipsEl.hidden = false;
        for (const c of chips) {
          activeRulesChipsEl.appendChild(createEl("span", "tag tag-muted", c));
        }
      } else {
        activeRulesChipsEl.hidden = true;
      }
    } else {
      activeRulesChipsEl.hidden = true;
    }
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
      const untilStr = formatShortLocalDateTime(state.activeRule?.locked_until_utc);
      if (untilStr && activeProfiles.some((p) => p.lock_type === "until_date")) {
        summaryMetaEl.textContent = `Until ${untilStr}`;
      } else {
        summaryMetaEl.textContent =
          blockingCount > 0
            ? `${blockingCount} enforcing · ${activeProfiles.length} locked`
            : `${activeProfiles.length} locked profile${activeProfiles.length > 1 ? "s" : ""}`;
      }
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
    if (p.is_ongoing_schedule) {
      row.appendChild(
        createEl("span", "highlight-value", p.actively_blocking ? "ACTIVE" : "ONGOING")
      );
    } else {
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
    }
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

  const qlRunning = state.profiles.some((p) => p.id === "quick-lock" && p.locked);

  if (alreadyBlocked) {
    if (blockSiteDurationEl) blockSiteDurationEl.hidden = true;
    if (siteUntilRowEl) siteUntilRowEl.hidden = true;
    blockCurrentSiteBtn.textContent = "Blocked";
    blockCurrentSiteBtn.disabled = true;
  } else {
    if (blockSiteDurationEl) {
      blockSiteDurationEl.hidden = qlRunning;
      blockSiteDurationEl.disabled = commandInFlight || !state.connected;
    }
    if (siteUntilRowEl) {
      siteUntilRowEl.hidden = qlRunning || blockSiteDurationEl?.value !== "until";
    }
    blockCurrentSiteBtn.textContent = qlRunning ? "Add to Quick Lock" : "Block Site";
    blockCurrentSiteBtn.disabled = commandInFlight || !state.connected;
  }

  if (currentYtRowEl && currentYtLabelEl && blockYtChannelBtn) {
    const chId = activeYtChannel?.channelId;
    const chHandle = activeYtChannel?.handle;
    if (activeTabDomain.endsWith("youtube.com") && (chId || chHandle)) {
      currentYtRowEl.hidden = false;
      currentYtLabelEl.textContent = chHandle ?? chId ?? "YouTube channel";
      const alreadyBlockedYt =
        isRuleLocked(state.activeRule) &&
        state.activeRule?.youtube?.mode === "blocklist" &&
        ((chId && state.activeRule.youtube.channel_ids.includes(chId)) ||
          (chHandle && state.activeRule.youtube.handles.includes(chHandle)));
      blockYtChannelBtn.textContent = alreadyBlockedYt
        ? "Channel Blocked"
        : qlRunning
        ? "+ Block Channel"
        : "Block Channel";
      blockYtChannelBtn.disabled = Boolean(alreadyBlockedYt) || commandInFlight || !state.connected;
    } else {
      currentYtRowEl.hidden = true;
    }
  }
}

function renderQuickLockControls(state: PopupStateSnapshot): void {
  const disabled = commandInFlight || !state.connected;
  const qlProfile = state.profiles.find((p) => p.id === "quick-lock" && p.locked);
  const qlRunning = Boolean(qlProfile);

  if (qlProfile) {
    quickLockMode = qlProfile.lock_type === "until_date" ? "until" : "duration";
  }

  if (qlModeDurationBtn && qlModeUntilBtn) {
    qlModeDurationBtn.classList.toggle("is-active", quickLockMode === "duration");
    qlModeUntilBtn.classList.toggle("is-active", quickLockMode === "until");
    qlModeDurationBtn.disabled = disabled || qlRunning;
    qlModeUntilBtn.disabled = disabled || qlRunning;
  }

  if (qlDurationPaneEl) qlDurationPaneEl.hidden = quickLockMode !== "duration";
  if (qlUntilPaneEl) qlUntilPaneEl.hidden = quickLockMode !== "until";

  for (const btn of presetButtons) {
    btn.disabled = disabled;
  }
  for (const chip of untilPresetChips) {
    chip.disabled = disabled;
  }
  if (customInputEl) customInputEl.disabled = disabled;
  if (customBtnEl) customBtnEl.disabled = disabled;
  if (qlUntilDateEl) qlUntilDateEl.disabled = disabled;
  if (qlUntilTimeEl) qlUntilTimeEl.disabled = disabled;
  if (qlUntilSubmitBtn) qlUntilSubmitBtn.disabled = disabled;
  if (qlDomainsInputEl) qlDomainsInputEl.disabled = disabled;
  if (qlShortsEl) qlShortsEl.disabled = disabled;
  if (qlHomeEl) qlHomeEl.disabled = disabled;
  if (qlSearchEl) qlSearchEl.disabled = disabled;
  if (qlLiveEl) qlLiveEl.disabled = disabled;
  if (qlPipEl) qlPipEl.disabled = disabled;

  if (quickLockHintEl) {
    quickLockHintEl.textContent = qlRunning
      ? quickLockMode === "until"
        ? "Extends active Quick Lock target date"
        : "Extends active Quick Lock"
      : "Synced with Deadbolt app";
  }
}

function buildProfileSubline(p: BlockProfileSummary): HTMLElement {
  const sub = createEl("div", "profile-subline");
  const typeLabel =
    p.lock_type === "until_date" ? "UNTIL DATE" : p.lock_type.toUpperCase();
  sub.appendChild(createEl("span", "tag tag-muted", typeLabel));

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
  } else if (p.lock_type === "until_date") {
    const endLabel = formatShortLocalDateTime(p.lock_end_utc);
    if (p.locked) {
      sub.appendChild(createEl("span", "tag tag-vermilion", "LOCKED"));
    }
    if (endLabel) {
      sub.appendChild(createEl("span", undefined, endLabel));
    } else if (!p.locked) {
      sub.appendChild(createEl("span", undefined, "Ready"));
    }
  } else if (p.is_ongoing_schedule) {
    if (p.locked) {
      sub.appendChild(
        createEl(
          "span",
          p.actively_blocking ? "tag tag-vermilion" : "tag tag-ochre",
          p.actively_blocking ? "BLOCKING" : "ARMED"
        )
      );
      sub.appendChild(createEl("span", "tag tag-muted", "ONGOING"));
    } else {
      sub.appendChild(createEl("span", undefined, "Ongoing"));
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
    if (p.is_ongoing_schedule) return "Ongoing";
    const endLabel = formatShortLocalDateTime(p.lock_end_utc);
    return endLabel ? `Until ${endLabel}` : "Saved (24h)";
  }
  if (p.lock_type === "until_date") {
    const endLabel = formatShortLocalDateTime(p.lock_end_utc);
    return endLabel ? `Until ${endLabel}` : "Target Date";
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
  if (!Number.isFinite(mins) || mins < 1 || mins > 43200) return null;
  return mins;
}

function computeProfilesSignature(state: PopupStateSnapshot): string {
  return (
    `${profileSearchQuery}|` +
    state.profiles
      .map(
        (p) =>
          `${p.id}:${p.locked ? 1 : 0}:${p.actively_blocking ? 1 : 0}:${p.lock_type}:${p.lock_end_utc ?? ""}`
      )
      .join("|")
  );
}

function renderProfiles(state: PopupStateSnapshot, nowMs: number): void {
  if (profilesCountEl) {
    profilesCountEl.textContent = String(state.profiles.length);
  }
  if (profilesSearchWrapEl) {
    profilesSearchWrapEl.hidden = state.profiles.length <= 4;
  }
  if (!profilesListEl) return;

  const sig = `${state.connected ? 1 : 0}:${commandInFlight ? 1 : 0}:${computeProfilesSignature(state)}`;
  const activeEl = document.activeElement;
  if (
    activeEl &&
    profilesListEl.contains(activeEl) &&
    sig === lastRenderedProfilesSig
  ) {
    return;
  }
  lastRenderedProfilesSig = sig;

  profilesListEl.replaceChildren();
  const q = profileSearchQuery.trim().toLowerCase();
  const visibleProfiles = q
    ? state.profiles.filter(
        (p) =>
          p.name.toLowerCase().includes(q) ||
          p.id.toLowerCase().includes(q) ||
          (p.target_summary ?? "").toLowerCase().includes(q)
      )
    : state.profiles;

  if (visibleProfiles.length === 0) {
    profilesListEl.appendChild(
      createEl(
        "div",
        "empty-state",
        state.connected
          ? state.profiles.length === 0
            ? "No saved profiles configured yet."
            : "No matching profiles."
          : "Connect Deadbolt service to load profiles."
      )
    );
    return;
  }

  for (const profile of visibleProfiles) {
    const row = createEl("div", `profile-row${profile.locked ? " is-locked" : ""}`);

    const info = createEl("div", "profile-info");
    const titleLine = createEl("div", "profile-title-line");
    titleLine.appendChild(createEl("span", "profile-name", profile.name));
    info.appendChild(titleLine);
    if (profile.target_summary) {
      info.appendChild(createEl("div", "profile-target", profile.target_summary));
    }
    info.appendChild(buildProfileSubline(profile));

    const hideDurationSelect =
      profile.locked ||
      profile.lock_type === "allowance" ||
      profile.lock_type === "until_date" ||
      Boolean(profile.is_ongoing_schedule);

    if (!hideDurationSelect) {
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
      customInput.max = "43200";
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
      if (profile.is_ongoing_schedule) {
        actions.appendChild(
          createEl(
            "span",
            "countdown-cell",
            profile.actively_blocking ? "ACTIVE" : "ONGOING"
          )
        );
      } else {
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
      }

      if (
        profile.can_extend !== false &&
        profile.lock_type !== "allowance" &&
        !profile.is_ongoing_schedule
      ) {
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
        extInput.max = "43200";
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
            setFeedback("Enter extend minutes between 1 and 43200.", "error");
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

function closeCalendarPopover(): void {
  calendarTarget = null;
  if (calendarPopoverEl) {
    calendarPopoverEl.hidden = true;
  }
}

function getTargetDateInput(target: CalendarTarget): HTMLInputElement | null {
  return target === "ql" ? qlUntilDateEl : siteUntilDateEl;
}

function openCalendarFor(target: CalendarTarget): void {
  const input = getTargetDateInput(target);
  if (!input || input.disabled || !calendarPopoverEl) return;
  calendarTarget = target;

  const norm = normalizeDmyOnBlur(input.value);
  if (norm) {
    const [, mm, yyyy] = norm.split("/").map((n) => Number.parseInt(n, 10));
    calendarYear = yyyy;
    calendarMonth = mm;
  } else {
    const now = new Date();
    calendarYear = now.getFullYear();
    calendarMonth = now.getMonth() + 1;
  }

  renderCalendarPopover();
  const rect = input.getBoundingClientRect();
  const top = Math.min(window.innerHeight - 230, rect.bottom + 4);
  const left = Math.max(8, Math.min(window.innerWidth - 240, rect.left));
  calendarPopoverEl.style.top = `${Math.max(8, top)}px`;
  calendarPopoverEl.style.left = `${left}px`;
  calendarPopoverEl.hidden = false;
}

function renderCalendarPopover(): void {
  if (!calendarTarget || !calMonthLabelEl || !calGridEl) return;
  const monthNames = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
  ];
  calMonthLabelEl.textContent = `${monthNames[calendarMonth - 1]} ${calendarYear}`;

  const input = getTargetDateInput(calendarTarget);
  const selectedNorm = input ? normalizeDmyOnBlur(input.value) : null;
  const now = new Date();
  const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();

  calGridEl.replaceChildren();
  const cells = monthCalendarCells(calendarYear, calendarMonth);
  for (const day of cells) {
    if (day === null) {
      calGridEl.appendChild(createEl("div", "cal-day-empty"));
      continue;
    }
    const cellDate = new Date(calendarYear, calendarMonth - 1, day);
    const dmy = formatLocalDmy(cellDate);
    const isPast = cellDate.getTime() < todayStart;
    const isToday = cellDate.getTime() === todayStart;
    const isSelected = selectedNorm === dmy;

    const btn = createEl(
      "button",
      `cal-day${isToday ? " is-today" : ""}${isSelected ? " is-selected" : ""}`,
      String(day)
    );
    btn.type = "button";
    btn.disabled = isPast;
    btn.addEventListener("click", () => {
      if (input) {
        input.value = dmy;
      }
      closeCalendarPopover();
    });
    calGridEl.appendChild(btn);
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
  if (primaryCountdownEl && primaryCountdownEl.dataset.isOngoing !== "1") {
    tickEls.push(primaryCountdownEl);
  }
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
      const tab = tabs?.[0];
      const url = tab?.url;
      activeTabId = tab?.id ?? null;
      activeYtChannel = null;
      if (!url || (!url.startsWith("http://") && !url.startsWith("https://"))) {
        activeTabDomain = null;
        activeTabUrl = null;
      } else {
        try {
          const parsed = new URL(url);
          activeTabDomain = normalizeDomain(parsed.hostname);
          activeTabUrl = url;
          if (activeTabDomain?.endsWith("youtube.com") && activeTabId !== null) {
            try {
              const maybe = api.tabs.sendMessage(
                activeTabId,
                { type: "deadbolt_query_yt_channel" },
                (resp: unknown) => {
                  const r = resp as { channelId?: string | null; handle?: string | null } | undefined;
                  if (r && (r.channelId || r.handle)) {
                    activeYtChannel = {
                      channelId: r.channelId ?? null,
                      handle: r.handle ?? null,
                    };
                    renderCurrentSiteCard(currentState);
                  }
                }
              ) as unknown as Promise<{ channelId?: string | null; handle?: string | null }> | undefined;
              if (maybe && typeof maybe.then === "function") {
                maybe
                  .then((r) => {
                    if (r && (r.channelId || r.handle)) {
                      activeYtChannel = {
                        channelId: r.channelId ?? null,
                        handle: r.handle ?? null,
                      };
                      renderCurrentSiteCard(currentState);
                    }
                  })
                  .catch(() => {});
              }
            } catch {
              // Tab may not have content script ready
            }
          }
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

function parseDomainsField(): string[] {
  const raw = qlDomainsInputEl?.value ?? "";
  const out: string[] = [];
  for (const token of raw.split(/[\s,]+/)) {
    const norm = normalizeDomain(token);
    if (norm && !out.includes(norm)) out.push(norm);
  }
  return out;
}

async function handleStartBlock(profile: BlockProfileSummary): Promise<void> {
  let durationSecs: number | undefined;
  if (
    profile.lock_type !== "allowance" &&
    profile.lock_type !== "until_date" &&
    !profile.is_ongoing_schedule
  ) {
    const pref = profileDurationPrefs.get(profile.id);
    if (pref && pref.mode === "custom") {
      const mins = parseOverrideMinutes(pref.customMins);
      if (mins === null) {
        setFeedback("Enter custom duration between 1 and 43200 minutes.", "error");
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
  const domains = parseDomainsField();
  await runPopupCommand(
    {
      type: "popup_start_quick_lock",
      duration_secs: minutes * 60,
      domains,
      block_shorts: qlShortsEl?.checked ?? true,
      block_home_feed: qlHomeEl?.checked ?? true,
      block_search: qlSearchEl?.checked ?? false,
      block_live: qlLiveEl?.checked ?? false,
      block_pip: qlPipEl?.checked ?? false,
    },
    `Arming ${minutes}m Quick Lock…`,
    `Quick Lock armed for ${minutes}m.`,
    () => {
      if (customInputEl) customInputEl.value = "";
    }
  );
}

async function handleQuickLockUntil(): Promise<void> {
  const dateStr = qlUntilDateEl?.value ?? "";
  const timeStr = qlUntilTimeEl?.value ?? "23:59";
  const untilUtc = parseDmyHmToUtcIso(dateStr, timeStr);
  if (!untilUtc) {
    setFeedback("Enter a valid future dd/mm/yyyy date and HH:MM time.", "error");
    qlUntilDateEl?.focus();
    return;
  }
  const norm = normalizeDmyOnBlur(dateStr);
  if (qlUntilDateEl && norm) qlUntilDateEl.value = norm;

  const domains = parseDomainsField();
  await runPopupCommand(
    {
      type: "popup_start_quick_lock",
      duration_secs: 0,
      until_utc: untilUtc,
      domains,
      block_shorts: qlShortsEl?.checked ?? true,
      block_home_feed: qlHomeEl?.checked ?? true,
      block_search: qlSearchEl?.checked ?? false,
      block_live: qlLiveEl?.checked ?? false,
      block_pip: qlPipEl?.checked ?? false,
    },
    `Arming Quick Lock until ${norm ?? dateStr} ${timeStr}…`,
    `Quick Lock armed until ${norm ?? dateStr} ${timeStr}.`
  );
}

async function handleBlockCurrentSite(): Promise<void> {
  if (!activeTabDomain) return;
  const qlRunning = currentState.profiles.some((p) => p.id === "quick-lock" && p.locked);
  const val = blockSiteDurationEl?.value ?? "30";

  if (!qlRunning && val === "until") {
    const dateStr = siteUntilDateEl?.value ?? "";
    const timeStr = siteUntilTimeEl?.value ?? "23:59";
    const untilUtc = parseDmyHmToUtcIso(dateStr, timeStr);
    if (!untilUtc) {
      setFeedback("Enter a valid future dd/mm/yyyy date and HH:MM time.", "error");
      siteUntilDateEl?.focus();
      return;
    }
    await runPopupCommand(
      {
        type: "popup_block_site",
        domain: activeTabDomain,
        duration_secs: 0,
        until_utc: untilUtc,
      },
      `Blocking ${activeTabDomain} until ${dateStr}…`,
      `Blocked ${activeTabDomain}.`
    );
    return;
  }

  const mins = parseOverrideMinutes(val) ?? 30;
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

async function handleBlockCurrentYtChannel(): Promise<void> {
  if (!activeYtChannel || (!activeYtChannel.channelId && !activeYtChannel.handle)) return;
  const qlRunning = currentState.profiles.some((p) => p.id === "quick-lock" && p.locked);
  const mins = parseOverrideMinutes(blockSiteDurationEl?.value ?? "30") ?? 30;
  await runPopupCommand(
    {
      type: "popup_block_youtube_channel",
      channel_id: activeYtChannel.channelId ?? undefined,
      handle: activeYtChannel.handle ?? undefined,
      duration_secs: qlRunning ? 0 : mins * 60,
    },
    `Blocking channel ${activeYtChannel.handle ?? activeYtChannel.channelId}…`,
    `Blocked channel.`
  );
}

function wireDateInput(input: HTMLInputElement | null, target: CalendarTarget): void {
  if (!input) return;
  let prevVal = input.value;
  input.addEventListener("focus", () => openCalendarFor(target));
  input.addEventListener("click", () => openCalendarFor(target));
  input.addEventListener("input", () => {
    closeCalendarPopover();
    const formatted = formatDmyLive(prevVal, input.value);
    if (formatted !== input.value) {
      input.value = formatted;
    }
    prevVal = input.value;
  });
  input.addEventListener("blur", () => {
    const norm = normalizeDmyOnBlur(input.value);
    if (norm) {
      input.value = norm;
      prevVal = norm;
    }
  });
}

wireDateInput(qlUntilDateEl, "ql");
wireDateInput(siteUntilDateEl, "site");

document.addEventListener("mousedown", (ev) => {
  if (!calendarTarget || !calendarPopoverEl || calendarPopoverEl.hidden) return;
  const t = ev.target as Node | null;
  if (!t) return;
  if (
    calendarPopoverEl.contains(t) ||
    t === qlUntilDateEl ||
    t === siteUntilDateEl
  ) {
    return;
  }
  closeCalendarPopover();
});

document.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && calendarTarget) {
    closeCalendarPopover();
  }
});

if (calPrevMonthBtn) {
  calPrevMonthBtn.addEventListener("click", () => {
    if (calendarMonth === 1) {
      calendarMonth = 12;
      calendarYear -= 1;
    } else {
      calendarMonth -= 1;
    }
    renderCalendarPopover();
  });
}

if (calNextMonthBtn) {
  calNextMonthBtn.addEventListener("click", () => {
    if (calendarMonth === 12) {
      calendarMonth = 1;
      calendarYear += 1;
    } else {
      calendarMonth += 1;
    }
    renderCalendarPopover();
  });
}

if (qlModeDurationBtn) {
  qlModeDurationBtn.addEventListener("click", () => {
    quickLockMode = "duration";
    closeCalendarPopover();
    renderQuickLockControls(currentState);
  });
}

if (qlModeUntilBtn) {
  qlModeUntilBtn.addEventListener("click", () => {
    quickLockMode = "until";
    initDefaultUntilInputs();
    renderQuickLockControls(currentState);
  });
}

for (const chip of untilPresetChips) {
  chip.addEventListener("click", () => {
    const preset = chip.dataset.untilPreset;
    const now = new Date();
    let target = new Date(now);
    let hhmm = "23:59";
    if (preset === "tonight") {
      hhmm = "23:59";
    } else if (preset === "tomorrow9") {
      target.setDate(target.getDate() + 1);
      hhmm = "09:00";
    } else if (preset === "3d") {
      target.setDate(target.getDate() + 3);
      hhmm = `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}`;
    } else if (preset === "7d") {
      target.setDate(target.getDate() + 7);
      hhmm = `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}`;
    }
    if (qlUntilDateEl) qlUntilDateEl.value = formatLocalDmy(target);
    if (qlUntilTimeEl) qlUntilTimeEl.value = hhmm;
    closeCalendarPopover();
  });
}

if (qlUntilSubmitBtn) {
  qlUntilSubmitBtn.addEventListener("click", () => {
    void handleQuickLockUntil();
  });
}

if (blockSiteDurationEl) {
  blockSiteDurationEl.addEventListener("change", () => {
    initDefaultUntilInputs();
    renderCurrentSiteCard(currentState);
  });
}

if (syncRefreshBtn) {
  syncRefreshBtn.addEventListener("click", () => {
    setFeedback("Refreshing sync…", "info");
    void fetchState(true);
  });
}

if (profilesSearchInputEl) {
  profilesSearchInputEl.addEventListener("input", () => {
    profileSearchQuery = profilesSearchInputEl.value;
    renderProfiles(currentState, Date.now());
  });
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
      setFeedback("Enter a whole number of minutes between 1 and 43200.", "error");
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
      setFeedback("Enter extend minutes between 1 and 43200.", "error");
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

if (blockYtChannelBtn) {
  blockYtChannelBtn.addEventListener("click", () => {
    void handleBlockCurrentYtChannel();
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

initDefaultUntilInputs();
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
