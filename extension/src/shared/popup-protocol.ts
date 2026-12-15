import {
  normalizeDomain,
  type BlockProfileSummary,
  type EffectiveRule,
  type HbClientMessage,
  type RoutinePhase,
} from "./rules.ts";

export interface PopupStateSnapshot {
  connected: boolean;
  lastSyncAtMs: number | null;
  lastError: string | null;
  rulesVersion: number;
  activeRule: EffectiveRule | null;
  profiles: BlockProfileSummary[];
  allowanceRemainingSecs: number | null;
  routinePhase: RoutinePhase | null;
  routinePhaseRemainingSecs: number | null;
  routineRemainingCycles: number | null;
}

export type PopupRequest =
  | {
      type: "popup_get_state";
      refresh?: boolean;
    }
  | {
      type: "popup_start_block";
      block_id: string;
      duration_secs?: number;
    }
  | {
      type: "popup_start_quick_lock";
      duration_secs: number;
      domains?: string[];
      block_shorts?: boolean;
      block_home_feed?: boolean;
      block_pip?: boolean;
    }
  | {
      type: "popup_extend_block";
      block_id: string;
      add_seconds: number;
    }
  | {
      type: "popup_block_site";
      domain: string;
      duration_secs?: number;
    }
  | {
      type: "popup_open_ui";
    };

export interface PopupCommandResponse {
  ok: boolean;
  message: string;
  state: PopupStateSnapshot;
}

export interface PopupBroadcastMessage {
  type: "popup_state_update";
  state: PopupStateSnapshot;
}

export const MAX_QUICK_LOCK_SECS = 86_400; // 24 hours
export const MAX_OVERRIDE_SECS = 604_800; // 7 days

/**
 * Strictly validates popup requests and maps ONLY lock-arming/extending commands
 * to NMH client messages. Unlock, disable, pause, or rule-weakening actions
 * are never accepted.
 */
export function buildNmhClientCommand(
  raw: unknown,
  requestId: string
): HbClientMessage | null {
  if (!raw || typeof raw !== "object") return null;
  const req = raw as Record<string, unknown>;

  if (req.type === "popup_start_block") {
    if (typeof req.block_id !== "string" || req.block_id.trim().length === 0) {
      return null;
    }
    const msg: HbClientMessage = {
      type: "start_block",
      block_id: req.block_id.trim(),
      request_id: requestId,
    };
    if (typeof req.duration_secs === "number") {
      if (
        !Number.isFinite(req.duration_secs) ||
        req.duration_secs <= 0 ||
        req.duration_secs > MAX_OVERRIDE_SECS
      ) {
        return null;
      }
      msg.duration_secs = Math.floor(req.duration_secs);
    }
    return msg;
  }

  if (req.type === "popup_start_quick_lock") {
    if (
      typeof req.duration_secs !== "number" ||
      !Number.isFinite(req.duration_secs) ||
      req.duration_secs < 1 ||
      req.duration_secs > MAX_QUICK_LOCK_SECS
    ) {
      return null;
    }
    const msg: HbClientMessage = {
      type: "start_quick_lock",
      duration_secs: Math.floor(req.duration_secs),
      request_id: requestId,
    };
    if (Array.isArray(req.domains)) {
      const cleanDomains: string[] = [];
      for (const rawDomain of req.domains) {
        if (typeof rawDomain !== "string") continue;
        const norm = normalizeDomain(rawDomain);
        if (norm && !cleanDomains.includes(norm)) {
          cleanDomains.push(norm);
        }
      }
      if (cleanDomains.length > 0) {
        msg.domains = cleanDomains;
      }
    }
    if (typeof req.block_shorts === "boolean") {
      msg.block_shorts = req.block_shorts;
    }
    if (typeof req.block_home_feed === "boolean") {
      msg.block_home_feed = req.block_home_feed;
    }
    if (typeof req.block_pip === "boolean") {
      msg.block_pip = req.block_pip;
    }
    return msg;
  }

  if (req.type === "popup_extend_block") {
    if (
      typeof req.block_id !== "string" ||
      req.block_id.trim().length === 0 ||
      typeof req.add_seconds !== "number" ||
      !Number.isFinite(req.add_seconds) ||
      req.add_seconds < 1 ||
      req.add_seconds > MAX_OVERRIDE_SECS
    ) {
      return null;
    }
    return {
      type: "extend_block",
      block_id: req.block_id.trim(),
      add_seconds: Math.floor(req.add_seconds),
      request_id: requestId,
    };
  }

  if (req.type === "popup_block_site") {
    if (typeof req.domain !== "string") return null;
    const norm = normalizeDomain(req.domain);
    if (!norm) return null;
    let durationSecs = 1800;
    if (typeof req.duration_secs === "number") {
      if (
        !Number.isFinite(req.duration_secs) ||
        req.duration_secs < 0 ||
        req.duration_secs > MAX_QUICK_LOCK_SECS
      ) {
        return null;
      }
      durationSecs = Math.floor(req.duration_secs);
    }
    return {
      type: "block_site",
      domain: norm,
      duration_secs: durationSecs,
      request_id: requestId,
    };
  }

  if (req.type === "popup_open_ui") {
    return {
      type: "open_ui",
      request_id: requestId,
    };
  }

  return null;
}
