// Integrations: what Opry can read, as a list. Each entry opens its own page. The integrations
// Opry ships come first, then a household's own definition if it has one, then Web: any other
// site, by its address.
import { syncedWords } from "/synced.js";
import { inSession, poolPath } from "/browser-sessions.js";

const byId = (id) => document.getElementById(id);
const status = byId("status");

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

/** One of Opry's own icons. */
function icon(name, className = "icon") {
  const picture = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  picture.setAttribute("class", className);
  picture.setAttribute("aria-hidden", "true");
  const use = document.createElementNS("http://www.w3.org/2000/svg", "use");
  use.setAttribute("href", `/icons.svg#${name}`);
  picture.append(use);
  return picture;
}

/** An integration's own icon, or one of Opry's in a tinted square. */
function art(entry) {
  if (entry.picture) {
    const picture = element("img", "", "integration-art");
    picture.alt = "";
    picture.width = 48;
    picture.height = 48;
    picture.loading = "lazy";
    picture.src = entry.picture;
    return picture;
  }
  const box = element("span", "", "integration-art glyph");
  box.append(icon(entry.glyph));
  return box;
}

/** One row: the icon, the name, what it is for and how it stands. The whole row is the link. */
function row(entry) {
  const item = element("li", "", "link");
  const link = element("a", "", "integration");
  link.href = entry.href;
  const what = element("span", "", "integration-what");
  what.append(element("strong", entry.name), element("span", entry.about, "hint"));
  if (entry.state) what.append(element("span", entry.state, "integration-state"));
  link.append(art(entry), what, icon("right", "icon chevron"));
  item.append(link);
  return item;
}

async function ask(path) {
  const response = await fetch(poolPath(path), { cache: "no-store" });
  return response.ok ? response.json() : null;
}

/** How a library integration stands, in a few words. */
function libraryState(listing, installed, catalog, last) {
  if (!listing.browser) return "Needs the household browser";
  if (!installed) return listing.own ? "Another library integration is in use" : "Not set up";
  if (!catalog) return "Sign in, then sync your loans";
  const count = catalog.audiobooks.length;
  return `${count} ${count === 1 ? "audiobook" : "audiobooks"} · ${syncedWords(last ?? { synced_at: catalog.checked })}`;
}

/** How many stream addresses play whatever the household browser plays. */
async function webState(listing) {
  if (!listing.browser) return "Needs the household browser";
  const roots = (await ask("/api/v1/roots"))?.roots ?? [];
  const count = roots.filter((root) => root.kind === "browser").reduce((sum, root) => sum + root.branches.filter(branch => branch.direct).length, 0);
  return count ? `${count} ${count === 1 ? "address" : "addresses"}` : "";
}

