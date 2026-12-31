// The household's sources and their stream addresses, on the Web page and in Settings. Plain
// JavaScript, no framework. The
// page shows the trunk's live state and sends a parent's choices to it. Every piece of text
// from the trunk goes in as text, never as markup.
//
// Starting a speaker directly from this view is not shown; the trunk's controller endpoints remain available.

import { inSession } from "/browser-sessions.js";

const state = { roots: [], loaded: false };
const toast = document.getElementById("status");

/** Builds an element. Children that are strings become text nodes. */
function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (key === "class") el.className = value;
    else if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
    else if (value === true) el.setAttribute(key, "");
    else if (value !== false && value != null) el.setAttribute(key, value);
  }
  for (const child of children.flat()) {
    if (child != null && child !== false) el.append(child);
  }
  return el;
}

/** One of Opry's icons, copied from the page's own templates. */
function icon(name) {
  return document.getElementById(`icon-${name}`).content.firstElementChild.cloneNode(true);
}

async function call(method, path, body) {
  const response = await fetch(`/api/v1${path}`, {
    method,
    headers: body === undefined ? {} : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(10000),
  });
  if (response.ok) return response.status === 204 ? null : response.json();
  let words = `Opry answered ${response.status}`;
  try {
    words = (await response.json()).error || words;
  } catch {
    // The answer had no words in it.
  }
  throw new Error(words);
}

/** Runs one action. What went wrong is said in the open sheet, or above the tabs. */
async function attempt(action, line = toast) {
  try {
    await action();
    if (line !== toast) line.textContent = "";
    return true;
  } catch (error) {
    line.textContent = error.message;
    return false;
  }
}

// ---- what a root's state means, in plain words ----

function listeners(root) {
  return root.branches.filter((branch) => branch.listener).length;
}

function describe(root) {
  if (!root.enabled) return { tone: "", pill: "Switched off", detail: "It plays silence and is never started." };
  if (root.needs === "not_running") {
    return root.kind === "tone" ? { tone: "", pill: "Starting…", detail: "" } : { tone: "bad", pill: "Needs you", detail: "It is not running." };
  }
  if (root.needs === "nothing_to_play" && root.kind === "browser") return { tone: "", pill: "Waiting", detail: "Waiting for a player." };
  if (root.needs === "nothing_to_play") return { tone: "warn", pill: "Needs you", detail: "Nothing is ready to play." };
  const heard = listeners(root);
  if (root.state === "playing") {
    return { tone: "ok", pill: "Playing", detail: heard ? "A speaker is listening." : "Nobody is listening, so it will pause." };
  }
  if (root.state === "paused") {
    return { tone: "", pill: "Paused", detail: heard ? "A speaker is waiting." : "Nobody is listening." };
  }
  return { tone: "", pill: "Waiting", detail: "" };
}

const KINDS = {
  tone: { name: "Test tone", note: "A steady tone, for trying a speaker." },
  browser: { name: "Browser", note: "A web player on the server. Requires an installed browser root." },
  receiver: { name: "Receiver", note: "A phone or computer sends sound to it.", missing: "Not built yet." },
};

// ---- the page ----

let drawn = "";

function render() {
  if (!state.loaded) return;
  // Cards are redrawn only when something on them changed, so a tap is never pulled away.
  const now = JSON.stringify(state.roots);
  if (now === drawn) return;
  drawn = now;
  // The browser plays each title in a lane of its own. A parent sees the browser once, and a further lane only if it has an address of its own.
  const shown = (root) => !root.further_lane || root.branches.some((branch) => branch.direct);
  const [browsers, others] = [state.roots.filter((root) => root.kind === "browser" && shown(root)), state.roots.filter((root) => root.kind !== "browser")];
  // The browser's sources are on the Web page; the test tone and the rest are in Settings.
  const web = document.getElementById("browser-sources");
  web?.replaceChildren(...(browsers.length ? browsers.map(card) : [h("p", { class: "quiet" }, "This installation has no household browser.")]));
  const main = document.getElementById("sources");
  main?.replaceChildren(...(others.length ? others.map(card) : [h("p", { class: "quiet" }, "No sources here. Add the test tone to try a speaker.")]));
}

/** Tells the shell whether the trunk is answering, so every page says it the same way. */
function answering(yes) {
  window.dispatchEvent(new CustomEvent("opry-answering", { detail: yes }));
}

