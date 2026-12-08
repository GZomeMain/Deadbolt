import { api, storageGet } from "./shared/browser-shim";
import { isSafeHttpUrl } from "./shared/restore";
import { isRuleLocked, type EffectiveRule } from "./shared/rules";

const params = new URLSearchParams(location.search);
const reason = params.get("reason");
const blockedUrl = params.get("url");

const reasonEl = document.getElementById("reason");
const urlEl = document.getElementById("target-url");

if (reasonEl && reason) {
  reasonEl.textContent = reason;
}
if (urlEl && blockedUrl) {
  urlEl.textContent = blockedUrl;
}

function tryRestoreIfUnlocked(rule: unknown): void {
  if (!isRuleLocked(rule as EffectiveRule | null | undefined) && isSafeHttpUrl(blockedUrl)) {
    window.location.replace(blockedUrl);
  }
}

storageGet(["activeRule"]).then((data) => {
  tryRestoreIfUnlocked(data.activeRule);
});

api.storage.onChanged.addListener((changes, area) => {
  if (area !== "local") return;
  if (changes.activeRule) {
    tryRestoreIfUnlocked(changes.activeRule.newValue);
  }
});
