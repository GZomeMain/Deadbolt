// Unified browser API shim for Chromium (MV3 & MV2) and Gecko (Firefox/Zen/LibreWolf/Floorp).
declare const browser: typeof chrome | undefined;

export const api: typeof chrome =
  typeof browser !== "undefined" ? browser : chrome;

export function getExtensionId(): string {
  try {
    return api.runtime?.id || "deadbolt@deadbolt.invalid";
  } catch {
    return "deadbolt@deadbolt.invalid";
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

export function sendRuntimeMessage<T = unknown>(msg: unknown): Promise<T | null> {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (val: T | null) => {
      if (!settled) {
        settled = true;
        resolve(val);
      }
    };
    try {
      if (typeof browser !== "undefined") {
        Promise.resolve((api.runtime.sendMessage as unknown as (m: unknown) => Promise<T>)(msg))
          .then((res) => finish((res as T) ?? null))
          .catch(() => finish(null));
      } else {
        const maybePromise = (
          api.runtime.sendMessage as unknown as (
            m: unknown,
            cb?: (res: T) => void
          ) => Promise<T> | void
        )(msg, (res) => {
          void api.runtime?.lastError;
          finish((res as T) ?? null);
        });
        if (maybePromise && typeof (maybePromise as Promise<T>).then === "function") {
          (maybePromise as Promise<T>)
            .then((res) => finish((res as T) ?? null))
            .catch(() => finish(null));
        }
      }
    } catch {
      finish(null);
    }
  });
}
