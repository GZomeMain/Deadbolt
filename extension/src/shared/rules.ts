export type BlockMode = "allowlist" | "blocklist";

export interface YoutubeRule {
  mode: BlockMode;
  channel_ids: string[];
  handles: string[];
  block_home_feed: boolean;
  block_shorts: boolean;
  block_search: boolean;
  block_embeds: boolean;
  block_live?: boolean;
}

export interface WebsiteRule {
  mode: BlockMode;
  domains: string[];
}

export interface EffectiveRule {
  locked: boolean;
  restricts_browsers?: boolean;
  blocked_exes: string[];
  blocked_window_titles: string[];
  youtube?: YoutubeRule | null;
  websites?: WebsiteRule | null;
  block_pip?: boolean;
  remaining_monotonic_secs?: number;
  locked_until_utc?: string | null;
}

export type LockRule = EffectiveRule;

export function isRuleLocked(rule: EffectiveRule | null | undefined): boolean {
  if (!rule || typeof rule !== "object") return false;
  if (typeof rule.locked === "boolean") return rule.locked;
  return (rule.remaining_monotonic_secs ?? 0) > 0;
}

export type BlockProfileLockType = "timer" | "until_date" | "schedule" | "allowance" | "routine";
export type RoutinePhase = "work" | "break";
export type UnlockKind = "unbreakable" | "random_text" | "passcode" | "cooldown";

export interface BlockProfileSummary {
  id: string;
  name: string;
  enabled: boolean;
  lock_type: BlockProfileLockType;
  locked: boolean;
  actively_blocking: boolean;
  remaining_secs: number;
  lock_end_utc?: string | null;
  is_ongoing_schedule?: boolean;
  unlock_kind?: UnlockKind;
  target_summary?: string;
  can_extend?: boolean;
  allowance_remaining_secs?: number;
  allowance_daily_budget_secs?: number;
  routine_phase?: RoutinePhase;
  routine_remaining_cycles?: number;
  routine_phase_remaining_secs?: number;
}

export type NmCommandAction =
  | "start_block"
  | "start_quick_lock"
  | "request_sync"
  | "extend_block"
  | "block_site"
  | "block_youtube_channel"
  | "open_ui";

export type HbServerMessage =
  | {
      type: "ping";
      nonce: string;
      rules_version: number;
    }
  | {
      type: "sync";
      rules_version: number;
      rules: EffectiveRule | null;
      session_secret?: string;
      profiles?: BlockProfileSummary[];
      allowance_remaining_secs?: number;
      routine_phase?: RoutinePhase;
      routine_phase_remaining_secs?: number;
      routine_remaining_cycles?: number;
    }
  | {
      type: "command_result";
      request_id?: string;
      action: NmCommandAction;
      ok: boolean;
      message: string;
      rules_version?: number;
    };

export type HbClientMessage =
  | {
      type: "hello";
      ext_id: string;
      rules_version: number;
    }
  | {
      type: "pong";
      nonce: string;
      ext_id: string;
      rules_version: number;
      hmac: string;
      youtube_active?: boolean;
      active_hosts?: string[];
    }
  | {
      type: "start_block";
      block_id: string;
      duration_secs?: number;
      request_id?: string;
    }
  | {
      type: "start_quick_lock";
      duration_secs: number;
      until_utc?: string;
      name?: string;
      domains?: string[];
      block_shorts?: boolean;
      block_home_feed?: boolean;
      block_search?: boolean;
      block_live?: boolean;
      block_pip?: boolean;
      yt_channels?: string[];
      request_id?: string;
    }
  | {
      type: "request_sync";
      request_id?: string;
    }
  | {
      type: "extend_block";
      block_id: string;
      add_seconds: number;
      request_id?: string;
    }
  | {
      type: "block_site";
      domain: string;
      duration_secs?: number;
      until_utc?: string;
      request_id?: string;
    }
  | {
      type: "block_youtube_channel";
      channel_id?: string;
      handle?: string;
      duration_secs: number;
      until_utc?: string;
      request_id?: string;
    }
  | {
      type: "open_ui";
      request_id?: string;
    };

export type YoutubePageType =
  | "home"
  | "watch"
  | "shorts"
  | "live"
  | "channel"
  | "handle"
  | "search"
  | "embed"
  | "other";

export interface ClassifiedUrl {
  pageType: YoutubePageType;
  isEmbed: boolean;
  channelIdFromUrl: string | null;
  handleFromUrl: string | null;
}

