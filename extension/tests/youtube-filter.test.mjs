import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

import { computePongHmac } from "../src/shared/hmac.ts";
import { FAIL_CLOSED_TIMEOUT_MS, FailClosedGuard } from "../src/shared/fallback.ts";
import {
  classifyYoutubeUrl,
  evaluateWebsiteAccess,
  evaluateYoutubeAccess,
  hostMatchesDomain,
  isPipBlockActive,
  isRestrictedSettingsUrl,
  normalizeDomain,
} from "../src/shared/rules.ts";
import {
  extractChannelInfo,
  extractFromNavigateDetail,
  extractVideoIdFromPayload,
  extractVideoIdFromUrl,
  isSameMediaTarget,
} from "../src/shared/yt-extractor.ts";
import {
  buildRestoreUrl,
  extractSafeRestoreUrlFromBlocked,
  isSafeHttpUrl,
} from "../src/shared/restore.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const distDir = path.resolve(__dirname, "..", "dist");

test("manifest.json validation across chromium-mv3, chromium-mv2, and gecko-mv2", () => {
  const mv3 = JSON.parse(
    fs.readFileSync(path.join(distDir, "chromium-mv3", "manifest.json"), "utf8")
  );
  assert.equal(mv3.manifest_version, 3);
  assert.ok(mv3.permissions.includes("alarms"));
  assert.equal(mv3.background.service_worker, "background.js");
  assert.ok(mv3.key && mv3.key.length > 100);
  assert.equal(mv3.content_scripts[0].world, "MAIN");
  assert.equal(mv3.content_scripts[0].all_frames, true);
  assert.equal(mv3.content_scripts[1].world, "ISOLATED");
  assert.equal(mv3.content_scripts[1].run_at, "document_start");

  const mv2 = JSON.parse(
    fs.readFileSync(path.join(distDir, "chromium-mv2", "manifest.json"), "utf8")
  );
  assert.equal(mv2.manifest_version, 2);
  assert.equal(mv2.key, mv3.key);
  assert.equal(mv2.background.persistent, true);
  assert.ok(mv2.web_accessible_resources.includes("yt-main.js"));

  const gecko = JSON.parse(
    fs.readFileSync(path.join(distDir, "gecko-mv2", "manifest.json"), "utf8")
  );
  assert.equal(gecko.manifest_version, 2);
  assert.equal(gecko.browser_specific_settings.gecko.id, "deadbolt@deadbolt.invalid");
  assert.equal(gecko.browser_specific_settings.gecko.strict_min_version, "128.0");
  assert.deepEqual(gecko.browser_specific_settings.gecko.data_collection_permissions, {
    required: ["none"],
  });
  assert.equal(gecko.content_scripts[0].world, "MAIN");
  assert.ok(gecko.content_scripts[0].js.includes("yt-main.js"));
  assert.equal(gecko.content_scripts[0].run_at, "document_start");
  assert.equal(gecko.background.persistent, true);
  assert.ok(gecko.web_accessible_resources.includes("yt-main.js"));

  for (const target of ["chromium-mv3", "chromium-mv2", "gecko-mv2"]) {
    for (const file of [
      "background.js",
      "yt-main.js",
      "yt-isolated.js",
      "site-main.js",
      "site-isolated.js",
      "blocked.html",
      "blocked.js",
    ]) {
      const fullPath = path.join(distDir, target, file);
      assert.ok(fs.existsSync(fullPath), `missing ${target}/${file}`);
      if (file.endsWith(".js")) {
        const contents = fs.readFileSync(fullPath, "utf8");
        assert.ok(!/\binnerHTML\b/.test(contents), `${target}/${file} must not contain innerHTML`);
      }
    }
  }
});

const ALLOWLIST_RULE = {
  mode: "allowlist",
  channel_ids: ["UC_allowed_channel_123456"],
  handles: ["@allowedchan"],
  block_home_feed: true,
  block_shorts: true,
  block_search: true,
  block_embeds: true,
};

const BLOCKLIST_RULE = {
  mode: "blocklist",
  channel_ids: ["UC_blocked_channel_123456"],
  handles: ["@blockedchan"],
  block_home_feed: false,
  block_shorts: false,
  block_search: false,
  block_embeds: false,
};

test("YouTube allowlist filtering across /watch, /shorts, /live, /@handle, /channel/UC..., and embeds", () => {
  // Home feed & search blocked
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, { url: "https://www.youtube.com/" }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, { url: "https://www.youtube.com/results?search_query=rust" }).action,
    "block"
  );

  // /watch allowed only for canonical UC... ID
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/watch?v=abc",
      channelId: "UC_allowed_channel_123456",
    }).action,
    "allow"
  );
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/watch?v=abc",
      channelId: "UC_other_channel_999999",
    }).action,
    "block"
  );

  // Unresolved /watch or /live returns pending (triggers 2s fail-closed timer)
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/watch?v=abc",
      channelId: null,
    }).action,
    "pending"
  );
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/live/xyz123",
      channelId: null,
    }).action,
    "pending"
  );

  // /shorts blocked when block_shorts is true
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/shorts/s123",
      channelId: "UC_allowed_channel_123456",
    }).action,
    "block"
  );

  // /channel/UC... matches directly from URL
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/channel/UC_allowed_channel_123456/videos",
    }).action,
    "allow"
  );

  // /@handle resolves via handleToChannelId cache
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/@allowedchan",
      handleToChannelId: { "@allowedchan": "UC_allowed_channel_123456" },
    }).action,
    "allow"
  );

  // youtube-nocookie.com/embed/* blocked when block_embeds is true
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
      channelId: "UC_allowed_channel_123456",
    }).action,
    "block"
  );
});

