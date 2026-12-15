// Runs in page MAIN world on all URLs to block Web Picture-in-Picture APIs when enabled.

(function initDeadboltSiteMain() {
  const w = window as unknown as Record<string, unknown>;
  if (w.__deadboltSiteMainActive) return;
  w.__deadboltSiteMainActive = true;

  const PIP_ATTR = "data-deadbolt-block-pip";
  let blockPip = document.documentElement?.getAttribute(PIP_ATTR) === "1";

  function enforceOnExistingVideos(): void {
    if (!blockPip) return;
    try {
      document.querySelectorAll("video").forEach((v) => {
        try {
          (v as HTMLVideoElement).disablePictureInPicture = true;
        } catch {
          // Ignore
        }
      });
    } catch {
      // Ignore
    }
    try {
      if (document.pictureInPictureElement && typeof document.exitPictureInPicture === "function") {
        document.exitPictureInPicture().catch(() => {});
      }
    } catch {
      // Ignore
    }
  }

  function setPipBlocked(next: boolean): void {
    blockPip = next;
    if (blockPip) {
      enforceOnExistingVideos();
    }
  }

  window.addEventListener("message", (ev) => {
    if (ev.source !== window || !ev.data || ev.data.source !== "deadbolt-site-isolated") {
      return;
    }
    if (typeof ev.data.blockPip === "boolean") {
      setPipBlocked(ev.data.blockPip);
    }
  });

  if (typeof MutationObserver !== "undefined" && document.documentElement) {
    const attrObs = new MutationObserver(() => {
      const attrVal = document.documentElement?.getAttribute(PIP_ATTR) === "1";
      setPipBlocked(attrVal);
    });
    attrObs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: [PIP_ATTR],
    });
  }

  if (typeof HTMLVideoElement !== "undefined" && HTMLVideoElement.prototype) {
    const proto = HTMLVideoElement.prototype as HTMLVideoElement & {
      requestPictureInPicture?: () => Promise<PictureInPictureWindow>;
    };
    const origRequestPip = proto.requestPictureInPicture;
    if (typeof origRequestPip === "function") {
      proto.requestPictureInPicture = function (...args: []) {
        if (blockPip) {
          return Promise.reject(
            new DOMException("Picture-in-Picture is blocked by Deadbolt.", "NotAllowedError")
          );
        }
        return origRequestPip.apply(this, args);
      };
    }
  }

  const docPip = (
    window as unknown as {
      documentPictureInPicture?: {
        requestWindow?: (...args: unknown[]) => Promise<Window>;
      };
    }
  ).documentPictureInPicture;
  if (docPip && typeof docPip.requestWindow === "function") {
    const origRequestWindow = docPip.requestWindow.bind(docPip);
    docPip.requestWindow = function (...args: unknown[]) {
      if (blockPip) {
        return Promise.reject(
          new DOMException("Document Picture-in-Picture is blocked by Deadbolt.", "NotAllowedError")
        );
      }
      return origRequestWindow(...args);
    };
  }

  document.addEventListener(
    "enterpictureinpicture",
    (ev) => {
      if (!blockPip) return;
      if (ev.target instanceof HTMLVideoElement) {
        try {
          ev.target.disablePictureInPicture = true;
        } catch {
          // Ignore
        }
      }
      if (typeof document.exitPictureInPicture === "function") {
        document.exitPictureInPicture().catch(() => {});
      }
    },
    true
  );

  document.addEventListener(
    "play",
    (ev) => {
      if (blockPip && ev.target instanceof HTMLVideoElement) {
        try {
          ev.target.disablePictureInPicture = true;
        } catch {
          // Ignore
        }
      }
    },
    true
  );

  if (blockPip) {
    enforceOnExistingVideos();
  }
})();
