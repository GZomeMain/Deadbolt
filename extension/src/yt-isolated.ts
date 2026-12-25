import { api, storageGet, storageSet } from "./shared/browser-shim";
import { renderBlockedIframeDom } from "./shared/dom-block";
import { FailClosedGuard } from "./shared/fallback";
import { buildRestoreUrl } from "./shared/restore";
import {
  EffectiveRule,
  isRuleLocked,
  isValidChannelId,
  normalizeHandle,
} from "./shared/rules";
import { extractVideoIdFromUrl, isSameMediaTarget } from "./shared/yt-extractor";

const PREHIDE_STYLE_ID = "deadbolt-prehide";
const PENDING_ATTR = "data-deadbolt-pending";

let cachedRule: EffectiveRule | null = null;
let ruleLoaded = false;
let handleToChannelId: Record<string, string> = {};
let currentChannelId: string | null = null;
let currentHandle: string | null = null;
let currentIsLive = false;
let currentUrl = location.href;
let currentVideoId: string | null = extractVideoIdFromUrl(location.href);
let mediaGuardActive = true;
let mainScriptInjected = false;
let bootstrapObserver: MutationObserver | null = null;
const mutedByDeadbolt = new WeakSet<HTMLVideoElement>();

function isMv2(): boolean {
  try {
    return api.runtime.getManifest().manifest_version === 2;
  } catch {
    return false;
  }
}

function hasManifestMainWorldScript(scriptFile: string): boolean {
  try {
    const cs = api.runtime.getManifest().content_scripts ?? [];
    return cs.some(
      (entry) =>
        (entry as { world?: string; js?: string[] }).world === "MAIN" &&
        Array.isArray(entry.js) &&
        entry.js.includes(scriptFile)
    );
  } catch {
    return false;
  }
}

function needsDynamicMainScriptInjection(): boolean {
  return isMv2() && !hasManifestMainWorldScript("yt-main.js");
}

function requestMainResolve(): void {
  try {
    window.postMessage({ source: "deadbolt-isolated", event: "request-resolve" }, "*");
  } catch {
    // Ignore
  }
}

function disconnectBootstrapObserver(): void {
  if (bootstrapObserver) {
    bootstrapObserver.disconnect();
    bootstrapObserver = null;
  }
}

function attachStyleAndScriptIfReady(): boolean {
  const target = document.head || document.documentElement;
  if (!target) return false;

  if (document.documentElement && mediaGuardActive) {
    document.documentElement.setAttribute(PENDING_ATTR, "1");
  }

  if (!document.getElementById(PREHIDE_STYLE_ID)) {
    const style = document.createElement("style");
    style.id = PREHIDE_STYLE_ID;
    style.textContent = `html[${PENDING_ATTR}="1"] video { visibility: hidden !important; }`;
    target.appendChild(style);
  }

  if (needsDynamicMainScriptInjection() && !mainScriptInjected) {
    mainScriptInjected = true;
    const script = document.createElement("script");
    script.src = api.runtime.getURL("yt-main.js");
    script.async = false;
    target.prepend(script);
    script.addEventListener("load", () => script.remove());
  }

  return !needsDynamicMainScriptInjection() || mainScriptInjected;
}

function injectMainWorldScriptIfNeeded(): void {
  if (attachStyleAndScriptIfReady()) {
    disconnectBootstrapObserver();
    return;
  }

  if (!bootstrapObserver && typeof MutationObserver !== "undefined") {
    bootstrapObserver = new MutationObserver(() => {
      if (attachStyleAndScriptIfReady()) {
        disconnectBootstrapObserver();
      }
    });
    bootstrapObserver.observe(document, { childList: true, subtree: true });
  }
  setTimeout(injectMainWorldScriptIfNeeded, 10);
}

function ensurePrehideStyle(): void {
  mediaGuardActive = true;
  if (document.documentElement) {
    document.documentElement.setAttribute(PENDING_ATTR, "1");
  }
  attachStyleAndScriptIfReady();
}

function removePrehideStyle(): void {
  mediaGuardActive = false;
  disconnectBootstrapObserver();
  if (document.documentElement) {
    document.documentElement.removeAttribute(PENDING_ATTR);
  }
  document.querySelectorAll("video").forEach((v) => {
    if (mutedByDeadbolt.has(v)) {
      v.muted = false;
      mutedByDeadbolt.delete(v);
    }
  });
}

function silenceAndClearVideos(clearSrc: boolean): void {
  document.querySelectorAll("video").forEach((video) => {
    if (!video.muted) {
      mutedByDeadbolt.add(video);
      video.muted = true;
    }
    if (!video.paused) {
      video.pause();
    }
    if (clearSrc) {
      video.removeAttribute("src");
      try {
        video.srcObject = null;
        video.load();
      } catch {
        // Ignore
      }
    }
  });
}

function enforceBlock(reason: string): void {
  const videoTime = (document.querySelector("video") as HTMLVideoElement | null)?.currentTime;
  const restoreUrl = buildRestoreUrl(currentUrl, videoTime);

  ensurePrehideStyle();
  silenceAndClearVideos(true);
  disconnectBootstrapObserver();

  const isIframe = window.self !== window.top;
  if (isIframe) {
    // Replace embedded player DOM cleanly without innerHTML
    renderBlockedIframeDom("Deadbolt Blocked Embed", reason);
    return;
  }

  const target = new URL(api.runtime.getURL("blocked.html"));
  target.searchParams.set("reason", reason);
  target.searchParams.set("url", restoreUrl);
  window.location.replace(target.toString());
}