test("YouTube blocklist filtering across /watch, /shorts, /live, /@handle, /channel/UC..., and embeds", () => {
  assert.equal(
    evaluateYoutubeAccess(BLOCKLIST_RULE, {
      url: "https://www.youtube.com/watch?v=1",
      channelId: "UC_blocked_channel_123456",
    }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(BLOCKLIST_RULE, {
      url: "https://www.youtube.com/shorts/s1",
      channelId: "UC_clean_channel_123456",
    }).action,
    "allow"
  );
  assert.equal(
    evaluateYoutubeAccess(BLOCKLIST_RULE, {
      url: "https://www.youtube.com/live/l1",
      channelId: "UC_blocked_channel_123456",
    }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(BLOCKLIST_RULE, {
      url: "https://www.youtube.com/@blockedchan",
    }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(BLOCKLIST_RULE, {
      url: "https://www.youtube-nocookie.com/embed/vid1",
      channelId: "UC_blocked_channel_123456",
    }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(BLOCKLIST_RULE, {
      url: "https://www.youtube-nocookie.com/embed/vid1",
      channelId: "UC_clean_channel_123456",
    }).action,
    "allow"
  );

  assert.equal(
    classifyYoutubeUrl("https://www.youtube-nocookie.com/embed/abc").isEmbed,
    true
  );
  assert.equal(isRestrictedSettingsUrl("chrome://extensions"), true);
  assert.equal(isRestrictedSettingsUrl("about:config"), true);
});

test("WebCrypto HMAC-SHA256 matches Node crypto HMAC", async () => {
  const secretHex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  const nonce = "a1b2c3d4e5f60718";
  const extId = "deadbolt@deadbolt.invalid";

  const actual = await computePongHmac(secretHex, nonce, extId);
  const expected = crypto
    .createHmac("sha256", Buffer.from(secretHex, "hex"))
    .update(nonce + extId)
    .digest("hex");

  assert.equal(actual, expected);

  // Shared cross-language test vector matching crates/shared/src/hmac_auth.rs
  const vecActual = await computePongHmac(
    "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
    "deadbeefcafebabe",
    "deadbolt@deadbolt.invalid"
  );
  assert.equal(
    vecActual,
    "f54f5591a7af3d30126088002e934a1667ad2073b9af5ff7b26223f156f26d66"
  );
});

test("2-second fail-closed fallback blocks /watch, /shorts, and /live when UC... never resolves", () => {
  for (const url of [
    "https://www.youtube.com/watch?v=unresolved1",
    "https://www.youtube.com/shorts/unresolved2",
    "https://www.youtube.com/live/unresolved3",
  ]) {
    let scheduledMs = null;
    let scheduledCb = null;
    let pendingCount = 0;
    let allowedCount = 0;
    let blockedReason = null;

    const guard = new FailClosedGuard({
      timerHost: {
        setTimeout(cb, ms) {
          scheduledCb = cb;
          scheduledMs = ms;
          return 1;
        },
        clearTimeout() {},
      },
      onPending: () => {
        pendingCount += 1;
      },
      onAllow: () => {
        allowedCount += 1;
      },
      onBlock: (reason) => {
        blockedReason = reason;
      },
    });

    const rule = {
      ...ALLOWLIST_RULE,
      block_shorts: false, // test /shorts fallback when shorts aren't blanket-blocked
    };

    guard.evaluate(rule, { url, channelId: null });
    assert.equal(pendingCount, 1);
    assert.equal(allowedCount, 0);
    assert.equal(blockedReason, null);
    assert.equal(scheduledMs, FAIL_CLOSED_TIMEOUT_MS);

    // Fire the 2-second timeout with still-unresolved UC... channel ID
    scheduledCb();
    assert.match(blockedReason, /Timed out \(2s\)/);
  }
});

test("SPA extractor handles yt-navigate-finish/yt-page-data-updated payloads and rejects stale videoId", () => {
  const fromPlayerResp = extractFromNavigateDetail(
    {
      response: {
        playerResponse: {
          videoDetails: {
            videoId: "vidNew",
            channelId: "UC_allowed_channel_123456",
          },
        },
      },
    },
    "vidNew"
  );
  assert.equal(fromPlayerResp.channelId, "UC_allowed_channel_123456");
  assert.equal(fromPlayerResp.videoId, "vidNew");

  const fromNextContents = extractFromNavigateDetail(
    {
      response: {
        response: {
          currentVideoEndpoint: { watchEndpoint: { videoId: "vidNext" } },
          contents: {
            twoColumnWatchNextResults: {
              results: {
                results: {
                  contents: [
                    {
                      videoSecondaryInfoRenderer: {
                        owner: {
                          videoOwnerRenderer: {
                            navigationEndpoint: {
                              browseEndpoint: {
                                browseId: "UC_allowed_channel_123456",
                                canonicalBaseUrl: "/@allowedchan",
                              },
                            },
                          },
                        },
                      },
                    },
                  ],
                },
              },
            },
          },
        },
      },
    },
    "vidNext"
  );
  assert.equal(fromNextContents.channelId, "UC_allowed_channel_123456");
  assert.equal(fromNextContents.handle, "@allowedchan");

  const fromEndpoint = extractFromNavigateDetail(
    {
      endpoint: {
        browseEndpoint: {
          browseId: "UC_allowed_channel_123456",
          canonicalBaseUrl: "/@allowedchan",
        },
      },
    },
    null
  );
  assert.equal(fromEndpoint.channelId, "UC_allowed_channel_123456");
  assert.equal(fromEndpoint.handle, "@allowedchan");

  // Stale playerResponse for an old videoId must be rejected when expecting vidNew
  const stale = extractFromNavigateDetail(
    {
      response: {
        playerResponse: {
          videoDetails: {
            videoId: "vidOld",
            channelId: "UC_other_channel_999999",
          },
        },
      },
    },
    "vidNew"
  );
  assert.equal(stale.channelId, null);
  assert.equal(extractVideoIdFromUrl("https://www.youtube.com/watch?v=abc123&t=5s"), "abc123");
});

test("SPA navigation from allowlisted /@handle channel page to /watch?v=... stays allowed (and blocked video uses location.replace)", async () => {
  const ytMainCode = fs.readFileSync(path.join(distDir, "chromium-mv2", "yt-main.js"), "utf8");
  const ytIsoCode = fs.readFileSync(path.join(distDir, "chromium-mv2", "yt-isolated.js"), "utf8");

  const listeners = new Map();
  const docListeners = new Map();
  const addListener = (map, type, fn) => {
    if (!map.has(type)) map.set(type, []);
    map.get(type).push(fn);
  };
  const dispatch = (map, type, eventObj) => {
    for (const fn of map.get(type) ?? []) {
      fn(eventObj);
    }
  };

  class MockElement {
    constructor(tag) {
      this.tagName = tag.toUpperCase();
      this.attrs = new Map();
      this.children = [];
      this.id = "";
      this.textContent = "";
      this.src = "";
      this.async = true;
      this.paused = false;
      this.muted = false;
    }
    setAttribute(k, v) {
      this.attrs.set(k, String(v));
    }
    getAttribute(k) {
      return this.attrs.get(k) ?? null;
    }
    removeAttribute(k) {
      this.attrs.delete(k);
    }
    hasAttribute(k) {
      return this.attrs.has(k);
    }
    appendChild(child) {
      this.children.push(child);
      if (child.id) elementsById.set(child.id, child);
      return child;
    }
    prepend(child) {
      this.children.unshift(child);
      if (child.id) elementsById.set(child.id, child);
      if (child.tagName === "SCRIPT" && child.src.endsWith("yt-main.js")) {
        injectedScripts.push(child);
      }
      return child;
    }
    remove() {}
    addEventListener() {}
    pause() {
      this.paused = true;
    }
    load() {}
  }

  class MockHTMLVideoElement extends MockElement {
    constructor() {
      super("video");
    }
  }

  const elementsById = new Map();
  const injectedScripts = [];
  const replaceCalls = [];
  const storageState = {
    activeRule: {
      locked: true,
      locked_until_utc: "2026-12-09T00:00:00Z",
      remaining_monotonic_secs: 3600,
      blocked_exes: [],
      blocked_window_titles: [],
      youtube: ALLOWLIST_RULE,
    },
    handleToChannelId: {},
  };

  const docEl = new MockElement("html");
  let headEl = null; // Initially null at document_start to exercise MV2 injection retry

  const locationObj = {
    href: "https://www.youtube.com/@allowedchan",
    origin: "https://www.youtube.com",
    replace(url) {
      replaceCalls.push(url);
    },
  };

  const historyObj = {
    pushState(_state, _title, url) {
      locationObj.href = new URL(url, locationObj.origin).href;
    },
    replaceState(_state, _title, url) {
      locationObj.href = new URL(url, locationObj.origin).href;
    },
  };

  const timers = [];
  const docObj = {
    get head() {
      return headEl;
    },
    get documentElement() {
      return headEl ? docEl : null;
    },
    createElement(tag) {
      return new MockElement(tag);
    },
    getElementById(id) {
      return elementsById.get(id) ?? null;
    },
    querySelector() {
      return null;
    },
    querySelectorAll() {
      return [];
    },
    addEventListener(type, fn) {
      addListener(docListeners, type, fn);
    },
  };

  let fetchResponder = async () => ({
    clone() {
      return {
        async json() {
          return {};
        },
      };
    },
  });

  let vmCtx = null;
  const sandbox = {
    URL,
    CustomEvent: class CustomEvent {
      constructor(type, init) {
        this.type = type;
        this.detail = init?.detail;
      }
    },
    HTMLVideoElement: MockHTMLVideoElement,
    location: locationObj,
    history: historyObj,
    document: docObj,
    fetch: (input, init) => fetchResponder(input, init),
    setTimeout(fn, ms) {
      const entry = { id: timers.length + 1, fn, ms, cleared: false };
      timers.push(entry);
      return entry.id;
    },
    clearTimeout(id) {
      const entry = timers.find((t) => t.id === id);
      if (entry) entry.cleared = true;
    },
    addEventListener(type, fn) {
      addListener(listeners, type, fn);
    },
    postMessage(data) {
      dispatch(listeners, "message", { source: vmCtx, data });
    },
    chrome: {
      runtime: {
        getManifest: () => ({ manifest_version: 2 }),
        getURL: (p) => `chrome-extension://plmkcidmcagfgedhbmibhfkfhmajdgfl/${p}`,
      },
      storage: {
        local: {
          get(keys, cb) {
            const out = {};
            for (const k of keys) out[k] = storageState[k];
            cb(out);
          },
          set(items, cb) {
            Object.assign(storageState, items);
            if (cb) cb();
          },
        },
        onChanged: {
          addListener() {},
        },
      },
    },
  };
  sandbox.window = sandbox;
  sandbox.self = sandbox;
  sandbox.top = sandbox;

  const ctx = vm.createContext(sandbox);
  vmCtx = vm.runInContext("window", ctx);
  vm.runInContext(ytIsoCode, ctx);

  // Before head/documentElement exists, MV2 retry timer should be queued and message listener ready
  assert.equal(injectedScripts.length, 0);
  assert.ok((listeners.get("message") ?? []).length >= 1);

  // Now head & documentElement become ready; run retry timer to inject yt-main.js
  headEl = new MockElement("head");
  for (const t of timers.filter((x) => !x.cleared && x.ms === 10)) {
    t.cleared = true;
    t.fn();
  }
  assert.equal(injectedScripts.length, 1);

  // Populate initial channel page global and execute injected yt-main.js
  sandbox.ytInitialData = {
    metadata: {
      channelMetadataRenderer: {
        externalId: "UC_allowed_channel_123456",
        vanityChannelUrl: "https://www.youtube.com/@allowedchan",
      },
    },
  };
  vm.runInContext(ytMainCode, ctx);
  await new Promise((r) => setTimeout(r, 10));

  // Channel page allowed -> data-deadbolt-pending removed & handle cached
  assert.equal(docEl.getAttribute("data-deadbolt-pending"), null);
  assert.equal(storageState.handleToChannelId["@allowedchan"], "UC_allowed_channel_123456");
  assert.equal(replaceCalls.length, 0);

  // Simulate SPA navigation from /@allowedchan to /watch?v=vidAllowed1 (same channel)
  // Also leave stale ytInitialPlayerResponse for another channel to verify stale videoId rejection
  sandbox.ytInitialPlayerResponse = {
    videoDetails: {
      videoId: "staleOldVid",
      channelId: "UC_other_channel_999999",
    },
  };

  dispatch(listeners, "yt-navigate-start", {
    detail: { url: "/watch?v=vidAllowed1" },
  });
  assert.equal(docEl.getAttribute("data-deadbolt-pending"), "1");

  // While pending, a <video> attempting to play is muted and paused via captured play listener
  const vidEl = new MockHTMLVideoElement();
  dispatch(docListeners, "play", { target: vidEl });
  assert.equal(vidEl.paused, true);
  assert.equal(vidEl.muted, true);

  historyObj.pushState({}, "", "/watch?v=vidAllowed1");
  dispatch(listeners, "yt-navigate-finish", {
    detail: {
      response: {
        playerResponse: {
          videoDetails: {
            videoId: "vidAllowed1",
            channelId: "UC_allowed_channel_123456",
          },
        },
      },
    },
  });

  // Allowlisted video must NOT be blocked and pending attribute must clear
  assert.equal(replaceCalls.length, 0);
  assert.equal(docEl.getAttribute("data-deadbolt-pending"), null);

  // Now navigate to a non-allowlisted video and resolve via wrapped fetch(/youtubei/v1/player)
  fetchResponder = async () => ({
    clone() {
      return {
        async json() {
          return {
            videoDetails: {
              videoId: "vidBlocked2",
              channelId: "UC_other_channel_999999",
            },
          };
        },
      };
    },
  });

  dispatch(listeners, "yt-navigate-start", {
    detail: { url: "/watch?v=vidBlocked2" },
  });
  historyObj.pushState({}, "", "/watch?v=vidBlocked2");
  await sandbox.fetch("https://www.youtube.com/youtubei/v1/player", {
    method: "POST",
    body: JSON.stringify({ videoId: "vidBlocked2" }),
  });
  await new Promise((r) => setTimeout(r, 10));

  assert.equal(replaceCalls.length, 1);
  assert.match(replaceCalls[0], /blocked\.html\?reason=/);
});

test("buildRestoreUrl captures video timestamp and validates safe http/https restore URLs", () => {
  // /watch with currentTime >= 1 sets t=<floor>s
  assert.equal(
    buildRestoreUrl("https://www.youtube.com/watch?v=abc123", 125.9),
    "https://www.youtube.com/watch?v=abc123&t=125s"
  );

  // /watch with existing t= and currentTime = 0 preserves original URL and t= as-is
  assert.equal(
    buildRestoreUrl("https://www.youtube.com/watch?v=abc123&t=42s", 0),
    "https://www.youtube.com/watch?v=abc123&t=42s"
  );
  assert.equal(
    buildRestoreUrl("https://www.youtube.com/watch?v=abc123&t=42s"),
    "https://www.youtube.com/watch?v=abc123&t=42s"
  );

  // /live with currentTime >= 1 sets t=<floor>s
  assert.equal(
    buildRestoreUrl("https://www.youtube.com/live/stream99", 61.2),
    "https://www.youtube.com/live/stream99?t=61s"
  );

  // Non-video URLs (channel, home, search) remain unchanged even with currentTime
  assert.equal(
    buildRestoreUrl("https://www.youtube.com/@somechan", 30),
    "https://www.youtube.com/@somechan"
  );
  assert.equal(
    buildRestoreUrl("https://www.youtube.com/results?search_query=rust", 30),
    "https://www.youtube.com/results?search_query=rust"
  );

  // Strict http:/https: protocol validation rejects javascript: and file: URLs
  assert.equal(isSafeHttpUrl("https://www.youtube.com/watch?v=abc123&t=125s"), true);
  assert.equal(isSafeHttpUrl("http://localhost:8080/test"), true);
  assert.equal(isSafeHttpUrl("javascript:alert(1)"), false);
  assert.equal(isSafeHttpUrl("file:///C:/Windows/System32/cmd.exe"), false);

  assert.equal(
    extractSafeRestoreUrlFromBlocked(
      "chrome-extension://id/blocked.html?reason=x&url=" +
        encodeURIComponent("https://www.youtube.com/watch?v=abc123&t=125s")
    ),
    "https://www.youtube.com/watch?v=abc123&t=125s"
  );
  assert.equal(
    extractSafeRestoreUrlFromBlocked(
      "chrome-extension://id/blocked.html?reason=x&url=" +
        encodeURIComponent("javascript:alert(1)")
    ),
    null
  );
  assert.equal(
    extractSafeRestoreUrlFromBlocked(
      "chrome-extension://id/blocked.html?reason=x&url=" +
        encodeURIComponent("file:///etc/passwd")
    ),
    null
  );
});

test("block_live flag blocks /live independently even when channel is allowlisted", () => {
  const ruleWithLiveBlocked = {
    ...ALLOWLIST_RULE,
    block_live: true,
  };
  assert.equal(
    evaluateYoutubeAccess(ruleWithLiveBlocked, {
      url: "https://www.youtube.com/live/stream123",
      channelId: "UC_allowed_channel_123456",
    }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(ruleWithLiveBlocked, {
      url: "https://www.youtube.com/watch?v=vid123",
      channelId: "UC_allowed_channel_123456",
    }).action,
    "allow"
  );
});

test("Website allowlist/blocklist filtering and domain normalization", () => {
  assert.equal(normalizeDomain("https://www.Reddit.com/r/rust"), "reddit.com");
  assert.equal(normalizeDomain("*.x.com"), "x.com");
  assert.equal(hostMatchesDomain("old.reddit.com", "reddit.com"), true);
  assert.equal(hostMatchesDomain("notreddit.com", "reddit.com"), false);

  const blocklist = {
    mode: "blocklist",
    domains: ["reddit.com", "x.com"],
  };
  assert.equal(
    evaluateWebsiteAccess(blocklist, "https://old.reddit.com/r/rust").action,
    "block"
  );
  assert.equal(
    evaluateWebsiteAccess(blocklist, "https://docs.rs/").action,
    "allow"
  );

  const allowlist = {
    mode: "allowlist",
    domains: ["wikipedia.org", "github.com"],
  };
  assert.equal(
    evaluateWebsiteAccess(allowlist, "https://en.wikipedia.org/wiki/Rust").action,
    "allow"
  );
  assert.equal(
    evaluateWebsiteAccess(allowlist, "https://twitch.tv/").action,
    "block"
  );
  // Extension/internal URLs are not blocked as websites
  assert.equal(
    evaluateWebsiteAccess(allowlist, "chrome-extension://abc/blocked.html").action,
    "allow"
  );

  assert.equal(
    isPipBlockActive({
      locked: true,
      blocked_exes: [],
      blocked_window_titles: [],
      block_pip: true,
    }),
    true
  );
  assert.equal(
    isPipBlockActive({
      locked: false,
      blocked_exes: [],
      blocked_window_titles: [],
      block_pip: true,
    }),
    false
  );
});

test("YouTube blocklist with empty channel_ids/handles allows /watch immediately and still blocks /shorts", () => {
  const shortsOnlyBlocklist = {
    mode: "blocklist",
    channel_ids: [],
    handles: [],
    block_home_feed: false,
    block_shorts: true,
    block_search: false,
    block_embeds: false,
  };

  assert.equal(
    evaluateYoutubeAccess(shortsOnlyBlocklist, {
      url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      channelId: null,
    }).action,
    "allow"
  );

  assert.equal(
    evaluateYoutubeAccess(shortsOnlyBlocklist, {
      url: "https://www.youtube.com/shorts/abc123",
      channelId: null,
    }).action,
    "block"
  );

  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, {
      url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      channelId: null,
    }).action,
    "pending"
  );
});

test("FailClosedGuard defers 2-second timeout while tab is hidden (MMB background tab) and starts when visible", () => {
  let hidden = true;
  let scheduledCb = null;
  let clearedCount = 0;
  let pendingCount = 0;
  let blockedReason = null;

  const guard = new FailClosedGuard({
    isHidden: () => hidden,
    timerHost: {
      setTimeout(cb) {
        scheduledCb = cb;
        return 42;
      },
      clearTimeout() {
        clearedCount += 1;
        scheduledCb = null;
      },
    },
    onPending: () => {
      pendingCount += 1;
    },
    onAllow: () => {},
    onBlock: (reason) => {
      blockedReason = reason;
    },
  });

  const ctx = { url: "https://www.youtube.com/watch?v=bgTab123", channelId: null };
  guard.evaluate(ALLOWLIST_RULE, ctx);
  assert.equal(pendingCount, 1);
  assert.equal(scheduledCb, null);
  assert.equal(blockedReason, null);

  // Tab becomes visible -> 2s timer starts
  hidden = false;
  guard.evaluate(ALLOWLIST_RULE, ctx);
  assert.equal(typeof scheduledCb, "function");

  // Tab hidden again before timeout -> timer cleared/paused
  hidden = true;
  guard.evaluate(ALLOWLIST_RULE, ctx);
  assert.equal(clearedCount, 1);
  assert.equal(scheduledCb, null);
});

test("Website normalization handles IDN, IPv6, user:pass@, IP literal matching, view-source/blob/filesystem, and expanded admin URLs", () => {
  assert.equal(normalizeDomain("bücher.example"), "xn--bcher-kva.example");
  assert.equal(
    normalizeDomain("https://alice:secret@www.münchen.de:8443/path?x=1"),
    "xn--mnchen-3ya.de"
  );
  assert.equal(normalizeDomain("[::1]:8080/admin"), "[::1]");
  assert.equal(normalizeDomain("::1"), "[::1]");
  assert.equal(normalizeDomain("https://user:pass@reddit.com:443/r/rust"), "reddit.com");

  // IP literals must not match subdomains via endsWith("." + d)
  assert.equal(hostMatchesDomain("127.0.0.1", "127.0.0.1"), true);
  assert.equal(hostMatchesDomain("evil.127.0.0.1", "127.0.0.1"), false);
  assert.equal(hostMatchesDomain("[::1]", "[::1]"), true);
  assert.equal(hostMatchesDomain("evil.[::1]", "[::1]"), false);

  const blocklist = { mode: "blocklist", domains: ["reddit.com"] };
  assert.equal(
    evaluateWebsiteAccess(blocklist, "view-source:https://reddit.com/r/rust").action,
    "block"
  );
  assert.equal(
    evaluateWebsiteAccess(blocklist, "blob:https://reddit.com/550e8400-e29b-41d4-a716-446655440000")
      .action,
    "block"
  );
  assert.equal(
    evaluateWebsiteAccess(blocklist, "filesystem:https://reddit.com/temporary/file.txt").action,
    "block"
  );

  const allowlist = { mode: "allowlist", domains: ["docs.rs"] };
  assert.equal(
    evaluateWebsiteAccess(allowlist, "blob:https://docs.rs/550e8400-e29b-41d4-a716-446655440000")
      .action,
    "allow"
  );
  assert.equal(
    evaluateWebsiteAccess(allowlist, "data:text/html,<h1>bypass</h1>").action,
    "block"
  );
  assert.equal(
    evaluateWebsiteAccess(allowlist, "blob:null/550e8400-e29b-41d4-a716-446655440000").action,
    "block"
  );
  assert.equal(
    evaluateWebsiteAccess(allowlist, "filesystem:null/temporary/file.txt").action,
    "block"
  );

  for (const adminUrl of [
    "about:debugging",
    "about:profiles",
    "about:policies",
    "chrome://inspect",
    "thorium://extensions",
    "vivaldi://policy",
    "opera://policy",
    "view-source:about:config",
  ]) {
    assert.equal(isRestrictedSettingsUrl(adminUrl), true, `expected ${adminUrl} to be restricted`);
  }
});

test("YouTube hardening: trailing dots, /c/ & /user/ classification, pageHeaderRenderer, isLive, and FailClosedGuard fresh context", () => {
  // Trailing dots in classifyYoutubeUrl and buildRestoreUrl
  assert.equal(
    classifyYoutubeUrl("https://www.youtube.com./embed/dQw4w9WgXcQ").isEmbed,
    true
  );
  assert.equal(
    buildRestoreUrl("https://www.youtube.com./watch?v=dQw4w9WgXcQ", 42),
    "https://www.youtube.com./watch?v=dQw4w9WgXcQ&t=42s"
  );

  // /c/<name> and /user/<name> require canonical UC... resolution instead of "other"
  assert.equal(classifyYoutubeUrl("https://www.youtube.com/c/SomeChannel").pageType, "channel");
  assert.equal(classifyYoutubeUrl("https://www.youtube.com/user/SomeUser").pageType, "channel");
  assert.equal(
    evaluateYoutubeAccess(ALLOWLIST_RULE, { url: "https://www.youtube.com/c/SomeChannel" }).action,
    "pending"
  );

  // pageHeaderRenderer extraction
  const fromPageHeader = extractChannelInfo({
    header: {
      pageHeaderRenderer: {
        content: {
          pageHeaderViewModel: {
            metadata: {
              contentMetadataViewModel: {
                metadataRows: [
                  { metadataParts: [{ text: { content: "@AllowedChan" } }] },
                ],
              },
            },
            title: {
              dynamicTextViewModel: {
                rendererContext: {
                  commandContext: {
                    onTap: {
                      innertubeCommand: {
                        browseEndpoint: {
                          browseId: "UC_allowed_channel_123456",
                          canonicalBaseUrl: "/@allowedchan",
                        },
                      },
                    },
                  },
                },
              },
            },
          },
        },
      },
    },
  });
  assert.equal(fromPageHeader.channelId, "UC_allowed_channel_123456");
  assert.equal(fromPageHeader.handle, "@allowedchan");

  // isLive extraction from videoDetails.isLive and microformat.liveBroadcastDetails.isLiveNow
  assert.equal(
    extractChannelInfo({ videoDetails: { videoId: "v1", isLive: true } }).isLive,
    true
  );
  assert.equal(
    extractChannelInfo({
      microformat: { playerMicroformatRenderer: { liveBroadcastDetails: { isLiveNow: true } } },
    }).isLive,
    true
  );

  // block_live blocks /watch with isLive=true, /@handle/live, and /channel/UC.../live
  const liveRule = { ...ALLOWLIST_RULE, block_live: true };
  assert.equal(
    evaluateYoutubeAccess(liveRule, {
      url: "https://www.youtube.com/watch?v=live123",
      channelId: "UC_allowed_channel_123456",
      isLive: true,
    }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(liveRule, {
      url: "https://www.youtube.com/@allowedchan/live",
      handleToChannelId: { "@allowedchan": "UC_allowed_channel_123456" },
    }).action,
    "block"
  );
  assert.equal(
    evaluateYoutubeAccess(liveRule, {
      url: "https://www.youtube.com/channel/UC_allowed_channel_123456/live",
    }).action,
    "block"
  );

  // FailClosedGuard 2s timeout evaluates freshest rule/ctx
  let scheduledCb = null;
  let blockedReason = null;
  const guard = new FailClosedGuard({
    isHidden: () => false,
    timerHost: {
      setTimeout(cb) {
        scheduledCb = cb;
        return 7;
      },
      clearTimeout() {
        scheduledCb = null;
      },
    },
    onPending: () => {},
    onAllow: () => {},
    onBlock: (reason) => {
      blockedReason = reason;
    },
  });

  const shortsAllowRule = { ...ALLOWLIST_RULE, block_shorts: false };
  guard.evaluate(shortsAllowRule, { url: "https://www.youtube.com/watch?v=abc", channelId: null });
  // Update context while timer is still pending
  guard.evaluate(shortsAllowRule, { url: "https://www.youtube.com/shorts/xyz", channelId: null });
  assert.equal(typeof scheduledCb, "function");
  scheduledCb();
  assert.match(blockedReason, /on shorts$/);
});

test("Cross-channel handle pollution regression: /browse without videoId, bare #channel-name, and split messages cannot block an unrelated /watch tab", async () => {
  const ytMainCode = fs.readFileSync(path.join(distDir, "chromium-mv2", "yt-main.js"), "utf8");
  const ytIsoCode = fs.readFileSync(path.join(distDir, "chromium-mv2", "yt-isolated.js"), "utf8");

  const listeners = new Map();
  const addListener = (map, type, fn) => {
    if (!map.has(type)) map.set(type, []);
    map.get(type).push(fn);
  };
  const dispatch = (map, type, eventObj) => {
    for (const fn of map.get(type) ?? []) {
      fn(eventObj);
    }
  };

  class MockElement {
    constructor(tag) {
      this.tagName = tag.toUpperCase();
      this.attrs = new Map();
      this.children = [];
      this.id = "";
      this.textContent = "";
      this.src = "";
      this.async = true;
    }
    setAttribute(k, v) { this.attrs.set(k, String(v)); }
    getAttribute(k) { return this.attrs.get(k) ?? null; }
    removeAttribute(k) { this.attrs.delete(k); }
    hasAttribute(k) { return this.attrs.has(k); }
    appendChild(child) {
      this.children.push(child);
      if (child.id) elementsById.set(child.id, child);
      return child;
    }
    prepend(child) {
      this.children.unshift(child);
      if (child.id) elementsById.set(child.id, child);
      return child;
    }
    remove() {}
    addEventListener() {}
  }

  const elementsById = new Map();
  const replaceCalls = [];
  const storageState = {
    activeRule: {
      locked: true,
      locked_until_utc: "2026-12-31T00:00:00Z",
      remaining_monotonic_secs: 3600,
      blocked_exes: [],
      blocked_window_titles: [],
      youtube: {
        mode: "blocklist",
        channel_ids: ["UC_blocked_channel_999999"],
        handles: ["@blockedsidebar"],
        block_home_feed: false,
        block_shorts: true,
        block_search: false,
        block_embeds: false,
      },
    },
    handleToChannelId: {},
  };

  const docEl = new MockElement("html");
  const headEl = new MockElement("head");
  const locationObj = {
    href: "https://www.youtube.com/watch?v=innocentVid1",
    origin: "https://www.youtube.com",
    replace(url) { replaceCalls.push(url); },
  };

  let fetchResponder = async () => ({
    clone() {
      return {
        async json() { return {}; },
      };
    },
  });

  const docObj = {
    head: headEl,
    documentElement: docEl,
    createElement(tag) { return new MockElement(tag); },
    getElementById(id) { return elementsById.get(id) ?? null; },
    querySelector(sel) {
      // Simulate sidebar recommendation card having bare #channel-name with a blocked @handle
      if (sel === '#channel-name a[href*="/@"]') {
        return { getAttribute: () => "/@blockedsidebar" };
      }
      return null;
    },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let vmCtx = null;
  const sandbox = {
    URL,
    HTMLVideoElement: class extends MockElement {},
    location: locationObj,
    history: { pushState() {}, replaceState() {} },
    document: docObj,
    fetch: (input, init) => fetchResponder(input, init),
    setTimeout() { return 1; },
    clearTimeout() {},
    addEventListener(type, fn) { addListener(listeners, type, fn); },
    postMessage(data) { dispatch(listeners, "message", { source: vmCtx, data }); },
    ytInitialPlayerResponse: {
      videoDetails: {
        videoId: "innocentVid1",
        channelId: "UC_innocent_channel_123456",
        author: "Innocent Channel",
      },
    },
    chrome: {
      runtime: {
        getManifest: () => ({ manifest_version: 2 }),
        getURL: (p) => `chrome-extension://test/${p}`,
      },
      storage: {
        local: {
          get(keys, cb) {
            const out = {};
            for (const k of keys) out[k] = storageState[k];
            cb(out);
          },
          set(items, cb) {
            Object.assign(storageState, items);
            if (cb) cb();
          },
        },
        onChanged: { addListener() {} },
      },
    },
  };
  sandbox.window = sandbox;
  sandbox.self = sandbox;
  sandbox.top = sandbox;

  const ctx = vm.createContext(sandbox);
  vmCtx = vm.runInContext("window", ctx);
  vm.runInContext(ytIsoCode, ctx);
  vm.runInContext(ytMainCode, ctx);
  await new Promise((r) => setTimeout(r, 10));

  // Innocent video must NOT be blocked by bare #channel-name sidebar handle
  assert.equal(replaceCalls.length, 0);
  assert.equal(docEl.getAttribute("data-deadbolt-pending"), null);
  assert.equal(storageState.handleToChannelId["@blockedsidebar"], undefined);

  // /youtubei/v1/browse payload carrying a blocked handle & channel without videoId must be ignored
  fetchResponder = async () => ({
    clone() {
      return {
        async json() {
          return {
            metadata: {
              channelMetadataRenderer: {
                externalId: "UC_blocked_channel_999999",
                vanityChannelUrl: "https://www.youtube.com/@blockedsidebar",
              },
            },
          };
        },
      };
    },
  });
  await sandbox.fetch("https://www.youtube.com/youtubei/v1/browse", {
    method: "POST",
    body: JSON.stringify({ browseId: "UC_blocked_channel_999999" }),
  });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(replaceCalls.length, 0);

  // /youtubei/v1/next payload with NO videoId must also be ignored on a /watch page
  await sandbox.fetch("https://www.youtube.com/youtubei/v1/next", {
    method: "POST",
    body: JSON.stringify({}),
  });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(replaceCalls.length, 0);

  // A separate message with handle only (channelId: null) must NOT poison handleToChannelId
  sandbox.postMessage({
    source: "deadbolt-main",
    event: "api",
    url: locationObj.href,
    videoId: "innocentVid1",
    channelId: null,
    handle: "@someotherhandle",
  });
  assert.equal(storageState.handleToChannelId["@someotherhandle"], undefined);
});

test("extractVideoIdFromPayload ignores autoplay next videoId and isSameMediaTarget handles query normalization", () => {
  const onlyAutoplay = {
    playerOverlays: {
      playerOverlayRenderer: {
        autoplay: {
          playerOverlayAutoplayRenderer: {
            videoId: "NEXT_VIDEO_ID_999",
          },
        },
      },
    },
  };
  assert.equal(extractVideoIdFromPayload(onlyAutoplay), null);

  assert.equal(
    isSameMediaTarget(
      "https://www.youtube.com/watch?v=abc123",
      "https://www.youtube.com/watch?v=abc123&pp=ygU&t=12s",
      "abc123",
      "abc123"
    ),
    true
  );
  assert.equal(
    isSameMediaTarget(
      "https://www.youtube.com/watch?v=abc123",
      "https://www.youtube.com/watch?v=xyz789",
      "abc123",
      "xyz789"
    ),
    false
  );
  assert.equal(
    isSameMediaTarget(
      "https://www.youtube.com/@chan?tab=videos",
      "https://www.youtube.com/@chan?view=0",
      null,
      null
    ),
    true
  );
});

test("FailClosedGuard refuses to block if tab is hidden when timer callback fires", () => {
  let hidden = false;
  let scheduledCb = null;
  let blockedReason = null;

  const guard = new FailClosedGuard({
    isHidden: () => hidden,
    timerHost: {
      setTimeout(cb) {
        scheduledCb = cb;
        return 11;
      },
      clearTimeout() {},
    },
    onPending: () => {},
    onAllow: () => {},
    onBlock: (reason) => {
      blockedReason = reason;
    },
  });

  guard.evaluate(ALLOWLIST_RULE, {
    url: "https://www.youtube.com/watch?v=raceVid1",
    channelId: null,
  });
  assert.equal(typeof scheduledCb, "function");

  // Simulate tab becoming hidden right before queued timeout fires
  hidden = true;
  scheduledCb();
  assert.equal(blockedReason, null);
});

test("Background-tab & MAIN-before-ISOLATED recovery: request-resolve, forceEmit on visibilitychange, cosmetic replaceState, and fetch(Request)", async () => {
  const ytMainCode = fs.readFileSync(path.join(distDir, "gecko-mv2", "yt-main.js"), "utf8");
  const ytIsoCode = fs.readFileSync(path.join(distDir, "gecko-mv2", "yt-isolated.js"), "utf8");
  const geckoManifest = JSON.parse(
    fs.readFileSync(path.join(distDir, "gecko-mv2", "manifest.json"), "utf8")
  );

  const listeners = new Map();
  const docListeners = new Map();
  const addListener = (map, type, fn) => {
    if (!map.has(type)) map.set(type, []);
    map.get(type).push(fn);
  };
  const dispatch = (map, type, eventObj) => {
    for (const fn of map.get(type) ?? []) {
      fn(eventObj);
    }
  };

  class MockElement {
    constructor(tag) {
      this.tagName = tag.toUpperCase();
      this.attrs = new Map();
      this.children = [];
      this.id = "";
      this.textContent = "";
      this.src = "";
      this.async = true;
    }
    setAttribute(k, v) { this.attrs.set(k, String(v)); }
    getAttribute(k) { return this.attrs.get(k) ?? null; }
    removeAttribute(k) { this.attrs.delete(k); }
    hasAttribute(k) { return this.attrs.has(k); }
    appendChild(child) {
      this.children.push(child);
      if (child.id) elementsById.set(child.id, child);
      return child;
    }
    prepend(child) {
      this.children.unshift(child);
      if (child.tagName === "SCRIPT") injectedScripts.push(child.src);
      return child;
    }
    remove() {}
    addEventListener() {}
  }

  const elementsById = new Map();
  const injectedScripts = [];
  const replaceCalls = [];
  const scheduledPolls = [];
  let nextTimerId = 1;
  const docEl = new MockElement("html");
  const headEl = new MockElement("head");
  const locationObj = {
    href: "https://www.youtube.com/watch?v=bgVid123",
    origin: "https://www.youtube.com",
    replace(url) { replaceCalls.push(url); },
  };
  const storageState = {
    activeRule: {
      locked: true,
      remaining_monotonic_secs: 3600,
      blocked_exes: [],
      blocked_window_titles: [],
      youtube: ALLOWLIST_RULE,
    },
    handleToChannelId: {},
  };

  const docObj = {
    head: headEl,
    documentElement: docEl,
    visibilityState: "hidden",
    createElement(tag) { return new MockElement(tag); },
    getElementById(id) { return elementsById.get(id) ?? null; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(type, fn) { addListener(docListeners, type, fn); },
  };

  let fetchResponder = async () => ({
    clone() { return { async json() { return {}; } }; },
  });

  let vmCtx = null;
  const sandbox = {
    URL,
    Request,
    ArrayBuffer,
    TextDecoder,
    HTMLVideoElement: class extends MockElement {},
    location: locationObj,
    history: {
      pushState() {},
      replaceState(_s, _t, url) {
        if (url) locationObj.href = new URL(String(url), locationObj.origin).href;
      },
    },
    document: docObj,
    fetch: (input, init) => fetchResponder(input, init),
    setTimeout(cb, ms) {
      const id = nextTimerId++;
      scheduledPolls.push({ id, cb, ms, cleared: false });
      return id;
    },
    clearTimeout(id) {
      const t = scheduledPolls.find((p) => p.id === id);
      if (t) t.cleared = true;
    },
    addEventListener(type, fn) { addListener(listeners, type, fn); },
    postMessage(data) { dispatch(listeners, "message", { source: vmCtx, data }); },
    chrome: {
      runtime: {
        getManifest: () => geckoManifest,
        getURL: (p) => `moz-extension://test/${p}`,
      },
      storage: {
        local: {
          get(keys, cb) {
            const out = {};
            for (const k of keys) out[k] = storageState[k];
            cb(out);
          },
          set(items, cb) {
            Object.assign(storageState, items);
            if (cb) cb();
          },
        },
        onChanged: { addListener() {} },
      },
    },
  };
  sandbox.window = sandbox;
  sandbox.self = sandbox;
  sandbox.top = sandbox;

  const ctx = vm.createContext(sandbox);
  vmCtx = vm.runInContext("window", ctx);

  // Run yt-main.js FIRST (native world:"MAIN" order before yt-isolated.js attaches listeners)
  vm.runInContext(ytMainCode, ctx);
  // Simulate delayed ytInitialPlayerResponse arriving while tab is still hidden during a dom-poll
  assert.ok(scheduledPolls.some((p) => p.ms >= 1400), "expected extended poll delays past 800ms");
  sandbox.ytInitialPlayerResponse = {
    videoDetails: {
      videoId: "bgVid123",
      channelId: "UC_allowed_channel_123456",
    },
  };
  const poll50 = scheduledPolls.find((p) => p.ms === 50);
  poll50.cb(); // sets lastPostSignature to dom-poll|...|UC_allowed_channel_123456 while no isolated listener exists

  // Now run yt-isolated.js — it MUST NOT inject a duplicate <script src="yt-main.js">
  // and its request-resolve handshake MUST recover the channelId immediately!
  vm.runInContext(ytIsoCode, ctx);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(injectedScripts.length, 0, "gecko-mv2 must not double-inject yt-main.js");
  assert.equal(replaceCalls.length, 0);
  assert.equal(docEl.getAttribute("data-deadbolt-pending"), null);

  // Cosmetic query-param replaceState on the exact same videoId must NOT wipe resolved state
  sandbox.history.replaceState(null, "", "/watch?v=bgVid123&pp=ygU&t=10s");
  assert.equal(docEl.getAttribute("data-deadbolt-pending"), null);
  assert.equal(replaceCalls.length, 0);

  // Switch to visible — must stay allowed and never block
  docObj.visibilityState = "visible";
  dispatch(docListeners, "visibilitychange", {});
  assert.equal(docEl.getAttribute("data-deadbolt-pending"), null);
  assert.equal(replaceCalls.length, 0);

  // fetch(new Request(...)) extracts reqVideoId from Request body without blocking
  fetchResponder = async () => ({
    clone() {
      return {
        async json() {
          return {
            contents: {
              twoColumnWatchNextResults: {
                results: {
                  results: {
                    contents: [
                      {
                        videoSecondaryInfoRenderer: {
                          owner: {
                            videoOwnerRenderer: {
                              navigationEndpoint: {
                                browseEndpoint: {
                                  browseId: "UC_allowed_channel_123456",
                                  canonicalBaseUrl: "/@allowedchan",
                                },
                              },
                            },
                          },
                        },
                      },
                    ],
                  },
                },
              },
            },
          };
        },
      };
    },
  });
  await sandbox.fetch(
    new Request("https://www.youtube.com/youtubei/v1/next", {
      method: "POST",
      body: JSON.stringify({ videoId: "bgVid123" }),
    })
  );
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(replaceCalls.length, 0);
});
