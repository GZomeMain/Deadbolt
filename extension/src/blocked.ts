import { api, storageGet } from "./shared/browser-shim";
import { formatCountdown, tickRemainingSecs } from "./shared/popup-utils";
import { isSafeHttpUrl } from "./shared/restore";
import { isRuleLocked, type EffectiveRule } from "./shared/rules";

const params = new URLSearchParams(location.search);
const reason = params.get("reason");
const blockedUrl = params.get("url");

const reasonEl = document.getElementById("reason");
const urlEl = document.getElementById("target-url");
const countdownEl = document.getElementById("lock-countdown");
const lockPillEl = document.getElementById("lock-pill");
const goBackBtn = document.getElementById("go-back-btn");

if (reasonEl && reason) {
  reasonEl.textContent = reason;
}
if (urlEl && blockedUrl) {
  urlEl.textContent = blockedUrl;
}

const GO_BACK_LOOP_KEY = "deadbolt_go_back_url";

function closeOrLeaveTab(): void {
  try {
    if (api?.tabs?.getCurrent && api?.tabs?.remove) {
      api.tabs.getCurrent((tab) => {
        if (tab?.id !== undefined) {
          api.tabs.remove(tab.id);
        } else {
          window.close();
        }
      });
      return;
    }
  } catch {
    // Fallback to window.close()
  }
  window.close();
}

function getPreviousAttemptedUrl(): string | null {
  try {
    return window.sessionStorage.getItem(GO_BACK_LOOP_KEY);
  } catch {
    return null;
  }
}

function setAttemptedBackUrl(url: string | null): void {
  try {
    if (url) {
      window.sessionStorage.setItem(GO_BACK_LOOP_KEY, url);
    } else {
      window.sessionStorage.removeItem(GO_BACK_LOOP_KEY);
    }
  } catch {
    // Ignore sessionStorage errors
  }
}

if (goBackBtn) {
  const referrerMatchesBlocked = Boolean(
    blockedUrl && document.referrer && document.referrer === blockedUrl
  );
  const loopedBack = Boolean(blockedUrl && getPreviousAttemptedUrl() === blockedUrl);

  if (
    window.history.length <= 1 ||
    ((referrerMatchesBlocked || loopedBack) && window.history.length <= 2)
  ) {
    goBackBtn.textContent = "Close Tab";
  }

  goBackBtn.addEventListener("click", () => {
    if (window.history.length <= 1) {
      closeOrLeaveTab();
      return;
    }
    if (referrerMatchesBlocked || loopedBack) {
      setAttemptedBackUrl(null);
      if (window.history.length > 2) {
        window.history.go(-2);
      } else {
        closeOrLeaveTab();
      }
      return;
    }
    setAttemptedBackUrl(blockedUrl);
    window.history.back();
  });
}

let cachedRule: EffectiveRule | null = null;
let cachedSyncMs: number | null = null;

function renderCountdown(): void {
  if (!countdownEl || !lockPillEl) return;
  if (!isRuleLocked(cachedRule)) {
    countdownEl.textContent = "00:00:00";
    lockPillEl.textContent = "UNLOCKING";
    return;
  }
  const baseSecs = cachedRule?.remaining_monotonic_secs ?? 0;
  if (baseSecs <= 0) {
    countdownEl.textContent = "ACTIVE";
    lockPillEl.textContent = "LOCKED";
    return;
  }
  const rem = tickRemainingSecs(baseSecs, cachedSyncMs, Date.now(), true);
  countdownEl.textContent = formatCountdown(rem);
  lockPillEl.textContent = "LOCKED";
}

function tryRestoreIfUnlocked(rule: unknown): void {
  cachedRule = (rule as EffectiveRule | null | undefined) ?? null;
  renderCountdown();
  if (!isRuleLocked(cachedRule) && isSafeHttpUrl(blockedUrl)) {
    window.location.replace(blockedUrl);
  }
}

storageGet(["activeRule", "lastSyncAtMs"]).then((data) => {
  cachedSyncMs = typeof data.lastSyncAtMs === "number" ? data.lastSyncAtMs : null;
  tryRestoreIfUnlocked(data.activeRule);
});

api.storage.onChanged.addListener((changes, area) => {
  if (area !== "local") return;
  if (changes.lastSyncAtMs) {
    cachedSyncMs =
      typeof changes.lastSyncAtMs.newValue === "number" ? changes.lastSyncAtMs.newValue : null;
  }
  if (changes.activeRule) {
    tryRestoreIfUnlocked(changes.activeRule.newValue);
  }
});

window.setInterval(renderCountdown, 1000);