export function isValidChannelId(id: string | null | undefined): id is string {
  return typeof id === "string" && /^UC[A-Za-z0-9_-]{8,}$/.test(id);
}

export function normalizeHandle(handle: string | null | undefined): string | null {
  if (!handle) return null;
  const trimmed = handle.trim().toLowerCase();
  if (!trimmed) return null;
  return trimmed.startsWith("@") ? trimmed : `@${trimmed}`;
}

export function classifyYoutubeUrl(rawUrl: string): ClassifiedUrl {
  let u: URL;
  try {
    u = new URL(rawUrl);
  } catch {
    return {
      pageType: "other",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }

  const host = u.hostname.toLowerCase().replace(/\.+$/g, "");
  const path = u.pathname;

  if (
    (host.endsWith("youtube.com") || host.endsWith("youtube-nocookie.com")) &&
    path.startsWith("/embed/")
  ) {
    return {
      pageType: "embed",
      isEmbed: true,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }

  if (path === "/" || path === "") {
    return {
      pageType: "home",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }
  if (path.startsWith("/watch")) {
    return {
      pageType: "watch",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }
  if (path.startsWith("/shorts")) {
    return {
      pageType: "shorts",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }
  if (path.startsWith("/live")) {
    return {
      pageType: "live",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }
  if (path.startsWith("/results")) {
    return {
      pageType: "search",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }
  const channelLiveMatch = path.match(/^\/channel\/(UC[A-Za-z0-9_-]+)\/live(?:\/|$)/);
  if (channelLiveMatch) {
    return {
      pageType: "live",
      isEmbed: false,
      channelIdFromUrl: channelLiveMatch[1],
      handleFromUrl: null,
    };
  }
  const channelMatch = path.match(/^\/channel\/(UC[A-Za-z0-9_-]+)/);
  if (channelMatch) {
    return {
      pageType: "channel",
      isEmbed: false,
      channelIdFromUrl: channelMatch[1],
      handleFromUrl: null,
    };
  }
  const handleLiveMatch = path.match(/^\/(@[^/]+)\/live(?:\/|$)/);
  if (handleLiveMatch) {
    return {
      pageType: "live",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: normalizeHandle(handleLiveMatch[1]),
    };
  }
  const handleMatch = path.match(/^\/(@[^/]+)/);
  if (handleMatch) {
    return {
      pageType: "handle",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: normalizeHandle(handleMatch[1]),
    };
  }
  if (/^\/(?:c|user)\/[^/]+\/live(?:\/|$)/.test(path)) {
    return {
      pageType: "live",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }
  if (/^\/(?:c|user)\/[^/]+/.test(path)) {
    return {
      pageType: "channel",
      isEmbed: false,
      channelIdFromUrl: null,
      handleFromUrl: null,
    };
  }

  return {
    pageType: "other",
    isEmbed: false,
    channelIdFromUrl: null,
    handleFromUrl: null,
  };
}

export type FilterDecision =
  | { action: "allow"; reason: string }
  | { action: "block"; reason: string }
  | { action: "pending"; reason: string };

export interface FilterContext {
  url: string;
  channelId?: string | null;
  handle?: string | null;
  handleToChannelId?: Record<string, string>;
  isLive?: boolean;
}

/**
 * Evaluates a YouTube URL + extracted canonical channel metadata against `YoutubeRule`.
 * Matches canonical `UC...` channel IDs (with handle-to-ID cache), never display names alone.
 */
export function evaluateYoutubeAccess(
  rule: YoutubeRule | null | undefined,
  ctx: FilterContext
): FilterDecision {
  if (!rule) {
    return { action: "allow", reason: "no youtube rule active" };
  }

  const classified = classifyYoutubeUrl(ctx.url);

  if (classified.isEmbed && rule.block_embeds) {
    return { action: "block", reason: "youtube embeds are blocked" };
  }
  if (classified.pageType === "home" && rule.block_home_feed) {
    return { action: "block", reason: "youtube home feed is blocked" };
  }
  if (classified.pageType === "search" && rule.block_search) {
    return { action: "block", reason: "youtube search is blocked" };
  }
  if (classified.pageType === "shorts" && rule.block_shorts) {
    return { action: "block", reason: "youtube shorts are blocked" };
  }
  if ((classified.pageType === "live" || ctx.isLive) && rule.block_live) {
    return { action: "block", reason: "youtube live streams are blocked" };
  }

  const handle = normalizeHandle(ctx.handle ?? classified.handleFromUrl);
  let resolvedChannelId: string | null = isValidChannelId(ctx.channelId)
    ? ctx.channelId
    : classified.channelIdFromUrl;

  if (!resolvedChannelId && handle && ctx.handleToChannelId) {
    const cached = ctx.handleToChannelId[handle];
    if (isValidChannelId(cached)) {
      resolvedChannelId = cached;
    }
  }

  const allowedIds = new Set(rule.channel_ids.filter(isValidChannelId));
  const allowedHandles = new Set(
    rule.handles.map((h) => normalizeHandle(h)).filter((h): h is string => !!h)
  );

  // In blocklist mode with no channel/handle rules, only URL-level surface blocks above apply;
  // do not stall /watch, /live, /channel, /@handle, or /embed pages waiting for channel IDs.
  if (rule.mode === "blocklist" && allowedIds.size === 0 && allowedHandles.size === 0) {
    return { action: "allow", reason: "no channel rules in blocklist" };
  }

  const needsChannelVerification =
    classified.pageType === "watch" ||
    classified.pageType === "shorts" ||
    classified.pageType === "live" ||
    classified.pageType === "channel" ||
    classified.pageType === "handle" ||
    classified.pageType === "embed";

  if (!needsChannelVerification) {
    if (rule.mode === "allowlist") {
      // Non-video pages in allowlist mode (e.g. /feed/explore, /feed/trending) are blocked unless explicitly allowed
      if (ctx.url.includes("/feed/")) {
        return { action: "block", reason: "feed pages blocked in allowlist mode" };
      }
    }
    return { action: "allow", reason: "non-media page" };
  }

  if (!resolvedChannelId) {
    // Allow direct @handle check ONLY if handle is in configured handles AND we have no UC... yet?
    // Spec: "Match canonical UC... channel IDs (with handle-to-ID caching), never display names alone."
    // And on /watch, /shorts, /live if no valid UC... resolves within 2s, fail closed.
    if (
      (classified.pageType === "handle" ||
        (classified.pageType === "live" && classified.handleFromUrl !== null)) &&
      handle &&
      rule.mode === "blocklist" &&
      allowedHandles.has(handle)
    ) {
      return { action: "block", reason: `blocked handle ${handle}` };
    }
    return {
      action: "pending",
      reason: `awaiting canonical UC... channel ID for ${classified.pageType}`,
    };
  }

  if (rule.mode === "allowlist") {
    if (allowedIds.has(resolvedChannelId)) {
      return { action: "allow", reason: `channel ${resolvedChannelId} in allowlist` };
    }
    return {
      action: "block",
      reason: `channel ${resolvedChannelId} not in allowlist`,
    };
  } else {
    if (allowedIds.has(resolvedChannelId)) {
      return {
        action: "block",
        reason: `channel ${resolvedChannelId} in blocklist`,
      };
    }
    if (handle && allowedHandles.has(handle)) {
      return {
        action: "block",
        reason: `handle ${handle} in blocklist`,
      };
    }
    return {
      action: "allow",
      reason: `channel ${resolvedChannelId} not in blocklist`,
    };
  }
}

export const BLOCKED_BROWSER_ADMIN_URLS = [
  "chrome://extensions",
  "chrome://inspect",
  "edge://extensions",
  "brave://extensions",
  "thorium://extensions",
  "vivaldi://extensions",
  "opera://extensions",
  "about:addons",
  "about:config",
  "about:debugging",
  "about:profiles",
  "about:policies",
  "chrome://policy",
  "edge://policy",
  "brave://policy",
  "vivaldi://policy",
  "opera://policy",
];

function isIpLiteral(hostOrDomain: string): boolean {
  if (hostOrDomain.startsWith("[") && hostOrDomain.endsWith("]")) {
    return true;
  }
  return /^\d{1,3}(\.\d{1,3}){3}$/.test(hostOrDomain);
}

export function normalizeDomain(raw: string | null | undefined): string | null {
  if (!raw) return null;
  let s = raw.trim().toLowerCase();
  if (!s) return null;
  if (s.startsWith("https://")) s = s.slice(8);
  else if (s.startsWith("http://")) s = s.slice(7);
  while (s.startsWith("*.")) s = s.slice(2);
  if (!s) return null;

  // Wrap bare IPv6 literal (e.g. "::1" or "2001:db8::1") so URL parser accepts it
  if (!s.startsWith("[") && !s.includes("@") && !s.includes("/")) {
    const firstColon = s.indexOf(":");
    const lastColon = s.lastIndexOf(":");
    if (firstColon !== -1 && firstColon !== lastColon) {
      s = `[${s}]`;
    }
  }

  let parsedHost: string;
  try {
    parsedHost = new URL(`http://${s}`).hostname.toLowerCase();
  } catch {
    return null;
  }

  if (parsedHost.startsWith("www.")) parsedHost = parsedHost.slice(4);
  parsedHost = parsedHost.replace(/^\.+|\.+$/g, "");
  if (!parsedHost) return null;

  if (parsedHost.startsWith("[") && parsedHost.endsWith("]")) {
    return parsedHost;
  }

  if ((!parsedHost.includes(".") && parsedHost !== "localhost") || !/^[a-z0-9.-]+$/.test(parsedHost)) {
    return null;
  }
  return parsedHost;
}

export function hostMatchesDomain(host: string, domain: string): boolean {
  const h = host.trim().toLowerCase().replace(/\.+$/g, "");
  const d = domain.trim().toLowerCase().replace(/^\.+|\.+$/g, "");
  if (!h || !d) return false;
  if (isIpLiteral(d)) {
    return h === d;
  }
  return h === d || h.endsWith(`.${d}`);
}

export function unwrapNestedUrl(rawUrl: string): string {
  let cur = rawUrl.trim();
  for (let i = 0; i < 4; i++) {
    const lower = cur.toLowerCase();
    if (lower.startsWith("view-source:")) {
      cur = cur.slice("view-source:".length).trim();
    } else if (lower.startsWith("blob:")) {
      cur = cur.slice("blob:".length).trim();
    } else if (lower.startsWith("filesystem:")) {
      cur = cur.slice("filesystem:".length).trim();
    } else {
      break;
    }
  }
  return cur;
}

export function evaluateWebsiteAccess(
  rule: WebsiteRule | null | undefined,
  rawUrl: string
): FilterDecision {
  if (!rule) {
    return { action: "allow", reason: "no website rule active" };
  }
  const trimmedRaw = rawUrl.trim();
  const unwrapped = unwrapNestedUrl(trimmedRaw);
  let u: URL;
  try {
    u = new URL(unwrapped);
  } catch {
    const lowerRaw = trimmedRaw.toLowerCase();
    if (
      rule.mode === "allowlist" &&
      (lowerRaw.startsWith("data:") ||
        lowerRaw.startsWith("blob:") ||
        lowerRaw.startsWith("filesystem:") ||
        lowerRaw.startsWith("view-source:"))
    ) {
      return { action: "block", reason: "nested/opaque url blocked in allowlist mode" };
    }
    return { action: "allow", reason: "non-url" };
  }
  if (u.protocol !== "http:" && u.protocol !== "https:") {
    const lowerRaw = trimmedRaw.toLowerCase();
    if (
      rule.mode === "allowlist" &&
      (u.protocol === "data:" ||
        u.protocol === "blob:" ||
        u.protocol === "filesystem:" ||
        lowerRaw.startsWith("data:") ||
        lowerRaw.startsWith("blob:") ||
        lowerRaw.startsWith("filesystem:"))
    ) {
      return { action: "block", reason: `protocol ${u.protocol} blocked in allowlist mode` };
    }
    return { action: "allow", reason: "non-http url" };
  }
  const host = u.hostname.toLowerCase().replace(/\.+$/g, "");
  const domains = (rule.domains ?? [])
    .map((d) => normalizeDomain(d) ?? d.trim().toLowerCase())
    .filter((d) => d.length > 0);
  const matched = domains.find((d) => hostMatchesDomain(host, d));

  if (rule.mode === "allowlist") {
    if (matched) {
      return { action: "allow", reason: `website ${host} matches allowed ${matched}` };
    }
    return { action: "block", reason: `website ${host} is not in allowlist` };
  } else {
    if (matched) {
      return { action: "block", reason: `website ${host} is blocked (${matched})` };
    }
    return { action: "allow", reason: `website ${host} not in blocklist` };
  }
}

export function isPipBlockActive(rule: EffectiveRule | null | undefined): boolean {
  return isRuleLocked(rule) && Boolean(rule?.block_pip);
}

export function isRestrictedSettingsUrl(url: string | undefined): boolean {
  if (!url) return false;
  const unwrapped = unwrapNestedUrl(url);
  if (unwrapped.startsWith("https://") || unwrapped.startsWith("http://")) return false;
  const lower = unwrapped.toLowerCase();
  return BLOCKED_BROWSER_ADMIN_URLS.some((blocked) => lower.startsWith(blocked));
}
