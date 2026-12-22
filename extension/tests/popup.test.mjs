import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

import { buildNmhClientCommand } from "../src/shared/popup-protocol.ts";
import {
  formatCountdown,
  formatDmyLive,
  isSyncStale,
  normalizeDmyOnBlur,
  parseDmyHmToUtcIso,
  parseQuickLockMinutes,
  tickRemainingSecs,
} from "../src/shared/popup-utils.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const srcDir = path.resolve(__dirname, "..", "src");
const distDir = path.resolve(__dirname, "..", "dist");

test("manifests register toolbar popup and dist targets include popup assets", () => {
  const mv3 = JSON.parse(
    fs.readFileSync(path.join(distDir, "chromium-mv3", "manifest.json"), "utf8")
  );
  assert.equal(mv3.action?.default_popup, "popup.html");
  assert.equal(mv3.action?.default_title, "Deadbolt");

  const mv2 = JSON.parse(
    fs.readFileSync(path.join(distDir, "chromium-mv2", "manifest.json"), "utf8")
  );
  assert.equal(mv2.browser_action?.default_popup, "popup.html");

  const gecko = JSON.parse(
    fs.readFileSync(path.join(distDir, "gecko-mv2", "manifest.json"), "utf8")
  );
  assert.equal(gecko.browser_action?.default_popup, "popup.html");

  for (const target of ["chromium-mv3", "chromium-mv2", "gecko-mv2"]) {
    for (const file of ["popup.html", "popup.css", "popup.js"]) {
      assert.ok(fs.existsSync(path.join(distDir, target, file)), `missing ${target}/${file}`);
    }
  }
});

test("popup-utils formatting, countdown ticking, and quick-lock input validation", () => {
  assert.equal(formatCountdown(0), "00:00:00");
  assert.equal(formatCountdown(65), "00:01:05");
  assert.equal(formatCountdown(3661), "01:01:01");
  assert.equal(formatCountdown(90061), "1d 01:01:01");
  assert.equal(formatCountdown(360000), "4d 04:00:00");
  assert.equal(formatCountdown(-5), "00:00:00");
  assert.equal(formatCountdown(Number.NaN), "00:00:00");

  assert.equal(formatDmyLive("", "3"), "3");
  assert.equal(formatDmyLive("3", "3/"), "03/");
  assert.equal(formatDmyLive("03/4", "03/4/"), "03/04/");
  assert.equal(formatDmyLive("03/04", "03042027"), "03/04/2027");
  assert.equal(formatDmyLive("03/", "03"), "03");
  assert.equal(normalizeDmyOnBlur("3/4/27"), "03/04/2027");
  assert.equal(normalizeDmyOnBlur("31/02/2027"), null);
  assert.equal(parseDmyHmToUtcIso("31/02/2027", "09:00", new Date("2026-12-16T12:00:00Z")), null);
  assert.equal(parseDmyHmToUtcIso("16/12/2026", "09:00", new Date("2026-12-16T12:00:00Z")), null);
  assert.ok(parseDmyHmToUtcIso("25/12/2026", "09:00", new Date("2026-12-16T12:00:00Z")));

  assert.equal(tickRemainingSecs(120, 1000, 1000, true), 120);
  assert.equal(tickRemainingSecs(120, 1000, 16500, true), 105);
  assert.equal(tickRemainingSecs(10, 1000, 25000, true), 0);
  assert.equal(tickRemainingSecs(600, 1000, 25000, false), 600);

  assert.equal(parseQuickLockMinutes("15"), 15);
  assert.equal(parseQuickLockMinutes(" 43200 "), 43200);
  assert.equal(parseQuickLockMinutes("0"), null);
  assert.equal(parseQuickLockMinutes("-10"), null);
  assert.equal(parseQuickLockMinutes("15.5"), null);
  assert.equal(parseQuickLockMinutes("43201"), null);
  assert.equal(parseQuickLockMinutes("abc"), null);

  assert.equal(isSyncStale(null, 50000), true);
  assert.equal(isSyncStale(40000, 50000, 15000), false);
  assert.equal(isSyncStale(30000, 50000, 15000), true);
});