async function load() {
  const listing = await ask("/api/integrations");
  if (!listing) throw new Error("Opry is not answering.");
  const pools = (listing.browser_pools || []).filter(p => p.can_manage);
  const select = byId("integration-pool");
  select.replaceChildren(...pools.map(p => new Option(p.id + " · " + p.capacity + (p.capacity === 1 ? " stream" : " streams"), p.root_id)));
  select.value = listing.active_root || "";
  byId("pool-card").hidden = !pools.length;
  byId("pool-privacy").href = inSession("/settings#security", listing.active_root);
  select.onchange = () => location.assign(inSession("/integrations", select.value));
  const selected = new URLSearchParams(location.search).get("session");
  if (selected && selected !== listing.active_root) throw new Error("This browser is unavailable. Select another browser to continue.");
  if (!selected && listing.browser && listing.active_root && listing.active_root !== "browser-trial") {
    location.replace(inSession("/integrations", listing.active_root));
    return;
  }
  if (listing.integration_set) {
    byId("integration-set").textContent = `Set ${listing.integration_set}. Include these numbers when reporting a problem.`;
    byId("integration-revisions").replaceChildren(...listing.available.map(entry => element("li", `${entry.name} · revision ${entry.revision}`)));
  }
  const anything = listing.own || listing.available.some((entry) => entry.installed && !entry.saved_books);
  const catalog = anything && listing.browser ? await ask("/api/library/loans") : null;
  const rows = listing.available.map((entry) =>
    row({
      href: entry.direct_api ? `/integrations/${entry.id}` : poolPath(`/integrations/${entry.id}`), picture: `/${entry.id}.png`, name: entry.name, about: entry.about,
      state: entry.direct_api ? (entry.installed ? syncedWords(entry.last) : "No listener connected") : entry.saved_books
        ? (listing.browser ? (entry.installed ? syncedWords(entry.last) : "Not set up") : "Needs the household browser")
        : libraryState(listing, entry.installed, entry.installed ? catalog : null, entry.last),
    }),
  );
  if (listing.own) {
    rows.push(row({ href: poolPath("/integrations/library"), glyph: "books", name: listing.own, about: "Your own library integration.", state: libraryState(listing, true, catalog) }));
  }
  rows.push(row({ href: poolPath("/integrations/web"), glyph: "globe", name: "Web", about: "Any other website, by its address.", state: await webState(listing) }));
  byId("available").replaceChildren(...rows);
  byId("book-page-checks").hidden=!listing.browser || !(listing.own || listing.available.some(e=>e.installed));
  const issues=listing.book_page_issues ?? [], list=byId("book-page-issues");
  list.hidden=!issues.length;
  list.replaceChildren(...issues.map(issue=>{
    const li=element("li"), link=element("a",issue.title), check=issue.check;
    link.href="/#book="+encodeURIComponent(issue.id);
    li.append(link,document.createTextNode(check.page_unverified?" · Book page could not be verified":" · Could not verify "+check.missing.join(", ")));
    return li;
  }));
  byId("save").disabled = !listing.browser || Boolean(anything);
  byId("own-note").textContent = !listing.browser
    ? "This installation has no household browser, so it cannot read a website."
    : anything
      ? "The household browser already has a library integration."
      : "";
}

byId("check-pages").onclick=async()=>{
  const button=byId("check-pages"), result=byId("check-result");
  button.disabled=true;
  try {
    const collection=await ask("/api/collection?covers=links");
    if(!collection)throw Error("Could not load Collection.");
    const books=collection.titles.filter(b=>!b.editions[0]?.music && b.editions[0]?.copies.length);
    const failed=[];
    for(const [i,book] of books.entries()){
      result.textContent=`Checking ${book.title} (${i+1} of ${books.length})…`;
      const r=await fetch("/api/collection/"+encodeURIComponent(book.id)+"/details",{method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify({open:true})});
      if(!r.ok){
        const reason=(await r.json().catch(()=>({}))).error || "The browser could not finish the read.";
        failed.push(book.title+" — "+reason);
      }
    }
    await load();
    const attention=byId("book-page-issues").childElementCount;
    result.textContent=books.length?`Checked ${books.length-failed.length} of ${books.length} available audiobook pages.`:"There are no available audiobook pages to check.";
    if(attention)result.textContent+=` ${attention} saved book ${attention===1?"page needs":"pages need"} attention.`;
    for(const message of failed)result.append(document.createElement("br"),document.createTextNode(message));
  }catch(error){result.textContent=error.message;}
  finally{button.disabled=false;}
};

// ---- a household's own definition, from a file ----

byId("save").addEventListener("click", async () => {
  const button = byId("save");
  button.disabled = true;
  try {
    const file = byId("file").files[0];
    if (!file || file.size > 8192) throw new Error("Choose a library integration JSON file under 8 KiB.");
    let setup;
    try {
      setup = JSON.parse(await file.text());
    } catch {
      throw new Error("The integration file could not be read.");
    }
    const response = await fetch(poolPath("/api/library"), { method: "PUT", cache: "no-store", headers: { "Content-Type": "application/json" }, body: JSON.stringify(setup) });
    if (!response.ok) throw new Error((await response.json().catch(() => ({}))).error || "Opry could not install that integration.");
    await load();
    status.textContent = "Integration installed.";
  } catch (error) {
    status.textContent = error.message;
    button.disabled = false;
  }
});

load().catch((error) => {
  status.textContent = error.message;
});
window.addEventListener("pageshow", (event) => {
  if (event.persisted) load().catch((error) => { status.textContent = error.message; }); // back from an integration's page
});
