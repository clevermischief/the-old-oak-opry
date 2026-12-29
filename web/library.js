// One library integration's own page: set it up, sign in, sync its loans, see its libraries.
// The page serves the integration Opry ships (its address ends in that integration's name)
// and a household's own definition alike.
import { poolPath, siteSettings } from "/browser-sessions.js";
siteSettings();
const byId = (id) => document.getElementById(id);
const status = byId("status");
const wanted = location.pathname.split("/").pop(); // the built-in integration this page is for, or "library"

const NONE = Symbol("no household browser");

async function request(path, method = "GET", body) {
  const response = await fetch(poolPath(path), {
    method,
    cache: "no-store",
    headers: body === undefined ? {} : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (path === "/api/library" && method === "GET" && response.status === 404) return NONE;
  if (!response.ok) {
    const problem = await response.json().catch(() => ({}));
    throw new Error(problem.error || (response.status === 404 ? "This installation has no household browser." : "Opry could not complete the request."));
  }
  return response.status === 204 ? null : response.json();
}

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

/** Names the page, and shows either the way to set the integration up or what it has read. */
function show(setup, listing) {
  const built = listing.available.find((entry) => entry.id === wanted);
  const ours = built ? built.installed : Boolean(listing.own);
  const name = built?.name ?? listing.own ?? "Integration";
  byId("name").textContent = name;
  document.title = `${name} · Opry`;
  if (built) {
    byId("art").src = `/${built.id}.png`;
    byId("art").hidden = false;
    byId("about").textContent = built.about;
    byId("setup-title").textContent = `Set up ${built.name}`;
    byId("install").textContent = `Set up ${built.name}`;
  }
  const none = setup === NONE || !listing.browser;
  const other = !none && !ours && Boolean(setup);
  byId("no-sites").hidden = !none && !other;
  if (other) byId("no-sites").textContent = `${setup.name} is the library integration in use here. Opry reads one library site at a time.`;
  byId("setup").hidden = ours || !built;
  byId("install").disabled = none || other;
  for (const id of ["loans", "libraries-card"]) byId(id).hidden = !ours;
  if (ours) byId("sync").disabled = !setup.catalog;
  return ours ? setup : null;
}

function renderLoans(catalog) {
  byId("synced").textContent = "Your first sync will show the audiobooks on your card.";
  byId("changes").textContent = "";
  byId("scope").textContent = "Sync with one signed-in card to see its library here.";
  if (!catalog) return;
  byId("setup-help").hidden = true;
  byId("library-count").textContent = "1 library";
  byId("scope").textContent = catalog.library;
  const when = new Date(catalog.checked).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  const count = catalog.audiobooks.length;
  byId("synced").textContent = `Last synced ${when}. ${count} ${count === 1 ? "audiobook" : "audiobooks"} among ${catalog.total} ${catalog.total === 1 ? "checkout" : "checkouts"}.`;
  const { added, removed, due_changed } = catalog.changes;
  byId("changes").textContent =
    added || removed || due_changed
      ? [added && `${added} added`, removed && `${removed} removed`, due_changed && `${due_changed} due ${due_changed === 1 ? "label" : "labels"} changed`].filter(Boolean).join(" · ")
      : "No changes since the previous sync.";
}

/** The household's libraries, each with its own logo, its card's picture or its two colours. */
async function libraries() {
  const response = await fetch("/api/collection?covers=links", { cache: "no-store" });
  if (!response.ok) return;
  const data = await response.json();
  const found = data.libraries?.length ? data.libraries : data.library ? [{ name: data.library, art: data.card_art, colors: data.card_colors }] : [];
  if (!found.length) return;
  byId("library-count").textContent = found.length === 1 ? "1 library" : `${found.length} libraries`;
  byId("scope").replaceChildren(
    ...found.map((library) => {
      const row = element("div", "", "row");
      if (library.art) {
        const art = element("img", "", "library-art");
        art.alt = "";
        art.loading = "lazy";
        art.src = "data:image/jpeg;base64," + library.art;
        row.append(art);
      } else if (library.colors?.length) {
        row.append(swatch(library.colors));
      }
      row.append(element("span", library.name));
      return row;
    }),
  );
}

/** A small picture of a library card. Its colours are the card's own, read from the library. */
function swatch(colors) {
  const chip = element("canvas", "", "library-art");
  chip.width = 72;
  chip.height = 46;
  chip.title = "Card colors";
  const paint = chip.getContext("2d");
  paint.fillStyle = colors[0];
  paint.fillRect(0, 0, 72, 46);
  if (colors[1]) {
    paint.fillStyle = colors[1];
    paint.beginPath();
    paint.moveTo(55, 0);
    paint.lineTo(72, 0);
    paint.lineTo(72, 46);
    paint.lineTo(36, 46);
    paint.fill();
  }
  return chip;
}

async function showCatalogIssue() {
  const issue = await request("/api/library/check");
  const notice = byId("catalog-issue");
  notice.hidden = !issue;
  if (!issue) return;
  const when = new Date(issue.checked).toLocaleString();
  const check = issue.page === "cards" ? "the libraries and loan counts on Cards" : "the checkout rows on Loans";
  notice.textContent = `Opry couldn’t verify ${check} on ${when}. Check sign-in and loan filters, then sync again. If this repeats, the page layout may have changed. Your last successful inventory is still shown.`;
}

/** The titles on loan, as the collection has them now. */
async function onLoan() {
  const response = await fetch("/api/collection?covers=links", { cache: "no-store" });
  return response.ok ? (await response.json()).titles.filter((title) => title.editions[0]?.copies.some(copy => !copy.saved)) : [];
}

/**
 * Follows Opry as it reads each book's cover, description and contents. Opry does that by itself
 * after a sync, so leaving this page stops only these words.
 */
async function followReading() {
  for (;;) {
    const reading = await request("/api/library/reading");
    if (!reading.running) return reading.unread;
    if (reading.title) status.textContent = `Reading the cover and contents of ${reading.title} (${reading.done} of ${reading.total})… You can leave this page.`;
    await new Promise((done) => setTimeout(done, 1500));
  }
}

/** How many borrowed books have something on their own page that could not be verified. */
async function pageIssues() {
  return (await onLoan()).map((title) => title.editions[0]).filter((e) => e.page_check?.page_unverified || e.page_check?.missing.length).length;
}

/** Whether the household browser's window is open now. An Opry that cannot say is taken as open. */
async function browserAwake() {
  try {
    const response = await fetch(poolPath("/api/browser/status"), { cache: "no-store" });
    return !response.ok || (await response.json()).browser === "open";
  } catch {
    return true;
  }
}

/**
 * Reads the cards and the loans. A browser that was asleep has to start the site first, which
 * can take longer than the read allows, so a sync that fails from a cold start is tried once more.
 */
async function syncLoans() {
  const awake = await browserAwake();
  try {
    return await request("/api/library/loans", "POST", {});
  } catch (error) {
    if (awake) throw error;
    status.textContent = "The household browser was asleep and is still starting. Trying once more…";
    await new Promise((done) => setTimeout(done, 12000));
    return request("/api/library/loans", "POST", {});
  }
}

async function act(action) {
  if (action === "install") {
    await request(`/api/integrations/${encodeURIComponent(wanted)}`, "POST", {});
    await load();
    status.textContent = "Set up. Open sign-in to add your library card.";
  } else if (action === "sync") {
    status.textContent = "Checking cards and loans in the household browser…";
    renderLoans(await syncLoans());
    await showCatalogIssue();
    await libraries();
    const unread = await followReading();
    const issues = await pageIssues();
    const missing = unread.length ? ` Opry could not read everything about ${unread.join(", ")}. The next sync tries again.` : "";
    status.textContent = "Loan sync complete. The audiobooks are in Collection." + missing +
      (issues?` Check Integrations for ${issues} audiobook page ${issues===1?"warning":"warnings"}.`:"");
  } else {
    status.textContent = "Opening the browser…";
    await request("/api/library/action", "POST", action);
    location.assign(poolPath("/browser"));
  }
}

/** Runs one action. Only the integration's own buttons wait for it. */
async function run(action, pressed) {
  const buttons = [...document.querySelectorAll("[data-library]")].filter((button) => !button.disabled);
  buttons.forEach((button) => (button.disabled = true));
  pressed.setAttribute("aria-busy", "true");
  try {
    await act(action);
  } catch (error) {
    status.textContent = action === "sync" ? error.message + " Your saved loans are unchanged." : error.message;
    if (action === "sync") await showCatalogIssue().catch(err => console.warn("Catalog issue refresh failed:", err?.message || err));
  } finally {
    pressed.removeAttribute("aria-busy");
    buttons.forEach((button) => (button.disabled = false));
  }
}

async function load() {
  const listing = await request("/api/integrations");
  const setup = show(listing.browser ? await request("/api/library") : NONE, listing);
  if (!setup) return;
  renderLoans(await request("/api/library/loans"));
  await showCatalogIssue();
  await libraries();
}

for (const action of ["install", "welcome", "libraries", "sync"]) {
  const button = byId(action);
  button.addEventListener("click", () => run(action, button));
}
load().catch((error) => {
  status.textContent = error.message;
});
