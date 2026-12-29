// The front page: the household's audiobooks. The list and the player are in shelf.js; this
// file says when the collection was last synced and whether the last sync could be trusted.
import { element, signedOut } from "/shelf-view.js";
import { loadShelf } from "/shelf.js";

const byId = (id) => document.getElementById(id);

/** Reads one answer. An installation with no browser source has nothing to say here. */
async function read(path) {
  const response = await fetch(path, { cache: "no-store", signal: AbortSignal.timeout(10000) });
  if (response.status === 204 || response.status === 404) return null;
  if (!response.ok) throw new Error("Opry could not complete the request.");
  return response.json();
}

function synced(catalog) {
  if (!catalog) return "";
  const when = new Date(catalog.checked).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  return `Synced ${when}`;
}

function issue(found) {
  const notice = byId("catalog-issue");
  notice.hidden = !found;
  if (!found) return;
  const when = new Date(found.checked).toLocaleString();
  const check = found.page === "cards" ? "the libraries and loan counts on Cards" : "the checkout rows on Loans";
  notice.textContent = `Opry couldn’t verify ${check} on ${when}. Check sign-in and loan filters under Integrations, then sync again. Your last successful inventory is still shown.`;
}

const MESSAGES = {
  signedOut: ({ name, count }) =>
    `${name} has signed the household browser out, so ${count === 1 ? "1 title is" : `${count} titles are`} hidden here. `,
  signIn: name => `Sign in to ${name}`,
};

function askForSignIn(sources) {
  byId("signed-out").hidden = !sources.length;
  byId("signed-out").replaceChildren(...sources.map(source => {
    const line = element("p", MESSAGES.signedOut(source), "notice");
    const link = element("a", MESSAGES.signIn(source.name));
    link.href = "/integrations/" + encodeURIComponent(source.id);
    line.append(link);
    return line;
  }));
}

async function load() {
  const errorBox = byId("collection-error");
  const loading = byId("collection-loading");
  errorBox.hidden = true;
  errorBox.textContent = "";
  let count = 0;
  try {
    const books = await loadShelf();
    count = books.length;
    askForSignIn(signedOut(books));
  } catch (error) {
    if (loading) loading.hidden = true;
    byId("shelf").hidden = true;
    byId("empty").hidden = true;
    errorBox.textContent = error?.message || "The collection could not be loaded. Refresh to try again.";
    errorBox.hidden = false;
    return;
  }
  if (loading) loading.hidden = true;
  byId("shelf").hidden = count === 0;
  byId("empty").hidden = count !== 0;
  if (count === 0) return;
  try {
    byId("checked").textContent = synced(await read("/api/library/loans"));
    issue(await read("/api/library/check"));
  } catch (error) {
    errorBox.textContent = error?.message || "Could not check the latest library sync status.";
    errorBox.hidden = false;
  }
}

load();
