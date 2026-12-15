import {
  api,
  getExtensionId,
  sendRuntimeMessage,
  storageGet,
  storageSet,
} from "./shared/browser-shim";
import { computePongHmac } from "./shared/hmac";
import {
  buildNmhClientCommand,
  PopupBroadcastMessage,
  PopupCommandResponse,
  PopupStateSnapshot,
} from "./shared/popup-protocol";
import { extractSafeRestoreUrlFromBlocked } from "./shared/restore";
import {
  BlockProfileSummary,
  EffectiveRule,
  evaluateWebsiteAccess,
  HbClientMessage,
  HbServerMessage,
  isRestrictedSettingsUrl,
  isRuleLocked,
  RoutinePhase,
} from "./shared/rules";

const NMH_HOST = "com.blocker.host";
const NMH_COMMAND_TIMEOUT_MS = 5000;

let port: chrome.runtime.Port | null = null;
let rulesVersion = 0;
let activeRule: EffectiveRule | null = null;
let profiles: BlockProfileSummary[] = [];
let allowanceRemainingSecs: number | null = null;
let routinePhase: RoutinePhase | null = null;
let routinePhaseRemainingSecs: number | null = null;
let routineRemainingCycles: number | null = null;
let lastSyncAtMs: number | null = null;
let lastError: string | null = null;
let sessionSecret: string | null = null;
let reconnectTimer: number | null = null;
let nextRequestSeq = 0;

interface PendingNmhCommand {
  resolve: (res: PopupCommandResponse) => void;
  timer: number;
}

const pendingCommands = new Map<string, PendingNmhCommand>();

function buildPopupStateSnapshot(): PopupStateSnapshot {
  return {
    connected: port !== null,
    lastSyncAtMs,
    lastError,
    rulesVersion,
    activeRule,
    profiles,
    allowanceRemainingSecs,
    routinePhase,
    routinePhaseRemainingSecs,
    routineRemainingCycles,
  };
}

function broadcastPopupState(): void {
  const msg: PopupBroadcastMessage = {
    type: "popup_state_update",
    state: buildPopupStateSnapshot(),
  };
  void sendRuntimeMessage(msg);
}

function resolvePendingCommand(requestId: string, ok: boolean, message: string): void {
  const pending = pendingCommands.get(requestId);
  if (!pending) return;
  pendingCommands.delete(requestId);
  clearTimeout(pending.timer);
  pending.resolve({
    ok,
    message,
    state: buildPopupStateSnapshot(),
  });
}

function rejectAllPendingCommands(reason: string): void {
  for (const [reqId, pending] of pendingCommands.entries()) {
    clearTimeout(pending.timer);
    pending.resolve({
      ok: false,
      message: reason,
      state: buildPopupStateSnapshot(),
    });
    pendingCommands.delete(reqId);
  }
}

function isStrictLockActive(): boolean {
  return isRuleLocked(activeRule);
}