test("buildNmhClientCommand maps start/quick-lock and enforces security invariant", () => {
  assert.deepEqual(
    buildNmhClientCommand({ type: "popup_start_block", block_id: " focus-1 " }, "req-1"),
    { type: "start_block", block_id: "focus-1", request_id: "req-1" }
  );

  assert.deepEqual(
    buildNmhClientCommand(
      { type: "popup_start_block", block_id: "focus-1", duration_secs: 1800 },
      "req-2"
    ),
    { type: "start_block", block_id: "focus-1", duration_secs: 1800, request_id: "req-2" }
  );

  assert.deepEqual(
    buildNmhClientCommand({ type: "popup_start_quick_lock", duration_secs: 900 }, "req-3"),
    { type: "start_quick_lock", duration_secs: 900, request_id: "req-3" }
  );

  assert.deepEqual(
    buildNmhClientCommand(
      {
        type: "popup_start_quick_lock",
        duration_secs: 900,
        domains: ["https://www.Reddit.com/r/rust"],
        block_shorts: true,
        block_home_feed: false,
        block_pip: true,
      },
      "req-3b"
    ),
    {
      type: "start_quick_lock",
      duration_secs: 900,
      domains: ["reddit.com"],
      block_shorts: true,
      block_home_feed: false,
      block_pip: true,
      request_id: "req-3b",
    }
  );

  assert.deepEqual(
    buildNmhClientCommand(
      { type: "popup_start_block", block_id: "focus-1", duration_secs: 172800 },
      "req-2b"
    ),
    { type: "start_block", block_id: "focus-1", duration_secs: 172800, request_id: "req-2b" }
  );

  assert.deepEqual(
    buildNmhClientCommand(
      { type: "popup_extend_block", block_id: "quick-lock", add_seconds: 900 },
      "req-4"
    ),
    { type: "extend_block", block_id: "quick-lock", add_seconds: 900, request_id: "req-4" }
  );

  assert.deepEqual(
    buildNmhClientCommand(
      { type: "popup_block_site", domain: "https://x.com/home", duration_secs: 0 },
      "req-5"
    ),
    { type: "block_site", domain: "x.com", duration_secs: 0, request_id: "req-5" }
  );

  assert.deepEqual(buildNmhClientCommand({ type: "popup_open_ui" }, "req-6"), {
    type: "open_ui",
    request_id: "req-6",
  });

  assert.equal(buildNmhClientCommand({ type: "popup_extend_block", block_id: "x", add_seconds: 0 }, "r"), null);
  assert.equal(buildNmhClientCommand({ type: "popup_block_site", domain: "not a domain" }, "r"), null);

  assert.equal(buildNmhClientCommand({ type: "popup_start_block", block_id: "   " }, "r"), null);
  assert.equal(
    buildNmhClientCommand({ type: "popup_start_quick_lock", duration_secs: 0 }, "r"),
    null
  );
  assert.equal(
    buildNmhClientCommand({ type: "popup_start_quick_lock", duration_secs: 2_600_000 }, "r"),
    null
  );

  assert.deepEqual(
    buildNmhClientCommand(
      {
        type: "popup_start_quick_lock",
        duration_secs: 0,
        until_utc: "2026-12-25T09:00:00.000Z",
        domains: ["reddit.com"],
        block_search: true,
        block_live: true,
      },
      "req-until"
    ),
    {
      type: "start_quick_lock",
      duration_secs: 0,
      until_utc: "2026-12-25T09:00:00.000Z",
      domains: ["reddit.com"],
      block_search: true,
      block_live: true,
      request_id: "req-until",
    }
  );

  assert.deepEqual(
    buildNmhClientCommand(
      {
        type: "popup_block_site",
        domain: "x.com",
        duration_secs: 0,
        until_utc: "2026-12-25T09:00:00.000Z",
      },
      "req-site-until"
    ),
    {
      type: "block_site",
      domain: "x.com",
      duration_secs: 0,
      until_utc: "2026-12-25T09:00:00.000Z",
      request_id: "req-site-until",
    }
  );

  assert.deepEqual(
    buildNmhClientCommand(
      {
        type: "popup_block_youtube_channel",
        channel_id: "UC1234567890123456789012",
        handle: "@Example",
        duration_secs: 1800,
      },
      "req-yt-ch"
    ),
    {
      type: "block_youtube_channel",
      channel_id: "UC1234567890123456789012",
      handle: "@example",
      duration_secs: 1800,
      request_id: "req-yt-ch",
    }
  );

  // Security invariant: never allow unlock/disable/pause/delete/weakening commands
  for (const forbidden of [
    "unlock",
    "popup_unlock",
    "delete_block",
    "popup_delete_block",
    "disable_block",
    "pause_block",
    "submit_unlock_challenge",
  ]) {
    assert.equal(buildNmhClientCommand({ type: forbidden, block_id: "focus-1" }, "r"), null);
  }
});

