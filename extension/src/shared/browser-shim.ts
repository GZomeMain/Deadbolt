// Unified browser API shim for Chromium (MV3 & MV2) and Gecko (Firefox/Zen/LibreWolf/Floorp).
declare const browser: typeof chrome | undefined;

export const api: typeof chrome =
  typeof browser !== "undefined" ? browser : chrome;

export function getExtensionId(): string {
  try {
    return api.runtime?.id || "blocker@local";
  } catch {
    return "blocker@local";
  }
}

export function storageGet(keys: string[]): Promise<Record<string, unknown>> {
  return new Promise((resolve) => {
    try {
      const maybePromise = (
        api.storage.local.get as unknown as (
          k: string[],
          cb?: (res: Record<string, unknown>) => void
        ) => Promise<Record<string, unknown>> | void
      )(keys, (res) => resolve(res ?? {}));
      if (maybePromise && typeof maybePromise.then === "function") {
        maybePromise.then((res) => resolve(res ?? {})).catch(() => resolve({}));
      }
    } catch {
      resolve({});
    }
  });
}

export function storageSet(items: Record<string, unknown>): Promise<void> {
  return new Promise((resolve) => {
    try {
      const maybePromise = (
        api.storage.local.set as unknown as (
          v: Record<string, unknown>,
          cb?: () => void
        ) => Promise<void> | void
      )(items, () => resolve());
      if (maybePromise && typeof maybePromise.then === "function") {
        maybePromise.then(() => resolve()).catch(() => resolve());
      }
    } catch {
      resolve();
    }
  });
}
