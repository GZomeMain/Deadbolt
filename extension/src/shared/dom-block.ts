/** Replaces an embedded iframe's document contents using safe DOM APIs (no innerHTML). */
export function renderBlockedIframeDom(headingText: string, reason: string): void {
  const root = document.documentElement;
  if (!root) return;

  const head = document.createElement("head");
  const title = document.createElement("title");
  title.textContent = "Blocked by Deadbolt";
  head.appendChild(title);

  const body = document.createElement("body");
  body.style.cssText =
    "margin:0;background:#111318;color:#f3f4f6;font-family:system-ui,sans-serif;display:flex;align-items:center;justify-content:center;height:100vh;text-align:center;padding:16px;box-sizing:border-box;";

  const box = document.createElement("div");

  const heading = document.createElement("h2");
  heading.style.cssText = "margin:0 0 8px;font-size:18px;color:#f87171;";
  heading.textContent = headingText;

  const desc = document.createElement("p");
  desc.style.cssText = "margin:0;font-size:13px;color:#9ca3af;";
  desc.textContent = reason;

  box.append(heading, desc);
  body.appendChild(box);
  root.replaceChildren(head, body);
}
