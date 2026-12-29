// One household browser plays several titles at once, each in its own tab. A lane is one
// listening session: one tab with its own sound. There is one sign-in, so reading a catalog,
// signing in and syncing never name a lane; only a call or a link about one tab does.
const first = "browser-trial"; // where a parent browses; it needs no name in an address

/** Send only web addresses to the selected tab. Never search for a mistyped address. */
export function bindAddressBar(input, open) {
  input.oninput = () => input.setCustomValidity("");
  input.form.onsubmit = event => {
    event.preventDefault();
    const text = input.value.trim();
    const explicit = /^[a-z][a-z0-9+.-]*:\/\//i.test(text);
    let url;
    try {
      if (!text || /[\\\u0000-\u001f]/.test(text) || /^\/(?!\/)/.test(text)) throw new Error();
      url = new URL(explicit ? text : "https://" + text.replace(/^\/\//, ""));
      if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) throw new Error();
    } catch {
      input.setCustomValidity("Enter a web address such as example.com, without a username or password.");
      input.reportValidity();
      return;
    }
    input.value = "";
    open(url.href);
  };
  input.form.removeAttribute("inert");
}

/** A lane's name as the pages keep it: nothing for the first lane. */
export function laneOf(id) {
  return !id || id === first ? null : id;
}

/** Unassigned tabs and a freshly erased browser belong to this same pool. */
export function primaryLane(lane) {
  const primary = lane?.replace(/-\d+$/, "");
  return primary === "browser" ? null : laneOf(primary);
}

/** The path, naming the lane when it is not the first. */
export function inSession(path, lane) {
  if (!laneOf(lane)) return path;
  const url = new URL(path, location.href);
  url.searchParams.set("session", lane);
  return url.pathname + url.search + url.hash;
}

/** Leave the pool on the URL so reload, sign-in and sync all use the same profile. */
export function poolPath(path) {
  return inSession(path, new URLSearchParams(location.search).get("session"));
}

export function siteSettings() {
  const link = document.createElement("a");
  link.href = poolPath("/settings#security");
  link.textContent = "Security & privacy";
  link.className = "button";
  document.querySelector("main").prepend(link);
}

/** The lanes in use now, each with the Collection title that holds it. */
async function browserSessions() {
  const response = await fetch("/api/browser/sessions", {cache:"no-store"});
  return response.ok ? response.json() : [];
}

/**
 * Hands on the lanes in use each time the returned function is called, and when the page comes
 * back into view. One question is out at a time; a call during it asks once more afterwards.
 */
export function watchSessions(use) {
  let asked = false, stale = false;
  async function refresh() {
    if (asked) { stale = true; return; }
    asked = true;
    try {
      use(await browserSessions());
    } catch {
      // An Opry that cannot answer keeps the last list; the shell says it is not answering.
    }
    asked = false;
    if (stale) { stale = false; refresh(); }
  }
  document.addEventListener("visibilitychange", () => { if (!document.hidden) refresh(); });
  return refresh;
}
