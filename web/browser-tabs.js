// The household browser's open tabs, on the browser view. Every listening session is a
// tab: a parent looks at any of them from here, and closes one. A tab's title comes from a
// website, so it goes in as text. The list is asked for again every two seconds while the page
// is in view, and not at all while it is hidden.
import { inSession, laneOf, primaryLane } from "/browser-sessions.js";
import { bindNowPlaying } from "/now-playing.js";
const el = (id) => document.getElementById(id);
const list = el("tabs");
const said = el("tab-status");
const question = el("tab-confirm");
const rows = new Map(); // a tab's number -> its row
let order = "";
let timer;
let pending;
let busy = false;
let closing = null; // the row whose tab the page is asking about
let actions;
let media;

const megabytes = (n) => `${n} MB`;

// A parent who folds the list away keeps it folded on this phone. Nothing else is kept.
const panel = el("tabs-panel");
const FOLDED = "opry-tabs-folded";
try {
  panel.open = localStorage.getItem(FOLDED) !== "yes";
} catch {
  // A phone that keeps nothing shows the list open.
}
panel.addEventListener("toggle", () => {
  try {
    if (panel.open) localStorage.removeItem(FOLDED);
    else localStorage.setItem(FOLDED, "yes");
  } catch {
    // Nothing to do: the list is open again on the next visit.
  }
});
const nameOf = (tab) => tab.title || "Untitled tab";
/** A tab’s name, short enough to say in one line. */
const briefly = (tab) => (nameOf(tab).length > 48 ? nameOf(tab).slice(0, 47).trimEnd() + "…" : nameOf(tab));

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

