export function formatCountdown(totalSecs: number): string {
  const safe = Number.isFinite(totalSecs) && totalSecs > 0 ? Math.floor(totalSecs) : 0;
  const days = Math.floor(safe / 86400);
  const hours = Math.floor((safe % 86400) / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  const hh = String(hours).padStart(2, "0");
  const mm = String(mins).padStart(2, "0");
  const ss = String(secs).padStart(2, "0");
  return days > 0 ? `${days}d ${hh}:${mm}:${ss}` : `${hh}:${mm}:${ss}`;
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
  if (!Number.isFinite(mins) || mins < 1 || mins > 43200) return null;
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

function daysInMonth(year: number, month1to12: number): number {
  return new Date(year, month1to12, 0).getDate();
}

export function formatDmyLive(prev: string, next: string): string {
  const filtered = next.replace(/[^\d/]/g, "").slice(0, 10);
  if (filtered.length < prev.length) {
    return filtered;
  }

  // Handle user typing "/" after single-digit day or month (e.g. "3/" -> "03/", "03/4/" -> "03/04/")
  if (filtered.endsWith("/") && filtered.length > prev.length) {
    const parts = filtered.slice(0, -1).split("/");
    if (parts.length === 1 && parts[0].length === 1) {
      return `0${parts[0]}/`;
    }
    if (parts.length === 2 && parts[0].length === 2 && parts[1].length === 1) {
      return `${parts[0]}/0${parts[1]}/`;
    }
    if (parts.length === 2 && parts[1].length === 2) {
      return `${parts[0]}/${parts[1]}/`;
    }
    return filtered.slice(0, -1);
  }

  // Auto-insert slashes for continuous digit entry
  const digits = filtered.replace(/\//g, "").slice(0, 8);
  if (!filtered.includes("/") && digits.length >= 2) {
    const d = digits.slice(0, 2);
    const rest = digits.slice(2);
    if (rest.length === 0) return `${d}/`;
    if (rest.length <= 2) {
      return rest.length === 2 ? `${d}/${rest}/` : `${d}/${rest}`;
    }
    return `${d}/${rest.slice(0, 2)}/${rest.slice(2, 6)}`;
  }

  const parts = filtered.split("/");
  if (parts.length === 1 && parts[0].length === 2) {
    return `${parts[0]}/`;
  }
  if (parts.length === 2 && parts[0].length === 2 && parts[1].length === 2) {
    return `${parts[0]}/${parts[1]}/`;
  }
  return filtered;
}

export function normalizeDmyOnBlur(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  let d: number;
  let m: number;
  let y: number;

  if (/^\d{8}$/.test(trimmed)) {
    d = Number.parseInt(trimmed.slice(0, 2), 10);
    m = Number.parseInt(trimmed.slice(2, 4), 10);
    y = Number.parseInt(trimmed.slice(4, 8), 10);
  } else {
    const match = /^(\d{1,2})\/(\d{1,2})\/(\d{2}|\d{4})$/.exec(trimmed);
    if (!match) return null;
    d = Number.parseInt(match[1], 10);
    m = Number.parseInt(match[2], 10);
    y = Number.parseInt(match[3], 10);
    if (match[3].length === 2) y += 2000;
  }

  if (y < 2000 || y > 2100 || m < 1 || m > 12) return null;
  const maxD = daysInMonth(y, m);
  if (d < 1 || d > maxD) return null;

  return `${String(d).padStart(2, "0")}/${String(m).padStart(2, "0")}/${String(y).padStart(4, "0")}`;
}

export function parseDmyHmToUtcIso(
  dateStr: string,
  timeStr: string,
  now = new Date()
): string | null {
  const normDate = normalizeDmyOnBlur(dateStr);
  if (!normDate) return null;
  const tMatch = /^(\d{1,2}):(\d{2})$/.exec(timeStr.trim());
  if (!tMatch) return null;
  const hh = Number.parseInt(tMatch[1], 10);
  const mm = Number.parseInt(tMatch[2], 10);
  if (hh < 0 || hh > 23 || mm < 0 || mm > 59) return null;

  const [dd, mon, yyyy] = normDate.split("/").map((n) => Number.parseInt(n, 10));
  const localDt = new Date(yyyy, mon - 1, dd, hh, mm, 0, 0);
  if (
    localDt.getFullYear() !== yyyy ||
    localDt.getMonth() !== mon - 1 ||
    localDt.getDate() !== dd ||
    localDt.getTime() <= now.getTime()
  ) {
    return null;
  }
  return localDt.toISOString();
}

export function monthCalendarCells(year: number, month1to12: number): Array<number | null> {
  const firstDay = new Date(year, month1to12 - 1, 1);
  // Monday = 0 .. Sunday = 6
  const leadEmpty = (firstDay.getDay() + 6) % 7;
  const totalDays = daysInMonth(year, month1to12);
  const cells: Array<number | null> = [];
  for (let i = 0; i < leadEmpty; i += 1) cells.push(null);
  for (let d = 1; d <= totalDays; d += 1) cells.push(d);
  while (cells.length < 42) cells.push(null);
  return cells;
}

export function formatShortLocalDateTime(isoUtc: string | null | undefined): string | null {
  if (!isoUtc) return null;
  const ms = Date.parse(isoUtc);
  if (!Number.isFinite(ms)) return null;
  const d = new Date(ms);
  const dd = String(d.getDate()).padStart(2, "0");
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const yyyy = String(d.getFullYear()).padStart(4, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const min = String(d.getMinutes()).padStart(2, "0");
  return `${dd}/${mm}/${yyyy} ${hh}:${min}`;
}
