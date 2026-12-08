import type {
  BlockProfileSummary,
  EffectiveRule,
  HbClientMessage,
  RoutinePhase,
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
        req.duration_secs > MAX_QUICK_LOCK_SECS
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
    return {
      type: "start_quick_lock",
      duration_secs: Math.floor(req.duration_secs),
      request_id: requestId,
    };
  }

  return null;
}