test("popup.html, popup.css & blocked.css use Deadbolt Graphite Vault/vermilion palette and expose no unlock controls", () => {
  const html = fs.readFileSync(path.join(srcDir, "popup.html"), "utf8");
  const css = fs.readFileSync(path.join(srcDir, "popup.css"), "utf8");
  const blockedHtml = fs.readFileSync(path.join(srcDir, "blocked.html"), "utf8");
  const blockedCss = fs.readFileSync(path.join(srcDir, "blocked.css"), "utf8");
  assert.match(css, /#121318/i);
  assert.match(css, /#f06430/i);
  assert.match(blockedCss, /#0a0b0e/i);
  assert.match(blockedCss, /#f06430/i);
  assert.match(html, /popup\.css/);
  assert.match(html, /popup\.js/);
  assert.doesNotMatch(html, /\b(unlock|pause|disable|delete)\b/i);
  assert.doesNotMatch(blockedHtml, /\b(unlock|pause|disable|delete)\b/i);
});

test("background.js forwards start_block and start_quick_lock over NMH and broadcasts refreshed sync state", async () => {
  const bgCode = fs.readFileSync(path.join(distDir, "chromium-mv3", "background.js"), "utf8");

  const portMessageListeners = [];
  const portDisconnectListeners = [];
  const runtimeMessageListeners = [];
  const sentToHost = [];
  const runtimeBroadcasts = [];
  const storageState = {};

  const mockPort = {
    onMessage: {
      addListener(fn) {
        portMessageListeners.push(fn);
      },
    },
    onDisconnect: {
      addListener(fn) {
        portDisconnectListeners.push(fn);
      },
    },
    postMessage(msg) {
      sentToHost.push(msg);
    },
  };

  const sandbox = {
    URL,
    TextEncoder,
    crypto: globalThis.crypto,
    console: { log() {}, warn() {}, error() {} },
    setTimeout,
    clearTimeout,
    chrome: {
      runtime: {
        id: "plmkcidmcagfgedhbmibhfkfhmajdgfl",
        lastError: null,
        getURL: (p) => `chrome-extension://plmkcidmcagfgedhbmibhfkfhmajdgfl/${p}`,
        connectNative: () => mockPort,
        onMessage: {
          addListener(fn) {
            runtimeMessageListeners.push(fn);
          },
        },
        sendMessage(msg, cb) {
          runtimeBroadcasts.push(msg);
          if (cb) cb(undefined);
        },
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
      },
      tabs: {
        query(_q, cb) {
          if (cb) cb([]);
        },
        onUpdated: { addListener() {} },
        onCreated: { addListener() {} },
      },
      webNavigation: {
        onBeforeNavigate: { addListener() {} },
      },
    },
  };

  const ctx = vm.createContext(sandbox);
  vm.runInContext(bgCode, ctx);

  // Initial hello sent on connectNative
  assert.equal(sentToHost.length, 1);
  assert.equal(sentToHost[0].type, "hello");

  // Simulate initial sync from blocker-nmh
  for (const fn of portMessageListeners) {
    await fn({
      type: "sync",
      rules_version: 2,
      rules: { locked: false, blocked_exes: [], blocked_window_titles: [] },
      profiles: [
        {
          id: "deep-work",
          name: "Deep Work",
          enabled: false,
          lock_type: "timer",
          locked: false,
          actively_blocking: false,
          remaining_secs: 0,
        },
        {
          id: "yt-budget",
          name: "YouTube Budget",
          enabled: true,
          lock_type: "allowance",
          locked: true,
          actively_blocking: false,
          remaining_secs: 900,
          allowance_remaining_secs: 900,
          allowance_daily_budget_secs: 1800,
        },
      ],
      allowance_remaining_secs: 900,
      routine_phase: "work",
      routine_phase_remaining_secs: 1500,
      routine_remaining_cycles: 3,
    });
  }

  assert.ok(
    runtimeBroadcasts.some(
      (b) =>
        b.type === "popup_state_update" &&
        b.state.connected === true &&
        b.state.profiles.length === 2 &&
        b.state.allowanceRemainingSecs === 900 &&
        b.state.routinePhase === "work"
    )
  );

  const sendPopupMessage = (msg) =>
    new Promise((resolve) => {
      let handledAsync = false;
      for (const fn of runtimeMessageListeners) {
        const res = fn(msg, {}, (reply) => resolve(reply));
        if (res === true) handledAsync = true;
      }
      if (!handledAsync) {
        // Synchronous listener already called sendResponse
      }
    });

  // Popup queries state and triggers request_sync
  const stateResp = await sendPopupMessage({ type: "popup_get_state", refresh: true });
  assert.equal(stateResp.ok, true);
  assert.equal(stateResp.state.profiles.length, 2);
  assert.equal(sentToHost.at(-1).type, "request_sync");

  // Security invariant: unsupported/unlock command rejected without touching NMH
  const countBeforeForbidden = sentToHost.length;
  const forbiddenResp = await sendPopupMessage({ type: "popup_unlock_block", block_id: "deep-work" });
  assert.equal(forbiddenResp.ok, false);
  assert.equal(sentToHost.length, countBeforeForbidden);

  // Start block forwarded to NMH -> sync + command_result resolve popup request
  const startPromise = sendPopupMessage({ type: "popup_start_block", block_id: "deep-work" });
  const startCmd = sentToHost.at(-1);
  assert.equal(startCmd.type, "start_block");
  assert.equal(startCmd.block_id, "deep-work");
  assert.ok(startCmd.request_id);

  for (const fn of portMessageListeners) {
    await fn({
      type: "sync",
      rules_version: 3,
      rules: { locked: true, blocked_exes: [], blocked_window_titles: [], remaining_monotonic_secs: 1800 },
      profiles: [
        {
          id: "deep-work",
          name: "Deep Work",
          enabled: true,
          lock_type: "timer",
          locked: true,
          actively_blocking: true,
          remaining_secs: 1800,
        },
      ],
    });
    await fn({
      type: "command_result",
      request_id: startCmd.request_id,
      action: "start_block",
      ok: true,
      message: "Block started",
      rules_version: 3,
    });
  }

  const startResp = await startPromise;
  assert.equal(startResp.ok, true);
  assert.equal(startResp.state.rulesVersion, 3);
  assert.equal(startResp.state.profiles[0].locked, true);

  // Quick lock forwarded to NMH and handles error result
  const qlPromise = sendPopupMessage({ type: "popup_start_quick_lock", duration_secs: 900 });
  const qlCmd = sentToHost.at(-1);
  assert.equal(qlCmd.type, "start_quick_lock");
  assert.equal(qlCmd.duration_secs, 900);

  for (const fn of portMessageListeners) {
    await fn({
      type: "command_result",
      request_id: qlCmd.request_id,
      action: "start_quick_lock",
      ok: false,
      message: "Simulated refusal",
    });
  }
  const qlResp = await qlPromise;
  assert.equal(qlResp.ok, false);
  assert.equal(qlResp.message, "Simulated refusal");
});