/** Changes a node's text only when it differs, so a screen reader is not told twice. */
function put(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

/** How many streams are in use, and the browser's memory when it can be read. */
function usage(found) {
  const streams = found?.streams;
  const memory = found?.memory;
  const parts = [];
  if (streams) parts.push(`Streams: ${streams.in_use} of ${streams.limit} in use`);
  if (memory?.used_mb != null) {
    parts.push("Browser memory: " + megabytes(memory.used_mb) + (memory.limit_mb == null ? "" : " of " + megabytes(memory.limit_mb)));
  }
  return parts.join(" · ");
}

function make(tab) {
  const row = { tab, item: element("li"), open: element("button", "", "tab-open"), close: element("button", "Close", "plain") };
  row.name = element("span", "", "tab-name");
  row.facts = element("span", "", "tab-facts");
  row.open.type = row.close.type = "button";
  row.open.append(row.name, row.facts);
  row.open.addEventListener("click", () => show(row));
  row.close.addEventListener("click", () => ask(row));
  row.item.append(row.open, row.close);
  return row;
}

/** One row: the page's title, the Collection title playing there, and how the tab stands. */
function fill(row, tab) {
  row.tab = tab;
  const name = nameOf(tab);
  put(row.name, name);
  // The short facts come first: a long title is cut off at the edge of a phone.
  const facts = [tab.showing ? "Showing" : "", tab.memory_mb == null ? "" : megabytes(tab.memory_mb), tab.label].filter(Boolean).join(" · ");
  const drawn = JSON.stringify([facts, Boolean(tab.audible)]);
  if (row.drawn !== drawn) {
    row.drawn = drawn;
    row.facts.replaceChildren(...(tab.audible ? [element("span", "Playing", "pill ok")] : []), element("span", facts, "tab-words"));
  }
  if (tab.showing) row.open.setAttribute("aria-current", "true");
  else row.open.removeAttribute("aria-current");
  const label = "Close the tab " + name;
  if (row.close.getAttribute("aria-label") !== label) row.close.setAttribute("aria-label", label);
}

function draw(found) {
  const tabs = found?.tabs ?? [];
  put(el("tab-count"), tabs.length ? String(tabs.length) : "");
  put(el("usage"), usage(found));
  put(el("tabs-empty"), tabs.length ? "" : found ? "No tabs are open. The browser may be asleep or still starting." : "The list of tabs is unavailable.");
  for (const tab of tabs) {
    if (!rows.has(tab.id)) rows.set(tab.id, make(tab));
    fill(rows.get(tab.id), tab);
  }
  const seen = new Set(tabs.map((tab) => tab.id));
  for (const id of [...rows.keys()].filter((id) => !seen.has(id))) rows.delete(id);
  if (closing && !seen.has(closing.tab.id)) settle();
  const now = tabs.map((tab) => tab.id).join(",");
  if (now === order) return;
  // Rows move only when a tab opened or closed; a row that stays keeps the finger or the focus on it.
  order = now;
  const held = document.activeElement;
  list.replaceChildren(...tabs.map((tab) => rows.get(tab.id).item));
  list.hidden = !tabs.length;
  if (held && held !== document.activeElement && list.contains(held)) held.focus();
}

// A website's tab title can include private text. Only publish a Collection label for the audible lane.
function describeAudio(tabs) {
  if (el("private-listen").checked) {
    media.update({ title: "Private listening" });
    return;
  }
  const tab = tabs?.find(t => t.placed && t.audible && t.lane && laneOf(t.lane) === actions.session());
  if (!tab?.title_id || !tab.label) {
    media.update({ title: "Browser audio" });
    return;
  }
  const id = tab.title_id;
  media.update({ id, title: tab.label, cover_url: "/api/collection/" + encodeURIComponent(id) + "/cover" });
}

async function refresh() {
  clearTimeout(timer);
  pending?.abort();
  if (document.hidden) return;
  const request = new AbortController();
  pending = request;
  const deadline = setTimeout(() => request.abort(), 5000);
  let found = null;
  try {
    const response = await fetch(inSession("/api/browser/tabs", actions.session()), { cache: "no-store", signal: request.signal });
    if (response.status === 401 || response.status === 403) actions.denied(response.status);
    if (response.ok) found = await response.json();
  } catch {
    // An Opry that cannot be reached has no list to show; the shell says it is not answering.
  } finally {
    clearTimeout(deadline);
  }
  if (pending !== request || document.hidden) return;
  describeAudio(found?.tabs);
  draw(found);
  timer = setTimeout(refresh, 2000);
}

/** Runs one tap on the list. A second tap waits for the first to end. */
async function run(row, task) {
  if (busy) return;
  busy = true;
  row.open.setAttribute("aria-busy", "true");
  try {
    said.textContent = await task(row.tab);
  } catch (error) {
    said.textContent = error.message;
  } finally {
    busy = false;
    row.open.removeAttribute("aria-busy");
  }
  await refresh();
}

/** Shows or closes one tab from the list. The browser is briefly busy as a page loads, so a refusal is tried again. */
export async function tabAction(tab, action) {
  for (let tries = 1; ; tries++) {
    const response = await actions.send({action, tab:tab.id}, tab.lane ?? primaryLane(actions.session()));
    if (response.ok) {
      const answer = await response.json();
      if (answer.unsupported) throw new Error("This installation’s browser cannot switch tabs.");
      return answer;
    }
    if (response.status !== 409) throw new Error("The browser is unavailable. Check the source in Opry and try again.");
    if (tries === 4) throw new Error("The browser is busy. Try again in a moment.");
    await new Promise(done => setTimeout(done, 500));
  }
}

function show(row) {
  settle();
  return run(row, async (tab) => {
    await actions.show(tab);
    return `Now showing: ${briefly(tab)}`;
  });
}

// Closing asks once, on the page, with a way back.
function ask(row) {
  closing = row;
  const playing = row.tab.label ? ` ${row.tab.label} stops playing.` : row.tab.audible ? " Its sound stops." : "";
  el("tab-question").textContent = `Close the tab “${briefly(row.tab)}”?${playing}`;
  question.hidden = false;
  el("tab-keep").focus();
}

function settle() {
  closing = null;
  el("tab-question").textContent = "";
  question.hidden = true;
}

export function forgetTabs() {
  pending?.abort();
  pending = null;
  clearTimeout(timer);
  draw(null);
  said.textContent = "";
}

el("tab-keep").addEventListener("click", () => {
  const row = closing;
  settle();
  row?.close.focus();
});

el("tab-sure").addEventListener("click", async () => {
  if (busy) return; // the tap before this one is still under way
  const row = closing;
  settle();
  if (!row) return;
  await run(row, async (tab) => ((await actions.close(tab)) ? "Tab closed." : "The browser keeps its last tab open."));
  // The row and its buttons are gone: the keyboard goes to the tab now showing.
  const next = [...rows.values()].find((other) => other.tab.showing) ?? rows.values().next().value;
  next?.open.focus();
});

/**
 * Starts the list. `show` and `close` are given a tab from the list and do the work in the
 * browser; `close` answers whether the tab was closed. Either may throw what to tell the parent.
 */
export function watchTabs(does) {
  actions = does;
  does.speaker.addEventListener("playing", () => {
    describeAudio(document.hidden ? [] : [...rows.values()].map(row => row.tab));
  });
  media = bindNowPlaying(does.speaker);
  el("private-listen").addEventListener("change", () => {
    media.clear();
    describeAudio([]);
  });
  window.addEventListener("pagehide", media.clear);
  document.addEventListener("visibilitychange", () => document.hidden ? forgetTabs() : refresh());
  window.addEventListener("pageshow", (event) => {
    if (event.persisted) refresh(); // back to a page the phone had kept
  });
  window.addEventListener("pagehide", forgetTabs);
  refresh();
}