const guard = new FailClosedGuard({
  onBlock: (reason) => enforceBlock(reason),
  onAllow: () => removePrehideStyle(),
  onPending: () => {
    ensurePrehideStyle();
    silenceAndClearVideos(false);
  },
});

function evaluateCurrentPage(): void {
  if (!ruleLoaded) {
    return;
  }
  const ytRule = isRuleLocked(cachedRule) ? cachedRule?.youtube : null;
  guard.evaluate(ytRule, {
    url: currentUrl,
    channelId: currentChannelId,
    handle: currentHandle,
    handleToChannelId,
    isLive: currentIsLive,
  });
}

// Single captured play listener guards <video> playback while pending/blocked
document.addEventListener(
  "play",
  (ev) => {
    if (mediaGuardActive && ev.target instanceof HTMLVideoElement) {
      if (!ev.target.muted) {
        mutedByDeadbolt.add(ev.target);
        ev.target.muted = true;
      }
      ev.target.pause();
    }
  },
  true
);

// Register message listener BEFORE starting any fail-closed timer
window.addEventListener("message", (event) => {
  if (event.source !== window || !event.data || event.data.source !== "deadbolt-main") {
    return;
  }
  const msg = event.data as {
    event: string;
    url: string;
    videoId?: string | null;
    channelId: string | null;
    handle: string | null;
    isLive?: boolean;
  };

  const msgUrl = msg.url || location.href;
  const msgVideoId = msg.videoId ?? extractVideoIdFromUrl(msgUrl);

  if (msg.event === "navigate-start") {
    currentUrl = msgUrl;
    currentVideoId = msgVideoId;
    currentChannelId = null;
    currentHandle = null;
    currentIsLive = false;
    guard.resetForNavigation();
    ensurePrehideStyle();
    silenceAndClearVideos(false);
    evaluateCurrentPage();
    return;
  }

  const liveVideoId = extractVideoIdFromUrl(location.href);
  if (liveVideoId && msgVideoId && msgVideoId !== liveVideoId) {
    // Reject stale data from a previous video
    return;
  }

  if (msgUrl !== currentUrl || msgVideoId !== currentVideoId) {
    const sameTarget = isSameMediaTarget(currentUrl, msgUrl, currentVideoId, msgVideoId);
    currentUrl = msgUrl;
    currentVideoId = msgVideoId;
    if (!sameTarget) {
      currentChannelId = null;
      currentHandle = null;
      currentIsLive = false;
      guard.resetForNavigation();
    }
  }

  if (msg.isLive) {
    currentIsLive = true;
  }

  const msgChannelId = isValidChannelId(msg.channelId) ? msg.channelId : null;
  const normHandle = normalizeHandle(msg.handle);
  if (msgChannelId) {
    if (currentChannelId && currentChannelId !== msgChannelId && !normHandle) {
      currentHandle = null;
    }
    currentChannelId = msgChannelId;
  }
  if (normHandle) {
    currentHandle = normHandle;
    // Only cache handle->channelId when both came from the same message to prevent cross-channel poisoning
    if (msgChannelId && handleToChannelId[normHandle] !== msgChannelId) {
      handleToChannelId[normHandle] = msgChannelId;
      storageSet({ handleToChannelId });
    }
  }

  evaluateCurrentPage();
});

api.storage.onChanged.addListener((changes, area) => {
  if (area !== "local") return;
  ruleLoaded = true;
  if (changes.activeRule) {
    cachedRule = (changes.activeRule.newValue as EffectiveRule | null) ?? null;
  }
  if (changes.handleToChannelId) {
    handleToChannelId =
      (changes.handleToChannelId.newValue as Record<string, string>) ?? {};
  }
  evaluateCurrentPage();
});

document.addEventListener("visibilitychange", () => {
  if (document.visibilityState !== "hidden" && !currentChannelId) {
    requestMainResolve();
  }
  evaluateCurrentPage();
});

window.addEventListener("pageshow", () => {
  if (!currentChannelId) {
    requestMainResolve();
  }
  evaluateCurrentPage();
});

api.runtime?.onMessage?.addListener((raw: unknown, _sender, sendResponse) => {
  if (!raw || typeof raw !== "object") return false;
  const msg = raw as { type?: string };
  if (msg.type === "deadbolt_query_yt_channel") {
    sendResponse({
      channelId: currentChannelId,
      handle: currentHandle,
    });
    return false;
  }
  return false;
});

// Pre-hide immediately and inject yt-main.js (only when manifest does not declare world:"MAIN")
ensurePrehideStyle();
injectMainWorldScriptIfNeeded();
requestMainResolve();

// Load cached rules + handle map and only then evaluate (starts 2s fail-closed timer if needed)
storageGet(["activeRule", "handleToChannelId"]).then((data) => {
  ruleLoaded = true;
  if (data.activeRule) {
    cachedRule = data.activeRule as EffectiveRule;
  }
  if (data.handleToChannelId && typeof data.handleToChannelId === "object") {
    handleToChannelId = data.handleToChannelId as Record<string, string>;
  }
  if (!currentChannelId) {
    requestMainResolve();
  }
  evaluateCurrentPage();
});
