import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as esbuild from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const srcDir = path.join(__dirname, "src");
const distDir = path.join(__dirname, "dist");
const keyFile = path.join(__dirname, "chromium-public-key.spki.b64");
const pkgJson = JSON.parse(fs.readFileSync(path.join(__dirname, "package.json"), "utf8"));
const EXT_VERSION = pkgJson.version || "0.2.0";

function getOrCreateDeterministicChromiumKey() {
  let keyB64;
  if (fs.existsSync(keyFile)) {
    keyB64 = fs.readFileSync(keyFile, "utf8").trim();
  } else {
    const { publicKey } = crypto.generateKeyPairSync("rsa", {
      modulusLength: 2048,
      publicKeyEncoding: { type: "spki", format: "der" },
      privateKeyEncoding: { type: "pkcs8", format: "pem" },
    });
    keyB64 = publicKey.toString("base64");
    fs.writeFileSync(keyFile, `${keyB64}\n`, "utf8");
  }

  const der = Buffer.from(keyB64, "base64");
  const hash = crypto.createHash("sha256").update(der).digest();
  let extId = "";
  for (let i = 0; i < 16; i++) {
    const byte = hash[i];
    extId += String.fromCharCode(97 + ((byte >> 4) & 0x0f));
    extId += String.fromCharCode(97 + (byte & 0x0f));
  }
  return { keyB64, extId };
}

const YOUTUBE_MATCHES = ["*://*.youtube.com/*", "*://*.youtube-nocookie.com/*"];
const ALL_URLS_MATCHES = ["<all_urls>"];

function buildManifests(keyB64) {
  const mv3 = {
    manifest_version: 3,
    name: "Deadbolt",
    version: EXT_VERSION,
    description: "Deadbolt website, YouTube channel, PiP, and fail-closed browser heartbeat enforcer.",
    key: keyB64,
    permissions: ["nativeMessaging", "tabs", "storage", "webNavigation", "alarms"],
    host_permissions: ALL_URLS_MATCHES,
    action: {
      default_popup: "popup.html",
      default_title: "Deadbolt",
    },
    background: {
      service_worker: "background.js",
    },
    content_scripts: [
      {
        matches: YOUTUBE_MATCHES,
        js: ["yt-main.js"],
        run_at: "document_start",
        world: "MAIN",
        all_frames: true,
      },
      {
        matches: YOUTUBE_MATCHES,
        js: ["yt-isolated.js"],
        run_at: "document_start",
        world: "ISOLATED",
        all_frames: true,
      },
      {
        matches: ALL_URLS_MATCHES,
        js: ["site-main.js"],
        run_at: "document_start",
        world: "MAIN",
        all_frames: true,
      },
      {
        matches: ALL_URLS_MATCHES,
        js: ["site-isolated.js"],
        run_at: "document_start",
        world: "ISOLATED",
        all_frames: true,
      },
    ],
    web_accessible_resources: [
      {
        resources: ["blocked.html", "blocked.js", "blocked.css"],
        matches: ALL_URLS_MATCHES,
      },
    ],
  };

  const mv2Base = {
    manifest_version: 2,
    name: "Deadbolt",
    version: EXT_VERSION,
    description: "Deadbolt website, YouTube channel, PiP, and fail-closed browser heartbeat enforcer.",
    permissions: ["nativeMessaging", "tabs", "storage", "webNavigation", ...ALL_URLS_MATCHES],
    browser_action: {
      default_popup: "popup.html",
      default_title: "Deadbolt",
    },
    background: {
      scripts: ["background.js"],
      persistent: true,
    },
    content_scripts: [
      {
        matches: YOUTUBE_MATCHES,
        js: ["yt-isolated.js"],
        run_at: "document_start",
        all_frames: true,
      },
      {
        matches: ALL_URLS_MATCHES,
        js: ["site-isolated.js"],
        run_at: "document_start",
        all_frames: true,
      },
    ],
    web_accessible_resources: [
      "yt-main.js",
      "site-main.js",
      "blocked.html",
      "blocked.js",
      "blocked.css",
    ],
  };

  const chromiumMv2 = {
    ...mv2Base,
    key: keyB64,
  };

  const geckoMv2 = {
    ...mv2Base,
    content_scripts: [
      {
        matches: YOUTUBE_MATCHES,
        js: ["yt-main.js"],
        run_at: "document_start",
        world: "MAIN",
        all_frames: true,
      },
      ...mv2Base.content_scripts,
    ],
    browser_specific_settings: {
      gecko: {
        id: "deadbolt@deadbolt.invalid",
        strict_min_version: "128.0",
        data_collection_permissions: {
          required: ["none"],
        },
      },
    },
  };

  return {
    "chromium-mv3": mv3,
    "chromium-mv2": chromiumMv2,
    "gecko-mv2": geckoMv2,
  };
}

async function main() {
  const { keyB64, extId } = getOrCreateDeterministicChromiumKey();
  const manifests = buildManifests(keyB64);

  for (const [target, manifest] of Object.entries(manifests)) {
    const outDir = path.join(distDir, target);
    fs.mkdirSync(outDir, { recursive: true });

    await esbuild.build({
      entryPoints: [
        path.join(srcDir, "background.ts"),
        path.join(srcDir, "yt-main.ts"),
        path.join(srcDir, "yt-isolated.ts"),
        path.join(srcDir, "site-main.ts"),
        path.join(srcDir, "site-isolated.ts"),
        path.join(srcDir, "blocked.ts"),
        path.join(srcDir, "popup.ts"),
      ],
      outdir: outDir,
      bundle: true,
      format: "iife",
      target: "es2022",
      platform: "browser",
      sourcemap: false,
      minify: false,
    });

    fs.copyFileSync(path.join(srcDir, "blocked.html"), path.join(outDir, "blocked.html"));
    fs.copyFileSync(path.join(srcDir, "blocked.css"), path.join(outDir, "blocked.css"));
    fs.copyFileSync(path.join(srcDir, "popup.html"), path.join(outDir, "popup.html"));
    fs.copyFileSync(path.join(srcDir, "popup.css"), path.join(outDir, "popup.css"));
    fs.writeFileSync(
      path.join(outDir, "manifest.json"),
      JSON.stringify(manifest, null, 2) + "\n",
      "utf8"
    );
  }

  console.log(`Built 3 extension targets. Pinned Chromium Extension ID: ${extId}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
