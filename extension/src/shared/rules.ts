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

export interface EffectiveRule {
  locked: boolean;
  restricts_browsers?: boolean;
  blocked_exes: string[];
  blocked_window_titles: string[];
  youtube?: YoutubeRule | null;
  remaining_monotonic_secs?: number;
  locked_until_utc?: string | null;
}

export type LockRule = EffectiveRule;

export function isRuleLocked(rule: EffectiveRule | null | undefined): boolean {
  if (!rule || typeof rule !== "object") return false;
  if (typeof rule.locked === "boolean") return rule.locked;
  return (rule.remaining_monotonic_secs ?? 0) > 0;
}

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

  const host = u.hostname.toLowerCase();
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
  const channelMatch = path.match(/^\/channel\/(UC[A-Za-z0-9_-]+)/);
  if (channelMatch) {
    return {
      pageType: "channel",
      isEmbed: false,
      channelIdFromUrl: channelMatch[1],
      handleFromUrl: null,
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
  if (classified.pageType === "live" && rule.block_live) {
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
    if (classified.pageType === "handle" && handle && rule.mode === "blocklist" && allowedHandles.has(handle)) {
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
  "edge://extensions",
  "brave://extensions",
  "vivaldi://extensions",
  "opera://extensions",
  "about:addons",
  "about:config",
  "chrome://policy",
  "edge://policy",
  "brave://policy",
];

export function isRestrictedSettingsUrl(url: string | undefined): boolean {
  if (!url) return false;
  if (url.startsWith("https://") || url.startsWith("http://")) return false;
  const prefix = url.slice(0, 24).toLowerCase();
  return BLOCKED_BROWSER_ADMIN_URLS.some((blocked) => prefix.startsWith(blocked));
}
