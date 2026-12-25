import { isValidChannelId, normalizeHandle } from "./rules.ts";

export interface ExtractedChannelInfo {
  channelId: string | null;
  handle: string | null;
  videoId: string | null;
  isLive: boolean;
}

export function extractHandleFromUrl(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  const m =
    trimmed.match(/youtube\.com\/(@[^/?#]+)/i) ||
    trimmed.match(/^\/(@[^/?#]+)/) ||
    trimmed.match(/^(@[A-Za-z0-9._-]+)$/);
  return m ? normalizeHandle(m[1]) : null;
}

export function extractChannelIdFromUrl(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const m = raw.match(/\/channel\/(UC[A-Za-z0-9_-]{8,})/);
  return m && isValidChannelId(m[1]) ? m[1] : null;
}

export function extractVideoIdFromUrl(rawUrl: string | null | undefined): string | null {
  if (!rawUrl || typeof rawUrl !== "string") return null;
  try {
    const u = new URL(rawUrl, "https://www.youtube.com");
    const path = u.pathname;
    if (path.startsWith("/watch")) {
      const v = u.searchParams.get("v");
      return v && v.length > 0 ? v : null;
    }
    if (path.startsWith("/shorts/")) {
      const id = path.slice("/shorts/".length).split(/[/?#]/)[0];
      return id || null;
    }
    if (path.startsWith("/live/")) {
      const id = path.slice("/live/".length).split(/[/?#]/)[0];
      return id || null;
    }
    if (path.startsWith("/embed/")) {
      const id = path.slice("/embed/".length).split(/[/?#]/)[0];
      return id || null;
    }
  } catch {
    return null;
  }
  return null;
}

function asRecord(val: unknown): Record<string, unknown> | undefined {
  return val && typeof val === "object" ? (val as Record<string, unknown>) : undefined;
}

function pickStr(rec: Record<string, unknown> | undefined, key: string): string | null {
  const v = rec?.[key];
  return typeof v === "string" && v.length > 0 ? v : null;
}

export function isSameMediaTarget(
  prevUrl: string,
  nextUrl: string,
  prevVideoId: string | null,
  nextVideoId: string | null
): boolean {
  if (prevVideoId !== null || nextVideoId !== null) {
    return prevVideoId !== null && prevVideoId === nextVideoId;
  }
  try {
    const a = new URL(prevUrl, "https://www.youtube.com");
    const b = new URL(nextUrl, "https://www.youtube.com");
    return a.origin === b.origin && a.pathname === b.pathname;
  } catch {
    return prevUrl === nextUrl;
  }
}

export function extractVideoIdFromPayload(obj: unknown): string | null {
  const rec = asRecord(obj);
  if (!rec) return null;

  const videoDetails = asRecord(rec.videoDetails);
  const directVid = pickStr(videoDetails, "videoId");
  if (directVid) return directVid;

  const playerResp = asRecord(rec.playerResponse);
  const playerVid = pickStr(asRecord(playerResp?.videoDetails), "videoId");
  if (playerVid) return playerVid;

  const nestedResp = asRecord(rec.response);
  const nestedPlayerVid = pickStr(
    asRecord(asRecord(nestedResp?.playerResponse)?.videoDetails),
    "videoId"
  );
  if (nestedResp && nestedPlayerVid) return nestedPlayerVid;

  const currentEp =
    asRecord(rec.currentVideoEndpoint) ?? asRecord(nestedResp?.currentVideoEndpoint);
  const currentWatchVid =
    pickStr(asRecord(currentEp?.watchEndpoint), "videoId") ??
    pickStr(asRecord(currentEp?.reelWatchEndpoint), "videoId");
  if (currentWatchVid) return currentWatchVid;

  const ep = asRecord(rec.endpoint);
  const epWatchVid =
    pickStr(asRecord(ep?.watchEndpoint), "videoId") ??
    pickStr(asRecord(ep?.reelWatchEndpoint), "videoId");
  if (epWatchVid) return epWatchVid;

  const micro = asRecord(asRecord(rec.microformat)?.playerMicroformatRenderer);
  const microVid =
    pickStr(micro, "externalVideoId") ??
    extractVideoIdFromUrl(pickStr(asRecord(micro?.embed), "iframeUrl"));
  if (microVid) return microVid;

  return null;
}

function extractFromBrowseEndpoint(
  browse: Record<string, unknown> | undefined
): { channelId: string | null; handle: string | null } {
  if (!browse) return { channelId: null, handle: null };
  const bid = pickStr(browse, "browseId");
  const channelId = isValidChannelId(bid) ? bid : null;
  const handle = extractHandleFromUrl(browse.canonicalBaseUrl);
  return { channelId, handle };
}

function extractFromWatchContents(items: unknown[]): {
  channelId: string | null;
  handle: string | null;
} {
  let channelId: string | null = null;
  let handle: string | null = null;

  for (const item of items) {
    const itemRec = asRecord(item);
    if (!itemRec) continue;

    const sec = asRecord(itemRec.videoSecondaryInfoRenderer);
    if (sec) {
      const owner = asRecord(asRecord(sec.owner)?.videoOwnerRenderer);
      const nav = asRecord(owner?.navigationEndpoint);
      const fromBrowse = extractFromBrowseEndpoint(asRecord(nav?.browseEndpoint));
      if (!channelId && fromBrowse.channelId) channelId = fromBrowse.channelId;
      if (!handle && fromBrowse.handle) handle = fromBrowse.handle;
    }

    const itemSection = asRecord(itemRec.itemSectionRenderer);
    if (itemSection && Array.isArray(itemSection.contents)) {
      const nested = extractFromWatchContents(itemSection.contents);
      if (!channelId && nested.channelId) channelId = nested.channelId;
      if (!handle && nested.handle) handle = nested.handle;
    }

    if (channelId && handle) break;
  }

  return { channelId, handle };
}

export function extractChannelInfo(obj: unknown): ExtractedChannelInfo {
  const rec = asRecord(obj);
  if (!rec) {
    return { channelId: null, handle: null, videoId: null, isLive: false };
  }

  let channelId: string | null = null;
  let handle: string | null = null;
  let isLive = false;
  const videoId = extractVideoIdFromPayload(rec);

  // 1. /youtubei/v1/player & ytInitialPlayerResponse
  const videoDetails = asRecord(rec.videoDetails);
  if (videoDetails) {
    if (videoDetails.isLive === true) {
      isLive = true;
    }
    const cid = pickStr(videoDetails, "channelId");
    if (isValidChannelId(cid)) {
      channelId = cid;
    }
    if (!handle) {
      const author = pickStr(videoDetails, "author");
      if (author?.startsWith("@")) {
        handle = normalizeHandle(author);
      }
    }
  }

  const micro = asRecord(rec.microformat);
  const playerMicro = asRecord(micro?.playerMicroformatRenderer);
  if (playerMicro) {
    if (asRecord(playerMicro.liveBroadcastDetails)?.isLiveNow === true) {
      isLive = true;
    }
    if (!channelId) {
      const extId = pickStr(playerMicro, "externalChannelId");
      if (isValidChannelId(extId)) channelId = extId;
    }
    if (!handle) {
      handle = extractHandleFromUrl(playerMicro.ownerProfileUrl);
    }
    if (!channelId) {
      channelId = extractChannelIdFromUrl(playerMicro.ownerProfileUrl);
    }
  }

  const dataMicro = asRecord(micro?.microformatDataRenderer);
  if (dataMicro) {
    if (!channelId) channelId = extractChannelIdFromUrl(dataMicro.urlCanonical);
    if (!handle) handle = extractHandleFromUrl(dataMicro.urlCanonical);
  }

  // 2. /youtubei/v1/browse & ytInitialData (channel pages /@handle or /channel/UC...)
  const metadata = asRecord(asRecord(rec.metadata)?.channelMetadataRenderer);
  if (metadata) {
    if (!channelId) {
      const extId = pickStr(metadata, "externalId");
      if (isValidChannelId(extId)) channelId = extId;
      else channelId = extractChannelIdFromUrl(metadata.channelUrl);
    }
    if (!handle) {
      handle = extractHandleFromUrl(metadata.vanityChannelUrl);
    }
  }

  const header = asRecord(rec.header);
  const c4 = asRecord(header?.c4TabbedHeaderRenderer);
  if (c4) {
    if (!channelId) {
      const cid = pickStr(c4, "channelId");
      if (isValidChannelId(cid)) channelId = cid;
    }
    const c4Nav = extractFromBrowseEndpoint(
      asRecord(asRecord(c4.navigationEndpoint)?.browseEndpoint)
    );
    if (!channelId && c4Nav.channelId) channelId = c4Nav.channelId;
    if (!handle && c4Nav.handle) handle = c4Nav.handle;
  }

  const pageHeader = asRecord(header?.pageHeaderRenderer);
  if (pageHeader) {
    if (!channelId) {
      const cid = pickStr(pageHeader, "channelId");
      if (isValidChannelId(cid)) channelId = cid;
    }
    const phNav = extractFromBrowseEndpoint(
      asRecord(asRecord(pageHeader.navigationEndpoint)?.browseEndpoint)
    );
    if (!channelId && phNav.channelId) channelId = phNav.channelId;
    if (!handle && phNav.handle) handle = phNav.handle;

    const phvm = asRecord(asRecord(pageHeader.content)?.pageHeaderViewModel);
    if (phvm) {
      const phvmCid = pickStr(phvm, "channelId");
      if (!channelId && isValidChannelId(phvmCid)) channelId = phvmCid;

      const titleBrowse = extractFromBrowseEndpoint(
        asRecord(
          asRecord(
            asRecord(
              asRecord(asRecord(phvm.title)?.dynamicTextViewModel)?.rendererContext
            )?.commandContext
          )?.onTap
        )?.innertubeCommand
          ? asRecord(
              asRecord(
                asRecord(
                  asRecord(
                    asRecord(asRecord(phvm.title)?.dynamicTextViewModel)?.rendererContext
                  )?.commandContext
                )?.onTap
              )?.innertubeCommand
            )?.browseEndpoint as Record<string, unknown> | undefined
          : undefined
      );
      if (!channelId && titleBrowse.channelId) channelId = titleBrowse.channelId;
      if (!handle && titleBrowse.handle) handle = titleBrowse.handle;

      if (!handle) {
        const rows = asRecord(asRecord(phvm.metadata)?.contentMetadataViewModel)?.metadataRows;
        if (Array.isArray(rows)) {
          for (const row of rows) {
            const parts = asRecord(row)?.metadataParts;
            if (!Array.isArray(parts)) continue;
            for (const part of parts) {
              const txt = pickStr(asRecord(asRecord(part)?.text), "content");
              if (txt && txt.trim().startsWith("@")) {
                handle = normalizeHandle(txt);
                break;
              }
            }
            if (handle) break;
          }
        }
      }
    }
  }

  // 3. /youtubei/v1/next watch results (twoColumn & singleColumn)
  if (!channelId || !handle) {
    const contents = asRecord(rec.contents);
    const twoCol = asRecord(contents?.twoColumnWatchNextResults);
    const twoColItems = asRecord(asRecord(twoCol?.results)?.results)?.contents;
    if (Array.isArray(twoColItems)) {
      const fromTwoCol = extractFromWatchContents(twoColItems);
      if (!channelId && fromTwoCol.channelId) channelId = fromTwoCol.channelId;
      if (!handle && fromTwoCol.handle) handle = fromTwoCol.handle;
    }

    const singleCol = asRecord(contents?.singleColumnWatchNextResults);
    const singleColItems = asRecord(asRecord(singleCol?.results)?.results)?.contents;
    if (Array.isArray(singleColItems)) {
      const fromSingleCol = extractFromWatchContents(singleColItems);
      if (!channelId && fromSingleCol.channelId) channelId = fromSingleCol.channelId;
      if (!handle && fromSingleCol.handle) handle = fromSingleCol.handle;
    }
  }

  // 4. Shorts overlay header renderer
  if (!channelId || !handle) {
    const reelHeader = asRecord(
      asRecord(
        asRecord(asRecord(rec.overlay)?.reelPlayerOverlayRenderer)
          ?.reelPlayerHeaderSupportedRenderers
      )?.reelPlayerHeaderRenderer
    );
    const reelBrowse = extractFromBrowseEndpoint(
      asRecord(asRecord(reelHeader?.channelNavigationEndpoint)?.browseEndpoint)
    );
    if (!channelId && reelBrowse.channelId) channelId = reelBrowse.channelId;
    if (!handle && reelBrowse.handle) handle = reelBrowse.handle;
  }

  // 5. Direct browseEndpoint / navigationEndpoint
  if (!channelId || !handle) {
    const directBrowse = extractFromBrowseEndpoint(asRecord(rec.browseEndpoint));
    if (!channelId && directBrowse.channelId) channelId = directBrowse.channelId;
    if (!handle && directBrowse.handle) handle = directBrowse.handle;

    const navBrowse = extractFromBrowseEndpoint(
      asRecord(asRecord(rec.navigationEndpoint)?.browseEndpoint)
    );
    if (!channelId && navBrowse.channelId) channelId = navBrowse.channelId;
    if (!handle && navBrowse.handle) handle = navBrowse.handle;
  }

  return {
    channelId: isValidChannelId(channelId) ? channelId : null,
    handle,
    videoId,
    isLive,
  };
}

function mergeVerified(
  target: ExtractedChannelInfo,
  candidate: ExtractedChannelInfo,
  expectedVideoId: string | null
): void {
  if (expectedVideoId && candidate.videoId && candidate.videoId !== expectedVideoId) {
    return;
  }
  if (!target.videoId && candidate.videoId) target.videoId = candidate.videoId;
  if (!target.channelId && candidate.channelId) target.channelId = candidate.channelId;
  if (!target.handle && candidate.handle) target.handle = candidate.handle;
  if (!target.isLive && candidate.isLive) target.isLive = true;
}

/**
 * Extracts channel info from `yt-navigate-finish` / `yt-page-data-updated` `event.detail` payloads,
 * rejecting any sub-payload whose `videoId` contradicts `expectedVideoId`.
 */
export function extractFromNavigateDetail(
  detail: unknown,
  expectedVideoId: string | null
): ExtractedChannelInfo {
  const out: ExtractedChannelInfo = { channelId: null, handle: null, videoId: null, isLive: false };
  const rec = asRecord(detail);
  if (!rec) return out;

  const response = asRecord(rec.response);
  const candidates: unknown[] = [
    response?.playerResponse,
    rec.playerResponse,
    response?.response,
    response,
    rec.endpoint,
    rec,
  ];

  for (const cand of candidates) {
    if (!cand || typeof cand !== "object") continue;
    const info = extractChannelInfo(cand);
    mergeVerified(out, info, expectedVideoId);
    if (out.channelId && out.handle) break;
  }

  return out;
}
