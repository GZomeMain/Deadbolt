import { api, storageGet } from "./shared/browser-shim";
import { renderBlockedIframeDom } from "./shared/dom-block";
import { buildRestoreUrl } from "./shared/restore";
import {
  EffectiveRule,
  evaluateWebsiteAccess,
  isPipBlockActive,
  isRuleLocked,
} from "./shared/rules";

const PIP_ATTR = "data-deadbolt-block-pip";

let cachedRule: EffectiveRule | null = null;
let ruleLoaded = false;
let mainInjected = false;
let bootstrapObs: MutationObserver | null = null;

function isMv2(): boolean {
  try {
    return api.runtime.getManifest().manifest_version === 2;
  } catch {
    return false;
  }
}

function attachMainAndPipAttr(): boolean {
  const docEl = document.documentElement;
  const target = document.head || docEl;
  if (!target || !docEl) return false;

  syncPipState();

  if (isMv2() && !mainInjected) {
    mainInjected = true;
    const script = document.createElement("script");
    script.src = api.runtime.getURL("site-main.js");
    script.async = false;
    target.prepend(script);
    script.addEventListener("load", () => script.remove());
  }

  return !isMv2() || mainInjected;
}

function ensureSiteMainInjected(): void {
  if (attachMainAndPipAttr()) {
    if (bootstrapObs) {
      bootstrapObs.disconnect();
      bootstrapObs = null;
    }
    return;
  }
  if (!bootstrapObs && typeof MutationObserver !== "undefined") {
    bootstrapObs = new MutationObserver(() => {
      if (attachMainAndPipAttr() && bootstrapObs) {
        bootstrapObs.disconnect();
        bootstrapObs = null;
      }
    });
    bootstrapObs.observe(document, { childList: true, subtree: true });
  }
  setTimeout(ensureSiteMainInjected, 15);
}

function syncPipState(): void {
  const blockPip = isPipBlockActive(cachedRule);
  if (document.documentElement) {
    document.documentElement.setAttribute(PIP_ATTR, blockPip ? "1" : "0");
  }
  window.postMessage({ source: "deadbolt-site-isolated", blockPip }, "*");

  if (blockPip) {
    document.querySelectorAll("video").forEach((v) => {
      try {
        (v as HTMLVideoElement).disablePictureInPicture = true;
      } catch {
        // Ignore
      }
    });
    if (document.pictureInPictureElement && typeof document.exitPictureInPicture === "function") {
      document.exitPictureInPicture().catch(() => {});
    }
  }
}

function enforceWebsiteBlock(reason: string): void {
  const restoreUrl = buildRestoreUrl(location.href);
  document.querySelectorAll("video, audio").forEach((m) => {
    try {
      (m as HTMLMediaElement).pause();
    } catch {
      // Ignore
    }
  });

  try {
    window.stop();
  } catch {
    // Ignore
  }

  if (window.self !== window.top) {
    renderBlockedIframeDom("Deadbolt Blocked Site", reason);
    return;
  }
  const target = new URL(api.runtime.getURL("blocked.html"));
  target.searchParams.set("reason", reason);
  target.searchParams.set("url", restoreUrl);
  window.location.replace(target.toString());
}

function evaluatePage(): void {
  syncPipState();
  if (!ruleLoaded) return;
  const webRule = isRuleLocked(cachedRule) ? cachedRule?.websites : null;
  const decision = evaluateWebsiteAccess(webRule, location.href);
  if (decision.action === "block") {
    enforceWebsiteBlock(decision.reason);
  }
}

document.addEventListener(
  "enterpictureinpicture",
  () => {
    if (isPipBlockActive(cachedRule) && typeof document.exitPictureInPicture === "function") {
      document.exitPictureInPicture().catch(() => {});
    }
  },
  true
);

api.storage.onChanged.addListener((changes, area) => {
  if (area !== "local") return;
  ruleLoaded = true;
  if (changes.activeRule) {
    cachedRule = (changes.activeRule.newValue as EffectiveRule | null) ?? null;
  }
  evaluatePage();
});

window.addEventListener("pageshow", (e) => {
  if (e.persisted) {
    void evaluatePage();
  }
});

ensureSiteMainInjected();

storageGet(["activeRule"]).then((data) => {
  ruleLoaded = true;
  if (data.activeRule) {
    cachedRule = data.activeRule as EffectiveRule;
  }
  evaluatePage();
});
