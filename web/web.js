// Web: any site Opry has no integration for, opened by its address in the household browser.
// The browser's own stream addresses on this page are drawn by app.js.
import { protectedView } from "/browser-link.js";
import { bindAddressBar, poolPath, siteSettings } from "/browser-sessions.js";
siteSettings();
const field = document.getElementById("address");
const problem = document.getElementById("open-error");

if (protectedView) {
  const link = document.createElement("a");
  link.href = poolPath("/browser");
  link.textContent = "Open the protected browser";
  field.form.replaceWith(link);
} else bindAddressBar(field, async address => {
  problem.textContent = "";
  try {
    const response = await fetch(poolPath("/api/browser"), {
      method: "POST",
      redirect: "error",
      cache: "no-store",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ action: "open", address }),
    });
    if (!response.ok) throw new Error("no browser");
    location.assign(poolPath("/browser"));
  } catch {
    problem.textContent = "The household browser is unavailable. Check it under Settings and try again.";
  }
});
