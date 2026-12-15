export function isSafeHttpUrl(rawUrl: string | null | undefined): rawUrl is string {
  if (!rawUrl || typeof rawUrl !== "string") return false;
  try {
    const u = new URL(rawUrl);
    return u.protocol === "http:" || u.protocol === "https:";
  } catch {
    return false;
  }
}

export function buildRestoreUrl(rawUrl: string, currentTimeSecs?: number): string {
  let u: URL;
  try {
    u = new URL(rawUrl);
  } catch {
    return rawUrl;
  }
  if (u.protocol !== "http:" && u.protocol !== "https:") {
    return rawUrl;
  }
  if (
    typeof currentTimeSecs === "number" &&
    Number.isFinite(currentTimeSecs) &&
    currentTimeSecs >= 1
  ) {
    const host = u.hostname.toLowerCase().replace(/\.+$/g, "");
    const isYoutubeHost =
      host === "youtube.com" ||
      host.endsWith(".youtube.com") ||
      host === "youtu.be";
    const path = u.pathname;
    if (isYoutubeHost && (path.startsWith("/watch") || path.startsWith("/live"))) {
      u.searchParams.set("t", `${Math.floor(currentTimeSecs)}s`);
      return u.toString();
    }
  }
  return rawUrl;
}

export function extractSafeRestoreUrlFromBlocked(blockedPageUrl: string): string | null {
  try {
    const u = new URL(blockedPageUrl);
    const target = u.searchParams.get("url");
    return isSafeHttpUrl(target) ? target : null;
  } catch {
    return null;
  }
}