function card(root) {
  const { tone, pill, detail } = describe(root);
  const actions = [];
  if (root.kind === "browser" && root.enabled && root.connected) {
    actions.push(h("a", { class: "button", href: inSession("/browser", root.id) }, "View browser"));
  }
  if (root.enabled && root.can.includes("pause") && root.state === "playing") {
    actions.push(h("button", { type: "button", onclick: () => command(root, "pause") }, "Pause"));
  }
  if (root.enabled && root.can.includes("play") && root.state === "paused") {
    actions.push(h("button", { type: "button", onclick: () => command(root, "play") }, "Play"));
  }
  if (root.enabled && root.can.includes("next")) actions.push(h("button", { type: "button", onclick: () => command(root, "next") }, "Skip"));
  const addresses = root.branches.filter(branch => branch.direct);
  const none = addresses.length === 0;
  actions.push(h("button", { type: "button", class: none ? "primary" : "", onclick: () => openNewAddress(root.id) }, none ? "Make an address" : "New address"));
  actions.push(h("button", { type: "button", onclick: () => openSource(root.id) }, "Manage"));
  const playing = [root.title, root.artist].filter(Boolean).join(" · ");
  return h(
    "section",
    { class: "card", "data-root": root.id },
    h("div", { class: "card-top" }, h("h3", {}, root.name), h("span", { class: `pill ${tone}` }, pill)),
    detail ? h("p", { class: "hint" }, detail) : null,
    playing ? h("p", { class: "title" }, playing) : null,
    none ? null : h("ul", { class: "addresses" }, addresses.map(addressRow)),
    h("div", { class: "actions" }, actions),
  );
}

/** One stream address on its source's card: open it, or copy it in one tap. */
function addressRow(branch) {
  const name = branch.label || "An address";
  return h(
    "li",
    {},
    h(
      "button",
      { type: "button", class: "address-open", onclick: () => openAddress(branch.id) },
      h("span", { class: "address-name" }, name),
      h("span", { class: "address-state" }, branch.listener ? "A speaker is listening" : "Nobody listening"),
    ),
    h("button", { type: "button", class: "icon-button", "aria-label": `Copy the address for ${name}`, onclick: () => copy(fullAddress(branch.address)) }, icon("copy")),
  );
}

function command(root, cmd) {
  return attempt(() => call("POST", `/roots/${encodeURIComponent(root.id)}/command`, { cmd }));
}

/** The whole address a speaker needs, even when the trunk only knows the path. */
function fullAddress(address) {
  return address.startsWith("/") ? location.origin + address : address;
}

async function copy(text, line = toast) {
  try {
    await navigator.clipboard.writeText(text);
    line.textContent = "Address copied.";
  } catch {
    line.textContent = "This device would not copy it. Open the address, then select and copy it.";
  }
}

// ---- sheets: built once when opened, then only their changing words are kept up to date ----

const sheet = document.getElementById("sheet");
let refresh = null;

function openSheet(title, body, update) {
  const heading = h("h2", { id: "sheet-title" }, title);
  sheet.replaceChildren(h("div", { class: "sheet-body" }, h("div", { class: "sheet-head" }, heading, h("button", { type: "button", onclick: closeSheet }, "Done")), body));
  refresh = () => update(heading);
  refresh();
  if (!sheet.open) sheet.showModal();
}

function closeSheet() {
  refresh = null;
  if (sheet.open) sheet.close();
}

sheet.addEventListener("close", () => {
  refresh = null;
});
sheet.addEventListener("click", (event) => {
  if (event.target === sheet) closeSheet(); // a tap outside the sheet
});

/** A removal asks once, says what will happen, and offers a way back. */
function removal(label, question, action) {
  const keep = h("button", { type: "button" }, "Keep it");
  const sure = h("button", { type: "button", class: "danger-fill", onclick: action }, "Remove");
  const box = h("div", { class: "confirm", role: "group", hidden: true }, h("p", {}, question), h("div", { class: "pair" }, keep, sure));
  const ask = h("button", { type: "button", class: "danger" }, label);
  ask.addEventListener("click", () => {
    box.hidden = false;
    keep.focus();
  });
  keep.addEventListener("click", () => {
    box.hidden = true;
    ask.focus();
  });
  return h("div", { class: "stack" }, h("div", { class: "row" }, ask), box);
}

function openAdd() {
  const problem = h("p", { class: "error", role: "alert" });
  const form = h(
    "form",
    {
      class: "stack",
      onsubmit: async (event) => {
        event.preventDefault();
        const data = new FormData(form);
        const kind = data.get("kind");
        const name = String(data.get("name") || "").trim() || KINDS[kind].name;
        if (await attempt(() => call("POST", "/roots", { name, kind }), problem)) closeSheet();
      },
    },
    h(
      "fieldset",
      { class: "choices" },
      h("legend", {}, "What kind?"),
      Object.entries(KINDS).map(([kind, about], at) =>
        h(
          "label",
          { class: about.missing ? "choice missing" : "choice" },
          h("input", { type: "radio", name: "kind", value: kind, checked: at === 0, disabled: Boolean(about.missing) }),
          about.name,
          h("small", {}, about.missing ? `${about.note} ${about.missing}` : about.note),
        ),
      ),
    ),
    h("label", {}, "Name", h("input", { type: "text", name: "name", maxlength: "80", autocomplete: "off", placeholder: "Leave empty to use the kind's name" })),
    problem,
    h("div", { class: "row end" }, h("button", { class: "primary", type: "submit" }, "Add")),
  );
  openSheet("Add a source", form, () => {});
}

