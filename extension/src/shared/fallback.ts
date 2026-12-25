import {
  classifyYoutubeUrl,
  evaluateYoutubeAccess,
  type FilterContext,
  type YoutubeRule,
} from "./rules.ts";

export const FAIL_CLOSED_TIMEOUT_MS = 2000;

export interface TimerHost {
  setTimeout(cb: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

/**
 * Coordinates the 2-second fail-closed fallback on /watch, /shorts, /live, /@handle, and /embed/*
 * when no canonical UC... channel ID resolves in time.
 */
export class FailClosedGuard {
  private timerHandle: unknown = null;
  private blocked = false;
  private latestRule: YoutubeRule | null | undefined = null;
  private latestCtx: FilterContext | null = null;
  private readonly timerHost: TimerHost;
  private readonly isHidden: () => boolean;
  private readonly onBlock: (reason: string) => void;
  private readonly onAllow: () => void;
  private readonly onPending: () => void;

  constructor(opts: {
    timerHost?: TimerHost;
    isHidden?: () => boolean;
    onBlock: (reason: string) => void;
    onAllow: () => void;
    onPending: () => void;
  }) {
    this.timerHost = opts.timerHost ?? {
      setTimeout: (cb, ms) => globalThis.setTimeout(cb, ms),
      clearTimeout: (h) => globalThis.clearTimeout(h as ReturnType<typeof setTimeout>),
    };
    this.isHidden =
      opts.isHidden ??
      (() => typeof document !== "undefined" && document.visibilityState === "hidden");
    this.onBlock = opts.onBlock;
    this.onAllow = opts.onAllow;
    this.onPending = opts.onPending;
  }

  clearTimer(): void {
    if (this.timerHandle !== null) {
      this.timerHost.clearTimeout(this.timerHandle);
      this.timerHandle = null;
    }
  }

  resetForNavigation(): void {
    this.blocked = false;
    this.latestRule = null;
    this.latestCtx = null;
    this.clearTimer();
  }

  evaluate(rule: YoutubeRule | null | undefined, ctx: FilterContext): void {
    this.latestRule = rule;
    this.latestCtx = ctx;
    if (!rule) {
      this.clearTimer();
      this.blocked = false;
      this.onAllow();
      return;
    }

    const decision = evaluateYoutubeAccess(rule, ctx);
    if (decision.action === "block") {
      this.clearTimer();
      this.blocked = true;
      this.onBlock(decision.reason);
      return;
    }

    if (decision.action === "allow") {
      this.clearTimer();
      this.blocked = false;
      this.onAllow();
      return;
    }

    // Pending canonical UC... resolution
    this.onPending();
    if (this.isHidden()) {
      // Defer/pause the 2s fail-closed timer while the tab is hidden (e.g. MMB background tab)
      this.clearTimer();
      return;
    }
    if (this.timerHandle === null && !this.blocked) {
      const classified = classifyYoutubeUrl(ctx.url);
      if (
        classified.pageType === "watch" ||
        classified.pageType === "shorts" ||
        classified.pageType === "live" ||
        classified.pageType === "channel" ||
        classified.pageType === "handle" ||
        classified.pageType === "embed"
      ) {
        this.timerHandle = this.timerHost.setTimeout(() => {
          this.timerHandle = null;
          if (this.isHidden() || !this.latestCtx) return;
          const lateDecision = evaluateYoutubeAccess(this.latestRule, this.latestCtx);
          const lateClassified = classifyYoutubeUrl(this.latestCtx.url);
          if (lateDecision.action !== "allow") {
            this.blocked = true;
            this.onBlock(
              lateDecision.action === "block"
                ? lateDecision.reason
                : `Timed out (2s) waiting for verified canonical UC... channel ID on ${lateClassified.pageType}`
            );
          }
        }, FAIL_CLOSED_TIMEOUT_MS);
      }
    }
  }
}
