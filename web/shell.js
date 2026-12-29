// What every page of Opry shares: the notices at the top, the short message at the bottom,
// and the installable shell. Text from the trunk goes in as text, never as markup.

import "/install.js";

const notices = document.getElementById("notices");
const said = document.getElementById("status");
const shown = new Map(); // a notice's name -> its element, in the order they were added

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

/** One line that opens to the whole sentence: the page says it, without filling the screen. */
function fold(summary, words) {
  const notice = element("details", "", "notice");
  notice.append(element("summary", summary), element("p", words));
  return notice;
}

function trouble(title, words, link) {
  const notice = element("div", "", "notice bad");
  notice.setAttribute("role", "alert");
  notice.append(element("b", title), words);
  if (link) {
    const go = element("a", link.words);
    go.href = link.href;
    notice.append(" ", go);
  }
  return notice;
}

function show(name, notice) {
  if (!notices) return;
  const old = shown.get(name);
  if (!notice) {
    old?.remove();
    shown.delete(name);
  } else if (!old) {
    shown.set(name, notice);
    notice.classList.contains("bad") ? notices.prepend(notice) : notices.append(notice);
  }
}

// ---- the two things Opry must say plainly on every page ----

async function standing() {
  if (location.protocol !== "https:" && !["localhost", "127.0.0.1"].includes(location.hostname)) {
    show("https", fold("This page is not using HTTPS", "Anything typed here could be read on your network. Opry still works."));
  }
  try {
    const response = await fetch("/api/v1/info", { cache: "no-store", signal: AbortSignal.timeout(8000) });
    if (response.status === 401) {
      location.replace("/signin");
      return;
    }
    const info = response.ok ? await response.json() : null;
    if (info && !info.sign_in) {
      show("sign-in", fold("Testing: sign-in is off", "Anyone on this network can open Opry's pages and use them."));
    }
    answering(Boolean(info));
  } catch {
    answering(false);
  }
  await loadCallerProfile();
}

async function loadCallerProfile() {
  try {
    const res = await fetch("/api/v1/me", { cache: "no-store", signal: AbortSignal.timeout(8000) });
    if (res.status === 401) {
      location.replace("/signin");
      return;
    }
    if (!res.ok) return;
    const me = await res.json();
    window.opryMe = me;
    const caps = me.capabilities || {};
    for (const node of document.querySelectorAll("[data-require-cap]")) {
      const cap = node.getAttribute("data-require-cap");
      node.hidden = !caps[cap];
    }
    if (me.auth_mode === "required" && !caps.manage_integrations) {
      for (const tab of document.querySelectorAll('nav.tabs a[href="/integrations"]')) {
        tab.hidden = true;
      }
    }
    window.dispatchEvent(new CustomEvent("opry-me", { detail: me }));
  } catch (err) {
    console.warn("Could not load caller profile:", err?.message || err);
  }
}

function answering(yes) {
  show("answering", yes ? null : trouble("Opry is not answering.", "Trying again…"));
}
// A page that listens to the trunk tells the shell when the line drops and comes back.
window.addEventListener("opry-answering", (event) => answering(event.detail));
window.addEventListener("offline", () => answering(false));
window.addEventListener("online", () => {
  standing();
  browser();
});

// ---- the household browser: said only when something is wrong ----

let browserTimer;
async function browser() {
  clearTimeout(browserTimer);
  if (document.hidden) return;
  let failed = false;
  try {
    const response = await fetch("/api/browser/status", { cache: "no-store", signal: AbortSignal.timeout(8000) });
    failed = response.ok && (await response.json()).service === "failed";
  } catch {
    // An Opry that cannot be reached is reported above.
  }
  const here = location.pathname === "/settings";
  show("browser", failed && !here ? trouble("The household browser is not answering.", "Books and websites cannot play until it does.", { href: "/settings", words: "See Settings" }) : null);
  browserTimer = setTimeout(browser, 15000);
}
document.addEventListener("visibilitychange", browser);

// ---- the short message above the tabs ----

// Only the floating message steps aside; a page's own status line is left to that page.
if (said?.classList.contains("toast")) {
  let fade;
  new MutationObserver(() => {
    clearTimeout(fade);
    const words = said.textContent;
    // Something still under way stays until it ends; a result steps aside by itself.
    if (words && !/(…|\.\.\.)$/.test(words)) fade = setTimeout(() => (said.textContent = ""), 7000);
  }).observe(said, { childList: true, characterData: true, subtree: true });
  said.addEventListener("click", () => (said.textContent = ""));
}

standing();
browser();

if ("serviceWorker" in navigator && window.isSecureContext) {
  navigator.serviceWorker.register("/sw.js").catch((err) => {
    // Offline shell caching is optional; log diagnostics without breaking page use.
    console.warn("Service worker registration unavailable:", err?.message || err);
  });
}