function openNewAddress(rootId) {
  const find = () => state.roots.find((root) => root.id === rootId);
  if (!find()) return;
  const problem = h("p", { class: "error", role: "alert" });
  const form = h(
    "form",
    {
      class: "stack",
      onsubmit: async (event) => {
        event.preventDefault();
        const label = String(new FormData(form).get("label") || "").trim();
        if (await attempt(() => call("POST", `/roots/${encodeURIComponent(rootId)}/branches`, { label }), problem)) closeSheet();
      },
    },
    h("p", { class: "hint" }, "Give an address to anything that plays a stream address. It starts this source three seconds after it begins listening."),
    h("label", {}, "What will play it?", h("input", { type: "text", name: "label", maxlength: "80", autocomplete: "off", placeholder: "Such as Kitchen radio" })),
    problem,
    h("div", { class: "row end" }, h("button", { class: "primary", type: "submit" }, "Make the address")),
  );
  openSheet("", form, (heading) => {
    const root = find();
    if (!root) return closeSheet();
    heading.textContent = `New address for ${root.name}`;
  });
}

function openAddress(branchId) {
  const find = () => state.roots.flatMap((root) => root.branches).find((branch) => branch.id === branchId);
  const branch = find();
  if (!branch) return;
  const address = fullAddress(branch.address);
  const listening = h("p", { role: "status" });
  const said = h("p", { class: "hint", role: "status" });
  const problem = h("p", { class: "error", role: "alert" });
  const body = h(
    "div",
    { class: "stack" },
    listening,
    h("div", { class: "address" }, h("code", {}, address)),
    h("div", { class: "row" }, h("button", { type: "button", class: "primary", onclick: () => copy(address, said) }, "Copy address")),
    said,
    h("p", { class: "hint" }, "Give this address to anything that plays a stream address. Up to 16 speakers can share it."),
    removal("Remove this address", "Remove this address? It stops working at once.", () => attempt(() => call("DELETE", `/branches/${encodeURIComponent(branchId)}`), problem)),
    problem,
  );
  openSheet(branch.label || "An address", body, () => {
    const now = find();
    if (!now) return closeSheet();
    listening.textContent = now.listener ? "A speaker is listening." : "Nobody is listening.";
  });
}

function openSource(rootId) {
  const find = () => state.roots.find((root) => root.id === rootId);
  const root = find();
  if (!root) return;
  const path = `/roots/${encodeURIComponent(rootId)}`;
  const problem = h("p", { class: "error", role: "alert" });
  const rename = h(
    "form",
    {
      class: "row",
      onsubmit: async (event) => {
        event.preventDefault();
        const name = String(new FormData(rename).get("name") || "").trim();
        if (name) await attempt(() => call("PATCH", path, { name }), problem);
        document.activeElement?.blur();
      },
    },
    h("input", { class: "grow", type: "text", name: "name", maxlength: "80", autocomplete: "off", value: root.name, "aria-label": "Name" }),
    h("button", { type: "submit" }, "Rename"),
  );
  const power = h("button", { type: "button", onclick: () => attempt(() => call("PATCH", path, { enabled: !find()?.enabled }), problem) });
  const about = h("p", { class: "hint" });
  const body = h(
    "div",
    { class: "stack" },
    rename,
    h("div", { class: "row" }, power),
    about,
    removal("Remove this source", "Remove this source? Its addresses stop working at once.", () => attempt(() => call("DELETE", path), problem)),
    problem,
  );
  openSheet(root.name, body, (heading) => {
    const now = find();
    if (!now) return closeSheet();
    heading.textContent = now.name;
    power.textContent = now.enabled ? "Switch off" : "Switch on";
    about.textContent = now.enabled ? "A source that is switched off plays silence and is never started." : "This source is switched off.";
  });
}

// ---- keeping up with the trunk ----

function listen() {
  const events = new EventSource("/api/v1/events");
  events.addEventListener("state", (event) => {
    state.roots = JSON.parse(event.data).roots;
    state.loaded = true;
    answering(true);
    render();
    refresh?.();
  });
  events.addEventListener("open", () => answering(true));
  events.addEventListener("error", () => answering(false)); // the browser tries again by itself
}

document.getElementById("add")?.addEventListener("click", openAdd);
listen();