function collectOpenTabState(): Promise<{ youtubeActive: boolean; activeHosts: string[] }> {
  return new Promise((resolve) => {
    try {
      api.tabs.query({}, (tabs) => {
        if (!Array.isArray(tabs)) {
          resolve({ youtubeActive: false, activeHosts: [] });
          return;
        }
        let youtubeActive = false;
        const hostSet = new Set<string>();
        for (const tab of tabs) {
          const rawUrl = tab.url;
          if (!rawUrl) continue;
          try {
            const u = new URL(rawUrl);
            if (u.protocol === "http:" || u.protocol === "https:") {
              const host = u.hostname.toLowerCase().replace(/\.+$/g, "");
              if (host) {
                hostSet.add(host);
                if (host.endsWith("youtube.com") || host.endsWith("youtube-nocookie.com")) {
                  youtubeActive = true;
                }
              }
            }
          } catch {
            // Ignore malformed URLs
          }
        }
        resolve({ youtubeActive, activeHosts: Array.from(hostSet) });
      });
    } catch {
      resolve({ youtubeActive: false, activeHosts: [] });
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

function maybeBlockWebsiteTab(tabId: number, url: string | undefined): void {
  if (!isStrictLockActive() || !url || !activeRule?.websites) return;
  if (!url.startsWith("https://") && !url.startsWith("http://")) return;
  const blockedBaseUrl = api.runtime.getURL("blocked.html");
  if (url.startsWith(blockedBaseUrl)) return;

  const decision = evaluateWebsiteAccess(activeRule.websites, url);
  if (decision.action === "block") {
    const target = new URL(blockedBaseUrl);
    target.searchParams.set("reason", decision.reason);
    target.searchParams.set("url", url);
    updateTabSafe(tabId, target.toString());
  }
}

function enforceRestrictedTabs(): void {
  if (!isStrictLockActive()) return;
  api.tabs.query({}, (tabs) => {
    for (const tab of tabs) {
      if (tab.id === undefined) continue;
      if (isRestrictedSettingsUrl(tab.url)) {
        closeTabSafe(tab.id);
      } else {
        maybeBlockWebsiteTab(tab.id, tab.url);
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
      profiles = Array.isArray(msg.profiles) ? msg.profiles : [];
      allowanceRemainingSecs =
        typeof msg.allowance_remaining_secs === "number" ? msg.allowance_remaining_secs : null;
      routinePhase = msg.routine_phase ?? null;
      routinePhaseRemainingSecs =
        typeof msg.routine_phase_remaining_secs === "number"
          ? msg.routine_phase_remaining_secs
          : null;
      routineRemainingCycles =
        typeof msg.routine_remaining_cycles === "number" ? msg.routine_remaining_cycles : null;
      lastSyncAtMs = Date.now();
      lastError = null;
      if (msg.session_secret) {
        sessionSecret = msg.session_secret;
      }
      console.log(
        `[Deadbolt] Received sync: rules_version=${rulesVersion}, locked=${isRuleLocked(
          activeRule
        )}, profiles=${profiles.length}, has_session_secret=${Boolean(msg.session_secret)}`
      );
      await storageSet({
        rulesVersion,
        activeRule,
        profiles,
        allowanceRemainingSecs,
        routinePhase,
        routinePhaseRemainingSecs,
        routineRemainingCycles,
        lastSyncAtMs,
      });
      if (isStrictLockActive()) {
        enforceRestrictedTabs();
      } else {
        restoreBlockedTabs();
      }
      broadcastPopupState();
    } else if (msg.type === "command_result") {
      if (typeof msg.rules_version === "number") {
        rulesVersion = msg.rules_version;
      }
      if (msg.request_id) {
        resolvePendingCommand(
          msg.request_id,
          Boolean(msg.ok),
          msg.message || (msg.ok ? "Lock updated" : "Command failed")
        );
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
      const [hmac, tabState] = await Promise.all([
        computePongHmac(sessionSecret, msg.nonce, extId),
        collectOpenTabState(),
      ]);
      console.log(`[Deadbolt] Sending pong: ext_id=${extId}, rules_version=${rulesVersion}`);
      sendToHost({
        type: "pong",
        nonce: msg.nonce,
        ext_id: extId,
        rules_version: rulesVersion,
        hmac,
        youtube_active: tabState.youtubeActive,
        active_hosts: tabState.activeHosts,
      });
    }
  });

  port.onDisconnect.addListener(() => {
    const lastErr = api.runtime?.lastError?.message;
    console.warn(
      `[Deadbolt] Native port disconnected${lastErr ? `: ${lastErr}` : ""}; scheduling reconnect`
    );
    port = null;
    lastError = lastErr || "Deadbolt native host disconnected";
    rejectAllPendingCommands(lastError);
    broadcastPopupState();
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

if (api.webNavigation?.onBeforeNavigate) {
  api.webNavigation.onBeforeNavigate.addListener((details) => {
    if (!isStrictLockActive()) return;
    if (details.frameId !== 0) return;
    maybeBlockWebsiteTab(details.tabId, details.url);
  });
}

api.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (!isStrictLockActive()) return;
  const url = changeInfo.url;
  if (!url) return;
  if (url.startsWith("https://") || url.startsWith("http://")) {
    maybeBlockWebsiteTab(tabId, url);
    return;
  }
  if (isRestrictedSettingsUrl(url)) {
    closeTabSafe(tabId);
  }
});

api.tabs.onCreated.addListener((tab) => {
  if (!isStrictLockActive()) return;
  const url = tab.url;
  if (!url || tab.id === undefined) return;
  if (url.startsWith("https://") || url.startsWith("http://")) {
    maybeBlockWebsiteTab(tab.id, url);
    return;
  }
  if (isRestrictedSettingsUrl(url)) {
    closeTabSafe(tab.id);
  }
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
  if (data.activeRule) activeRule = data.activeRule as EffectiveRule;
  if (typeof data.rulesVersion === "number") rulesVersion = data.rulesVersion;
  if (Array.isArray(data.profiles)) profiles = data.profiles as BlockProfileSummary[];
  if (typeof data.allowanceRemainingSecs === "number") {
    allowanceRemainingSecs = data.allowanceRemainingSecs;
  }
  if (data.routinePhase === "work" || data.routinePhase === "break") {
    routinePhase = data.routinePhase;
  }
  if (typeof data.routinePhaseRemainingSecs === "number") {
    routinePhaseRemainingSecs = data.routinePhaseRemainingSecs;
  }
  if (typeof data.routineRemainingCycles === "number") {
    routineRemainingCycles = data.routineRemainingCycles;
  }
  if (typeof data.lastSyncAtMs === "number") {
    lastSyncAtMs = data.lastSyncAtMs;
  }
  enforceRestrictedTabs();
  broadcastPopupState();
});

api.runtime.onMessage.addListener((raw: unknown, _sender, sendResponse) => {
  if (!raw || typeof raw !== "object") return false;
  const req = raw as Record<string, unknown>;
  if (typeof req.type !== "string" || !req.type.startsWith("popup_")) {
    return false;
  }
  if (req.type === "popup_state_update") {
    return false;
  }

  if (req.type === "popup_get_state") {
    if (!port) {
      connectNativeHost();
    } else if (req.refresh !== false) {
      nextRequestSeq += 1;
      sendToHost({
        type: "request_sync",
        request_id: `sync_${Date.now()}_${nextRequestSeq}`,
      });
    }
    sendResponse({
      ok: true,
      message: "ok",
      state: buildPopupStateSnapshot(),
    } satisfies PopupCommandResponse);
    return false;
  }

  if (
    req.type === "popup_start_block" ||
    req.type === "popup_start_quick_lock" ||
    req.type === "popup_extend_block" ||
    req.type === "popup_block_site" ||
    req.type === "popup_open_ui"
  ) {
    nextRequestSeq += 1;
    const requestId = `cmd_${Date.now()}_${nextRequestSeq}`;
    const cmd = buildNmhClientCommand(req, requestId);
    if (!cmd) {
      sendResponse({
        ok: false,
        message: "Invalid lock command parameters",
        state: buildPopupStateSnapshot(),
      } satisfies PopupCommandResponse);
      return false;
    }

    if (!port) {
      connectNativeHost();
    }
    if (!port) {
      sendResponse({
        ok: false,
        message: "Deadbolt service is disconnected",
        state: buildPopupStateSnapshot(),
      } satisfies PopupCommandResponse);
      return false;
    }

    const timer = setTimeout(() => {
      resolvePendingCommand(requestId, false, "Timed out waiting for Deadbolt service");
    }, NMH_COMMAND_TIMEOUT_MS) as unknown as number;

    pendingCommands.set(requestId, {
      resolve: (res) => sendResponse(res),
      timer,
    });

    try {
      port.postMessage(cmd);
    } catch (err) {
      resolvePendingCommand(
        requestId,
        false,
        err instanceof Error ? err.message : "Failed to send command to Deadbolt native host"
      );
    }
    return true;
  }

  // Security invariant: never expose unlock, disable, pause, or rule-weakening handlers.
  sendResponse({
    ok: false,
    message: "Unsupported popup action",
    state: buildPopupStateSnapshot(),
  } satisfies PopupCommandResponse);
  return false;
});

connectNativeHost();
