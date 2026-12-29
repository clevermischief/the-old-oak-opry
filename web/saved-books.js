import { syncedWords } from "/synced.js";
import { poolPath, siteSettings } from "/browser-sessions.js";
siteSettings();

const el = (id) => document.getElementById(id);
const id = location.pathname.split("/").pop();
const path = `/api/integrations/${encodeURIComponent(id)}`;

async function request(url, body) {
  const options = { cache: "no-store" };
  if (body !== undefined) {
    options.method = "POST";
    options.headers = { "Content-Type": "application/json" };
    options.body = JSON.stringify(body);
  }
  const response = await fetch(poolPath(url), options);
  if (!response.ok) {
    const problem = await response.json().catch(() => ({}));
    throw new Error(problem.error || "The household browser is unavailable.");
  }
  return response.status === 204 ? null : response.json();
}

/** The stores to choose from, for a site with one in each country. The step is there with one choice too. */
function showStores(entry) {
  const box = el("stores");
  if (!box || !entry) return;
  box.querySelectorAll("label").forEach((old) => old.remove());
  for (const [i, store] of entry.stores.entries()) {
    const label = document.createElement("label");
    label.className = "choice";
    const input = document.createElement("input");
    input.type = "radio";
    input.name = "store";
    input.value = store.id;
    input.checked = entry.store ? entry.store === store.id : i === 0;
    label.append(input, store.name);
    box.append(label);
  }
  el("store").textContent = entry.stores.find((store) => store.id === entry.store)?.name ?? "";
}

function chosen() {
  const store = el("stores")?.querySelector("input:checked")?.value;
  return store ? { store } : {};
}

async function load() {
  const listing = await request("/api/integrations");
  const mine = listing.available.find((entry) => entry.id === id);
  const installed = Boolean(mine?.installed);
  showStores(mine);
  el("setup").hidden = installed;
  el("books").hidden = !installed;
  el("install").disabled = !listing.browser;
  if (!listing.browser) el("status").textContent = "This installation needs the household browser.";
  if (installed) await follow();
}

async function open() {
  await request(`${path}/open`, {});
  location.assign(poolPath("/browser"));
}

const MESSAGES = {
  waiting: "Waiting until nobody is listening in the household browser…",
  starting: "Reading Your Library…",
  page: (number, found) => `Reading page ${number} of Your Library. ${found} so far…`,
  covers: (found, done, total) => `${found} in Collection. Reading covers and files: ${done} of ${total}…`,
  leave: "You can leave this page. Opry reads on by itself.",
  done: (found, added) => `Found ${found}. Added ${added} to Collection.`,
  unread: count => (count === 1 ? "1 row could not be read." : `${count} rows could not be read.`),
  limited: "The library scan reached its limit.",
  signedOut: name => `${name} has signed the household browser out. Tap Open ${name} and sign in there. Signing in on your phone or computer does not reach it. Opry syncs by itself within two minutes of you leaving that page.`,
};
const booksOnly = el("books").hasAttribute("data-books-only");

function found(state) {
  const books = state.audiobooks === 1 ? "1 audiobook" : `${state.audiobooks} audiobooks`;
  const music = state.music === 1 ? "1 album or playlist" : `${state.music} albums and playlists`;
  return booksOnly ? books : `${books} and ${music}`;
}

function under(state) {
  if (state.waiting) return MESSAGES.waiting;
  if (state.covers) return MESSAGES.covers(found(state), state.done, state.total);
  return state.page ? MESSAGES.page(state.page, found(state)) : MESSAGES.starting;
}

let watched = false; // this page saw the sync run, so it says how it went
let timer;
/** Follows a sync to its end. It runs in Opry, so a page opened halfway joins it. */
function show(state) {
  clearTimeout(timer);
  el("synced").textContent = syncedWords(state.last);
  el("read").disabled = state.running;
  el("open").classList.toggle("primary", Boolean(state.signed_out));
  el("read").classList.toggle("primary", !state.signed_out);
  el("bar").hidden = !(state.running && state.covers);
  el("bar").value = state.total ? state.done / state.total : 0;
  if (state.running) {
    watched = true;
    el("progress").textContent = under(state) + " " + MESSAGES.leave;
    timer = setTimeout(follow, 1500);
  } else if (watched || state.error) {
    // An error with covers to read came after every title was kept.
    const listed = !state.error || state.total > 0;
    el("progress").textContent = [
      listed ? MESSAGES.done(found(state), state.added) : "",
      state.unread ? MESSAGES.unread(state.unread) : "",
      state.limited ? MESSAGES.limited : "",
      state.signed_out ? MESSAGES.signedOut(el("name").textContent) : state.error ?? "",
    ].filter(Boolean).join(" ");
  }
  el("collection-link").hidden = !(state.audiobooks || state.music);
}

async function follow() {
  try {
    show(await request(`${path}/sync`));
  } catch {
    timer = setTimeout(follow, 5000); // Opry is restarting or out of reach: the shell says so.
  }
}

async function sync() {
  show(await request(`${path}/sync`, {}));
}

let busy = false;
async function run(action) {
  if (busy) return;
  busy = true;
  el("status").textContent = "Checking the household browser…";
  try {
    await action();
    el("status").textContent = "";
  } catch (error) {
    el("status").textContent = error.message;
  } finally {
    busy = false;
  }
}

el("install").addEventListener("click", () => run(async () => {
  await request(path, chosen());
  await load();
}));
el("open").addEventListener("click", () => run(() => open()));
el("read").addEventListener("click", () => run(sync));
load().catch((error) => { el("status").textContent = error.message; });
