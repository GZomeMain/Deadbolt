export function formatCountdown(totalSecs: number): string {
  const safe = Number.isFinite(totalSecs) && totalSecs > 0 ? Math.floor(totalSecs) : 0;
  const hours = Math.floor(safe / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  const hh = String(hours).padStart(2, "0");
  const mm = String(mins).padStart(2, "0");
  const ss = String(secs).padStart(2, "0");
  return `${hh}:${mm}:${ss}`;
}

export function computeElapsedSecs(syncedAtMs: number | null | undefined, nowMs: number): number {
  if (typeof syncedAtMs !== "number" || !Number.isFinite(syncedAtMs) || syncedAtMs <= 0) {
    return 0;
  }
  const deltaMs = nowMs - syncedAtMs;
  if (!Number.isFinite(deltaMs) || deltaMs <= 0) return 0;
  return Math.floor(deltaMs / 1000);
}

export function tickRemainingSecs(
  baseSecs: number | null | undefined,
  syncedAtMs: number | null | undefined,
  nowMs: number,
  shouldTick = true
): number {
  const safeBase =
    typeof baseSecs === "number" && Number.isFinite(baseSecs) && baseSecs > 0
      ? Math.floor(baseSecs)
      : 0;
  if (!shouldTick || safeBase <= 0) return safeBase;
  const elapsed = computeElapsedSecs(syncedAtMs, nowMs);
  return Math.max(0, safeBase - elapsed);
}

export function parseQuickLockMinutes(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const mins = Number.parseInt(trimmed, 10);
  if (!Number.isFinite(mins) || mins < 1 || mins > 1440) return null;
  return mins;
}

export function isSyncStale(
  lastSyncAtMs: number | null | undefined,
  nowMs: number,
  staleThresholdMs = 15_000
): boolean {
  if (typeof lastSyncAtMs !== "number" || !Number.isFinite(lastSyncAtMs) || lastSyncAtMs <= 0) {
    return true;
  }
  return nowMs - lastSyncAtMs > staleThresholdMs;
}
