// Runs in page MAIN world (native world:"MAIN" on MV3, <script> injection on MV2/Gecko).
// Extracts canonical UC... channel IDs and @handles from YouTube SPA/player/DOM/API sources before playback.

import { isValidChannelId, normalizeHandle } from "./shared/rules";
import {
  extractChannelIdFromUrl,
  extractChannelInfo,
  extractFromNavigateDetail,
  extractHandleFromUrl,
  extractVideoIdFromUrl,
  isSameMediaTarget,
  type ExtractedChannelInfo,
} from "./shared/yt-extractor";

interface DeadboltChannelMsg {
  source: "deadbolt-main";
  event:
    | "init"
    | "api"
    | "navigate-start"
    | "navigate-finish"
    | "page-data"
    | "url-change"
    | "dom-poll";
  url: string;
  videoId: string | null;
  channelId: string | null;
  handle: string | null;
  isLive?: boolean;
}

type PlayerLike = HTMLElement & {
  getPlayerResponse?: () => unknown;
  getVideoData?: () => { video_id?: string; author?: string; ucid?: string } | null;
};

type FlexyLike = HTMLElement & {
  playerData?: unknown;
  data?: unknown;
};

(function initDeadboltMain() {
  const w = window as unknown as Record<string, unknown>;
  if (w.__deadboltMainActive) return;
  w.__deadboltMainActive = true;

  const videoChannelCache = new Map<
    string,
    { channelId: string | null; handle: string | null; isLive: boolean }
  >();
  let lastUrl = location.href;
  let lastVideoId = extractVideoIdFromUrl(location.href);
  let lastPostSignature = "";
  let hasSpaNavigated = false;
  let awaitingSpaFinish = false;
  let pollTimers: number[] = [];
  let domObserver: MutationObserver | null = null;
  let observerTimer: number | null = null;

  function disconnectDomObserver(): void {
    if (domObserver) {
      domObserver.disconnect();
      domObserver = null;
    }
    if (observerTimer !== null) {
      clearTimeout(observerTimer);
      observerTimer = null;
    }
  }

  function ensureDomObserver(): void {
    if (domObserver || typeof MutationObserver === "undefined" || typeof document === "undefined") {
      return;
    }
    domObserver = new MutationObserver(() => {
      if (observerTimer !== null) return;
      observerTimer = window.setTimeout(() => {
        observerTimer = null;
        const resolved = resolveAllSources("dom-poll");
        if (resolved.channelId) {
          disconnectDomObserver();
        }
      }, 50);
    });
    try {
      domObserver.observe(document, { childList: true, subtree: true });
    } catch {
      disconnectDomObserver();
    }
  }

  function cacheVideoChannel(
    videoId: string | null,
    channelId: string | null,
    handle: string | null,
    isLive = false
  ): void {
    if (!videoId || (!channelId && !handle && !isLive)) return;
    const prev = videoChannelCache.get(videoId);
    const mergedChannelId = channelId ?? prev?.channelId ?? null;
    const mergedHandle = handle ?? prev?.handle ?? null;
    const mergedIsLive = Boolean(isLive || prev?.isLive);
    videoChannelCache.set(videoId, {
      channelId: mergedChannelId,
      handle: mergedHandle,
      isLive: mergedIsLive,
    });
    if (videoChannelCache.size > 24) {
      const oldestKey = videoChannelCache.keys().next().value;
      if (oldestKey !== undefined) videoChannelCache.delete(oldestKey);
    }
  }

  function clearPollTimers(): void {
    for (const t of pollTimers) {
      clearTimeout(t);
    }
    pollTimers = [];
  }

  function postInfo(
    event: DeadboltChannelMsg["event"],
    url: string,
    videoId: string | null,
    channelId: string | null,
    handle: string | null,
    forceEmit = false,
    isLive = false
  ): void {
    const sig = `${event}|${url}|${videoId ?? ""}|${channelId ?? ""}|${handle ?? ""}|${isLive ? 1 : 0}`;
    if (!forceEmit && sig === lastPostSignature) {
      return;
    }
    lastPostSignature = sig;
    const msg: DeadboltChannelMsg = {
      source: "deadbolt-main",
      event,
      url,
      videoId,
      channelId,
      handle,
      isLive,
    };
    window.postMessage(msg, "*");
  }

  function verifyCandidate(
    cand: ExtractedChannelInfo,
    currentVideoId: string | null,
    requireVideoId = false
  ): { channelId: string | null; handle: string | null; isLive: boolean } | null {
    if (currentVideoId) {
      if (cand.videoId && cand.videoId !== currentVideoId) {
        return null;
      }
      if (requireVideoId && !cand.videoId) {
        return null;
      }
    }
    return { channelId: cand.channelId, handle: cand.handle, isLive: cand.isLive };
  }

  function mergeInfo(
    acc: { channelId: string | null; handle: string | null; isLive: boolean },
    next: { channelId: string | null; handle: string | null; isLive?: boolean } | null
  ): void {
    if (!next) return;
    if (!acc.channelId && next.channelId) acc.channelId = next.channelId;
    if (!acc.handle && next.handle) acc.handle = next.handle;
    if (next.isLive) acc.isLive = true;
  }

  function resolveFromPlayerElements(
    currentVideoId: string | null
  ): { channelId: string | null; handle: string | null; isLive: boolean } {
    const out = { channelId: null as string | null, handle: null as string | null, isLive: false };

    for (const id of ["movie_player", "shorts-player"]) {
      const player = document.getElementById(id) as PlayerLike | null;
      if (!player) continue;

      try {
        if (typeof player.getPlayerResponse === "function") {
          const resp = player.getPlayerResponse();
          const info = extractChannelInfo(resp);
          mergeInfo(out, verifyCandidate(info, currentVideoId));
        }
      } catch {
        // Ignore player hook errors
      }

      try {
        if (typeof player.getVideoData === "function") {
          const vd = player.getVideoData();
          if (vd && typeof vd === "object") {
            const vdVid = typeof vd.video_id === "string" ? vd.video_id : null;
            if (!currentVideoId || !vdVid || vdVid === currentVideoId) {
              if (!out.channelId && isValidChannelId(vd.ucid)) {
                out.channelId = vd.ucid;
              }
              if (typeof vd.author === "string") {
                if (!out.channelId && isValidChannelId(vd.author)) {
                  out.channelId = vd.author;
                } else if (!out.handle && vd.author.trim().startsWith("@")) {
                  out.handle = normalizeHandle(vd.author);
                }
              }
            }
          }
        }
      } catch {
        // Ignore getVideoData errors
      }

      if (out.channelId && out.handle) break;
    }

    const flexy = document.querySelector("ytd-watch-flexy") as FlexyLike | null;
    if (flexy) {
      const isHidden = flexy.hasAttribute?.("hidden") ?? false;
      const flexyAttrVid = flexy.getAttribute?.("video-id") || null;
      const skipForHiddenChannel = !currentVideoId && isHidden;
      const skipForMismatch =
        Boolean(currentVideoId && flexyAttrVid && flexyAttrVid !== currentVideoId);

      if (!skipForHiddenChannel && !skipForMismatch) {
        if (flexy.playerData) {
          mergeInfo(out, verifyCandidate(extractChannelInfo(flexy.playerData), currentVideoId));
        }
        if ((!out.channelId || !out.handle) && flexy.data) {
          mergeInfo(out, verifyCandidate(extractChannelInfo(flexy.data), currentVideoId));
        }
      }
    }

    return out;
  }

  function resolveFromDomFallbacks(
    currentVideoId: string | null
  ): { channelId: string | null; handle: string | null } {
    const out = { channelId: null as string | null, handle: null as string | null };

    const metaVideoId =
      document.querySelector('meta[itemprop="videoId"]')?.getAttribute("content") || null;
    const canonicalHref =
      document.querySelector('link[rel="canonical"]')?.getAttribute("href") || null;
    const canonicalVideoId = extractVideoIdFromUrl(canonicalHref);
    const flexyAttrVid =
      document.querySelector("ytd-watch-flexy")?.getAttribute("video-id") || null;

    const domHasMismatchedVideo =
      Boolean(currentVideoId) &&
      ((metaVideoId !== null && metaVideoId !== currentVideoId) ||
        (canonicalVideoId !== null && canonicalVideoId !== currentVideoId) ||
        (flexyAttrVid !== null && flexyAttrVid !== currentVideoId));

    if (!domHasMismatchedVideo) {
      // On SPA navigation, YouTube often leaves <meta itemprop="channelId"> and <link rel="canonical">
      // from the initial cold-load page unless videoId / handle on those tags matches the new page.
      const urlHandle = extractHandleFromUrl(location.href);
      const canonicalHandle = extractHandleFromUrl(canonicalHref);
      const metaFresh =
        !hasSpaNavigated ||
        (currentVideoId !== null &&
          (metaVideoId === currentVideoId || canonicalVideoId === currentVideoId)) ||
        (currentVideoId === null && urlHandle !== null && canonicalHandle === urlHandle);

      if (metaFresh) {
        const metaChannelId =
          document.querySelector('meta[itemprop="channelId"]')?.getAttribute("content") ||
          document.querySelector('meta[itemprop="identifier"]')?.getAttribute("content") ||
          null;
        if (isValidChannelId(metaChannelId)) {
          out.channelId = metaChannelId;
        }
        if (canonicalHref) {
          if (!out.channelId) out.channelId = extractChannelIdFromUrl(canonicalHref);
          if (!out.handle) out.handle = extractHandleFromUrl(canonicalHref);
        }
      }

      const ownerDomTrusted =
        !awaitingSpaFinish ||
        (currentVideoId !== null && flexyAttrVid === currentVideoId);

      if (ownerDomTrusted) {
        // Never use bare "#channel-name" — YouTube reuses that ID on sidebar recommendation
        // cards, which causes a recommended video's @handle to be paired with the current video.
        const selectors =
          currentVideoId !== null
            ? [
                'ytd-watch-metadata #owner a[href*="/channel/UC"]',
                'ytd-watch-metadata #owner a[href*="/@"]',
                '#owner a[href*="/channel/UC"]',
                '#owner a[href*="/@"]',
                'ytd-watch-metadata #upload-info #channel-name a[href*="/channel/UC"]',
                'ytd-watch-metadata #upload-info #channel-name a[href*="/@"]',
                'ytd-video-owner-renderer #channel-name a[href*="/channel/UC"]',
                'ytd-video-owner-renderer #channel-name a[href*="/@"]',
              ]
            : [
                'ytd-c4-tabbed-header-renderer #channel-name a[href*="/channel/UC"]',
                'ytd-c4-tabbed-header-renderer #channel-name a[href*="/@"]',
                '#channel-header #channel-name a[href*="/channel/UC"]',
                '#channel-header #channel-name a[href*="/@"]',
                'yt-page-header-renderer a[href*="/channel/UC"]',
                'yt-page-header-renderer a[href*="/@"]',
              ];
        for (const sel of selectors) {
          const el = document.querySelector(sel);
          const href = el?.getAttribute("href");
          if (!href) continue;
          if (!out.channelId) out.channelId = extractChannelIdFromUrl(href);
          if (!out.handle) out.handle = extractHandleFromUrl(href);
          if (out.channelId && out.handle) break;
        }
      }
    }

    return out;
  }

  function resolveAllSources(
    event: DeadboltChannelMsg["event"],
    detail?: unknown,
    forceEmit = false
  ): { channelId: string | null; handle: string | null; isLive: boolean } {
    const currentUrl = location.href;
    const currentVideoId = extractVideoIdFromUrl(currentUrl);
    const acc = { channelId: null as string | null, handle: null as string | null, isLive: false };

    if (currentVideoId) {
      const cached = videoChannelCache.get(currentVideoId);
      if (cached) {
        mergeInfo(acc, cached);
      }
    }

    if (detail) {
      const fromDetail = extractFromNavigateDetail(detail, currentVideoId);
      mergeInfo(acc, verifyCandidate(fromDetail, currentVideoId));
    }

    if (!acc.channelId || !acc.handle) {
      mergeInfo(acc, resolveFromPlayerElements(currentVideoId));
    }

    if (!acc.channelId || !acc.handle) {
      mergeInfo(
        acc,
        verifyCandidate(extractChannelInfo(w.ytInitialPlayerResponse), currentVideoId, hasSpaNavigated)
      );
      mergeInfo(
        acc,
        verifyCandidate(extractChannelInfo(w.ytInitialData), currentVideoId, hasSpaNavigated)
      );
      const ytplayerRaw = (
        w.ytplayer as { config?: { args?: { raw_player_response?: unknown } } } | undefined
      )?.config?.args?.raw_player_response;
      if (ytplayerRaw) {
        mergeInfo(
          acc,
          verifyCandidate(extractChannelInfo(ytplayerRaw), currentVideoId, hasSpaNavigated)
        );
      }
    }

    if (!acc.channelId || !acc.handle) {
      mergeInfo(acc, resolveFromDomFallbacks(currentVideoId));
    }

    if (currentVideoId && (acc.channelId || acc.handle || acc.isLive)) {
      cacheVideoChannel(currentVideoId, acc.channelId, acc.handle, acc.isLive);
    }

    if (acc.channelId) {
      clearPollTimers();
      disconnectDomObserver();
    }

    postInfo(event, currentUrl, currentVideoId, acc.channelId, acc.handle, forceEmit, acc.isLive);
    return acc;
  }

  function scheduleFollowUpPolls(): void {
    clearPollTimers();
    ensureDomObserver();
    for (const delay of [50, 150, 400, 800, 1400, 1900]) {
      const id = window.setTimeout(() => {
        resolveAllSources("dom-poll");
      }, delay);
      pollTimers.push(id);
    }
  }

  function onUrlOrVideoChange(event: DeadboltChannelMsg["event"]): void {
    const nextUrl = location.href;
    const nextVideoId = extractVideoIdFromUrl(nextUrl);
    if (nextUrl === lastUrl && nextVideoId === lastVideoId) return;
    const sameTarget = isSameMediaTarget(lastUrl, nextUrl, lastVideoId, nextVideoId);
    lastUrl = nextUrl;
    lastVideoId = nextVideoId;
    if (!sameTarget) {
      hasSpaNavigated = true;
    }
    const resolved = resolveAllSources(event, undefined, true);
    if (!resolved.channelId) {
      scheduleFollowUpPolls();
    }
  }

  function extractVideoIdFromBody(body: unknown): string | null {
    let text: string | null = null;
    if (typeof body === "string") {
      text = body;
    } else if (body instanceof ArrayBuffer && typeof TextDecoder !== "undefined") {
      try {
        text = new TextDecoder().decode(new Uint8Array(body));
      } catch {
        return null;
      }
    } else if (ArrayBuffer.isView(body) && typeof TextDecoder !== "undefined") {
      try {
        text = new TextDecoder().decode(body);
      } catch {
        return null;
      }
    }
    if (!text || !text.startsWith("{")) return null;
    try {
      const parsed = JSON.parse(text) as { videoId?: unknown };
      return typeof parsed.videoId === "string" && parsed.videoId.length > 0
        ? parsed.videoId
        : null;
    } catch {
      return null;
    }
  }

  function handleApiPayload(
    json: unknown,
    requestVideoId: string | null,
    apiUrl = ""
  ): void {
    const info = extractChannelInfo(json);
    const payloadVideoId = info.videoId ?? requestVideoId;
    if (!info.channelId && !info.handle && !info.isLive) return;

    if (payloadVideoId) {
      cacheVideoChannel(payloadVideoId, info.channelId, info.handle, info.isLive);
    }

    const currentUrl = location.href;
    const currentVideoId = extractVideoIdFromUrl(currentUrl);
    if (currentVideoId) {
      // Never apply /browse responses (feeds/sidebars/channel previews) or payloads without
      // a matching videoId onto an active /watch, /shorts, /live, or /embed page.
      if (apiUrl.includes("/youtubei/v1/browse") || payloadVideoId !== currentVideoId) {
        return;
      }
    }

    if (info.channelId) {
      clearPollTimers();
      disconnectDomObserver();
    }
    postInfo(
      "api",
      currentUrl,
      currentVideoId ?? payloadVideoId,
      info.channelId,
      info.handle,
      false,
      info.isLive
    );
  }

  function isWatchedApiUrl(urlStr: string): boolean {
    return (
      urlStr.includes("/youtubei/v1/player") ||
      urlStr.includes("/youtubei/v1/next") ||
      urlStr.includes("/youtubei/v1/browse") ||
      urlStr.includes("/youtubei/v1/reel/")
    );
  }

  // Wrap window.fetch cleanly (non-blocking clone)
  if (typeof window.fetch === "function") {
    const origFetch = window.fetch.bind(window);
    window.fetch = async function (
      input: RequestInfo | URL,
      init?: RequestInit
    ): Promise<Response> {
      const urlStr =
        typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      const watched = isWatchedApiUrl(urlStr);
      let reqVideoIdPromise: Promise<string | null> | null = null;
      const initReqVideoId = extractVideoIdFromBody(init?.body);
      if (
        watched &&
        !initReqVideoId &&
        typeof Request !== "undefined" &&
        input instanceof Request
      ) {
        try {
          reqVideoIdPromise = input
            .clone()
            .text()
            .then((txt) => extractVideoIdFromBody(txt))
            .catch(() => null);
        } catch {
          reqVideoIdPromise = null;
        }
      }
      const resp = await origFetch(input, init);
      if (watched) {
        try {
          const clone = resp.clone();
          clone
            .json()
            .then(async (json) => {
              const reqVideoId = initReqVideoId ?? (reqVideoIdPromise ? await reqVideoIdPromise : null);
              handleApiPayload(json, reqVideoId, urlStr);
            })
            .catch(() => {});
        } catch {
          // Ignore clone errors
        }
      }
      return resp;
    };
  }

  // Wrap XMLHttpRequest cleanly
  if (typeof XMLHttpRequest !== "undefined") {
    const origOpen = XMLHttpRequest.prototype.open;
    const origSend = XMLHttpRequest.prototype.send;
    XMLHttpRequest.prototype.open = function (
      method: string,
      url: string | URL,
      async?: boolean,
      username?: string | null,
      password?: string | null
    ) {
      (this as XMLHttpRequest & { __deadboltUrl?: string }).__deadboltUrl = String(url);
      return origOpen.call(
        this,
        method,
        url,
        async ?? true,
        username ?? null,
        password ?? null
      );
    };
    XMLHttpRequest.prototype.send = function (
      body?: Document | XMLHttpRequestBodyInit | null
    ) {
      const urlStr = (this as XMLHttpRequest & { __deadboltUrl?: string }).__deadboltUrl ?? "";
      if (isWatchedApiUrl(urlStr)) {
        const reqVideoId = extractVideoIdFromBody(body);
        this.addEventListener("load", () => {
          try {
            if (this.responseType === "json" && this.response && typeof this.response === "object") {
              handleApiPayload(this.response, reqVideoId, urlStr);
            } else if (
              (this.responseType === "" || this.responseType === "text") &&
              typeof this.responseText === "string" &&
              this.responseText.startsWith("{")
            ) {
              handleApiPayload(JSON.parse(this.responseText), reqVideoId, urlStr);
            }
          } catch {
            // Ignore parse errors
          }
        });
      }
      return origSend.call(this, body);
    };
  }

  // Wrap history.pushState / replaceState & popstate so URL/videoId changes always re-emit
  if (typeof history !== "undefined") {
    const origPushState = history.pushState.bind(history);
    const origReplaceState = history.replaceState.bind(history);
    history.pushState = function (...args: Parameters<History["pushState"]>) {
      const res = origPushState(...args);
      onUrlOrVideoChange("url-change");
      return res;
    };
    history.replaceState = function (...args: Parameters<History["replaceState"]>) {
      const res = origReplaceState(...args);
      onUrlOrVideoChange("url-change");
      return res;
    };
  }
  window.addEventListener("popstate", () => {
    onUrlOrVideoChange("url-change");
  });

  // YouTube SPA navigation events
  window.addEventListener("yt-navigate-start", (ev) => {
    hasSpaNavigated = true;
    awaitingSpaFinish = true;
    clearPollTimers();
    const detail = (ev as CustomEvent).detail as { url?: unknown; endpoint?: { watchEndpoint?: { videoId?: unknown } } } | undefined;
    let navUrl = location.href;
    if (typeof detail?.url === "string" && detail.url.length > 0) {
      try {
        navUrl = new URL(detail.url, location.origin).href;
      } catch {
        navUrl = location.href;
      }
    }
    const navVideoId =
      extractVideoIdFromUrl(navUrl) ??
      (typeof detail?.endpoint?.watchEndpoint?.videoId === "string"
        ? detail.endpoint.watchEndpoint.videoId
        : null);
    lastUrl = navUrl;
    lastVideoId = navVideoId;
    postInfo("navigate-start", navUrl, navVideoId, null, null, true);
  });

  window.addEventListener("yt-page-data-updated", (ev) => {
    hasSpaNavigated = true;
    awaitingSpaFinish = false;
    lastUrl = location.href;
    lastVideoId = extractVideoIdFromUrl(location.href);
    resolveAllSources("page-data", (ev as CustomEvent).detail, true);
    scheduleFollowUpPolls();
  });

  window.addEventListener("yt-navigate-finish", (ev) => {
    hasSpaNavigated = true;
    awaitingSpaFinish = false;
    lastUrl = location.href;
    lastVideoId = extractVideoIdFromUrl(location.href);
    resolveAllSources("navigate-finish", (ev as CustomEvent).detail, true);
    scheduleFollowUpPolls();
  });

  function forceResolveAndRepoll(event: DeadboltChannelMsg["event"] = "dom-poll"): void {
    const resolved = resolveAllSources(event, undefined, true);
    if (!resolved.channelId) {
      scheduleFollowUpPolls();
    }
  }

  window.addEventListener("message", (ev) => {
    if (
      ev.source === window &&
      ev.data &&
      ev.data.source === "deadbolt-isolated" &&
      ev.data.event === "request-resolve"
    ) {
      forceResolveAndRepoll("dom-poll");
    }
  });

  window.addEventListener("pageshow", () => {
    forceResolveAndRepoll("dom-poll");
  });

  window.addEventListener("load", () => {
    forceResolveAndRepoll("dom-poll");
  });

  if (typeof document !== "undefined") {
    document.addEventListener("DOMContentLoaded", () => {
      forceResolveAndRepoll("dom-poll");
    });
    document.addEventListener("prerenderingchange", () => {
      forceResolveAndRepoll("dom-poll");
    });
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState !== "hidden") {
        forceResolveAndRepoll("dom-poll");
      }
    });
  }

  // Immediately inspect already-populated globals/player/DOM
  const initResolved = resolveAllSources("init", undefined, true);
  if (!initResolved.channelId) {
    scheduleFollowUpPolls();
  }
})();
