import { api, getExtensionId, storageGet, storageSet } from "./shared/browser-shim";
import { computePongHmac } from "./shared/hmac";
import { extractSafeRestoreUrlFromBlocked } from "./shared/restore";
import {
  EffectiveRule,
  HbClientMessage,
  HbServerMessage,
  isRestrictedSettingsUrl,
  isRuleLocked,
} from "./shared/rules";

const NMH_HOST = "com.blocker.host";

let port: chrome.runtime.Port | null = null;
let rulesVersion = 0;
let activeRule: EffectiveRule | null = null;
let sessionSecret: string | null = null;
let reconnectTimer: number | null = null;

function isStrictLockActive(): boolean {
  return isRuleLocked(activeRule);
}

function hasActiveYoutubeTab(): Promise<boolean> {
  return new Promise((resolve) => {
    try {
      api.tabs.query(
        { url: ["*://*.youtube.com/*", "*://*.youtube-nocookie.com/*"] },
        (tabs) => resolve(Array.isArray(tabs) && tabs.length > 0)
      );
    } catch {
      resolve(false);
    }
  });
}

function sendToHost(msg: HbClientMessage): void {
  try {
    port?.postMessage(msg);
  } catch (err) {
    console.warn("[Deadbolt] Failed to postMessage to native host:", err);
  }
}

function closeTabSafe(tabId: number): void {
  try {
    const maybe = api.tabs.remove(tabId) as unknown as Promise<void> | undefined;
    if (maybe && typeof maybe.catch === "function") {
      maybe.catch(() => {});
    }
  } catch {
    // Ignore
  }
}

function enforceRestrictedTabs(): void {
  if (!isStrictLockActive()) return;
  api.tabs.query({}, (tabs) => {
    for (const tab of tabs) {
      if (tab.id !== undefined && isRestrictedSettingsUrl(tab.url)) {
        closeTabSafe(tab.id);
      }
    }
  });
}

function updateTabSafe(tabId: number, restoreUrl: string): void {
  const isGecko = api.runtime.getURL("").startsWith("moz-extension:");
  const updateProps = isGecko
    ? ({ url: restoreUrl, loadReplace: true } as chrome.tabs.UpdateProperties)
    : { url: restoreUrl };
  try {
    const maybe = api.tabs.update(tabId, updateProps) as unknown as Promise<unknown> | undefined;
    if (maybe && typeof maybe.catch === "function") {
      maybe.catch(() => {
        if (isGecko) {
          try {
            api.tabs.update(tabId, { url: restoreUrl });
          } catch {
            // Ignore
          }
        }
      });
    }
  } catch {
    if (isGecko) {
      try {
        api.tabs.update(tabId, { url: restoreUrl });
      } catch {
        // Ignore
      }
    }
  }
}

function restoreBlockedTabs(): void {
  if (isStrictLockActive()) return;
  const blockedBaseUrl = api.runtime.getURL("blocked.html");
  const handleTabs = (tabs: chrome.tabs.Tab[]) => {
    for (const tab of tabs) {
      if (tab.id === undefined || !tab.url || !tab.url.startsWith(blockedBaseUrl)) {
        continue;
      }
      const restoreUrl = extractSafeRestoreUrlFromBlocked(tab.url);
      if (restoreUrl) {
        updateTabSafe(tab.id, restoreUrl);
      }
    }
  };

  try {
    api.tabs.query({ url: `${blockedBaseUrl}*` }, handleTabs);
  } catch {
    api.tabs.query({}, handleTabs);
  }
}

function connectNativeHost(): void {
  if (port) return;
  console.log(`[Deadbolt] Connecting to native messaging host '${NMH_HOST}'...`);
  try {
    port = api.runtime.connectNative(NMH_HOST);
  } catch (err) {
    console.error("[Deadbolt] connectNative threw:", err);
    scheduleReconnect();
    return;
  }

  port.onMessage.addListener(async (raw: unknown) => {
    const msg = raw as HbServerMessage;
    if (!msg || typeof msg !== "object") return;

    if (msg.type === "sync") {
      rulesVersion = msg.rules_version;
      activeRule = msg.rules;
      if (msg.session_secret) {
        sessionSecret = msg.session_secret;
      }
      console.log(
        `[Deadbolt] Received sync: rules_version=${rulesVersion}, locked=${isRuleLocked(
          activeRule
        )}, has_session_secret=${Boolean(msg.session_secret)}`
      );
      await storageSet({
        rulesVersion,
        activeRule,
      });
      if (isStrictLockActive()) {
        enforceRestrictedTabs();
      } else {
        restoreBlockedTabs();
      }
    } else if (msg.type === "ping") {
      console.log(
        `[Deadbolt] Received ping: nonce=${msg.nonce}, rules_version=${msg.rules_version}`
      );
      if (!sessionSecret) {
        console.warn("[Deadbolt] Ignoring ping because session_secret is not yet initialized");
        return;
      }
      const extId = getExtensionId();
      const [hmac, youtubeActive] = await Promise.all([
        computePongHmac(sessionSecret, msg.nonce, extId),
        hasActiveYoutubeTab(),
      ]);
      console.log(`[Deadbolt] Sending pong: ext_id=${extId}, rules_version=${rulesVersion}`);
      sendToHost({
        type: "pong",
        nonce: msg.nonce,
        ext_id: extId,
        rules_version: rulesVersion,
        hmac,
        youtube_active: youtubeActive,
      });
    }
  });

  port.onDisconnect.addListener(() => {
    const lastErr = api.runtime?.lastError?.message;
    console.warn(
      `[Deadbolt] Native port disconnected${lastErr ? `: ${lastErr}` : ""}; scheduling reconnect`
    );
    port = null;
    scheduleReconnect();
  });

  const helloMsg: HbClientMessage = {
    type: "hello",
    ext_id: getExtensionId(),
    rules_version: rulesVersion,
  };
  console.log(`[Deadbolt] Sending initial hello: ext_id=${helloMsg.ext_id}`);
  sendToHost(helloMsg);
}

function scheduleReconnect(): void {
  if (reconnectTimer !== null) return;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connectNativeHost();
  }, 1000) as unknown as number;
}

api.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (!isStrictLockActive()) return;
  const url = changeInfo.url;
  if (!url) return;
  if (url.startsWith("https://") || url.startsWith("http://")) return;
  if (isRestrictedSettingsUrl(url)) {
    closeTabSafe(tabId);
  }
});

api.tabs.onCreated.addListener((tab) => {
  if (!isStrictLockActive()) return;
  const url = tab.url;
  if (!url || tab.id === undefined) return;
  if (url.startsWith("https://") || url.startsWith("http://")) return;
  if (isRestrictedSettingsUrl(url)) {
    closeTabSafe(tab.id);
  }
});

storageGet(["activeRule", "rulesVersion"]).then((data) => {
  if (data.activeRule) activeRule = data.activeRule as EffectiveRule;
  if (typeof data.rulesVersion === "number") rulesVersion = data.rulesVersion;
  enforceRestrictedTabs();
});

connectNativeHost();
