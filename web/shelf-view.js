// Presentation helpers for the collection shelf and book sheet.
import { due } from "/browse.js";
import { coverSource } from "/now-playing.js";

export const el = id => document.getElementById(id);

export const element = (type, text, className) => {
  const node = document.createElement(type);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
};

export function fields(book) {
  const copies = book.editions.flatMap(e => e.copies);
  const details = book.editions[0].details;
  return { ...book, copies, details, author: details.authors, narrator: details.narrators, source: book.editions.map(e => e.source) };
}

/** Where titles come from: each source's icon and name, once. */
export function sourceLine(books, tag = "span") {
  const line = element(tag, "", "sources");
  const named = new Map(books.flatMap(book => book.editions).filter(e => e.source).map(e => [e.source, e.integration]));
  for (const [name, id] of named) {
    const source = element("span", "", "source");
    if (id) {
      const icon = element("img", "", "source-icon");
      icon.alt = "";
      icon.width = 18;
      icon.height = 18;
      icon.src = "/" + encodeURIComponent(id) + ".png";
      source.append(icon);
    }
    source.append(name);
    line.append(source);
  }
  return line;
}

/** When a book is due, counted from today and not from the day of the last sync. */
export function dueWords(book) {
  const deadline = due(book);
  if (deadline == null) return null;
  const day = 86400000;
  const days = Math.round((new Date(deadline).setHours(0, 0, 0, 0) - new Date().setHours(0, 0, 0, 0)) / day);
  const words = days < 0 ? "Past due" : days === 0 ? "Due today" : days === 1 ? "Due tomorrow" : "Due in " + days + " days";
  return { words, soon: days <= 1 };
}

export function button(label, action) {
  const btn = element("button", label);
  btn.type = "button";
  btn.onclick = action;
  return btn;
}

export function savedBook(b) {
  return !!b?.copies.some(copy => copy.saved);
}

export function isMusic(b) {
  return b?.editions[0]?.music === true;
}

export function stamp(seconds) {
  const h = Math.floor(seconds / 3600);
  const m = Math.floor(seconds / 60) % 60;
  const s = String(seconds % 60).padStart(2, "0");
  return h ? h + ":" + String(m).padStart(2, "0") + ":" + s : m + ":" + s;
}

export function remotePlayback(book, state) {
  const source = book?.editions[0]?.source || "The source";
  if (state?.output_device) return source + " is playing on " + state.output_device + ".";
  return state?.away ? source + " is playing on another device. To listen here, open it in the household browser and choose this device." : "";
}

export function lengthWords(b) {
  if (!b.details.seconds) return "";
  const minutes = Math.max(1, Math.round(b.details.seconds / 60));
  const hours = Math.floor(minutes / 60);
  const remainder = minutes % 60;
  return (b.details.approximate ? "About " : "") + (hours ? hours + "h" : "") + (remainder ? (hours ? " " : "") + remainder + "m" : "");
}

export function cover(b) {
  const src = coverSource(b);
  const fallback = () => {
    const letter = element("span", b.title.charAt(0), "book-cover cover-fallback");
    letter.setAttribute("aria-hidden", "true");
    return letter;
  };
  if (!src) return fallback();
  const img = element("img", "", "book-cover");
  img.alt = "";
  img.width = img.height = b.direct_api ? 360 : 240;
  img.loading = "lazy";
  img.decoding = "async";
  img.onerror = () => img.replaceWith(fallback());
  img.src = src;
  return img;
}

/** An address as a whole URL, so one the trunk gives as a path matches one it gives in full. */
export function whole(address) {
  try {
    return new URL(address, location.href).href;
  } catch {
    return address;
  }
}

/** Fills the sheet with what is known about one book. */
export function renderBookSheet(b) {
  const check = b.editions[0].page_check;
  const warning = el("book-page-warning");
  warning.hidden = !check?.page_unverified && !check?.missing?.length;
  if (!warning.hidden) {
    const problem = check.page_unverified
      ? "Opry could not verify this book page."
      : "Opry could not verify " + check.missing.join(", ") + " on this book page.";
    warning.textContent = problem + " Check the source page and read the details again. Previously saved details are still shown.";
  }
  const checked = el("book-checked");
  checked.hidden = !check;
  if (check) {
    const when = value => new Date(value).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
    checked.textContent = "Book page checked " + when(check.checked) + ".";
    if (!warning.hidden && check.last_verified) checked.textContent += " Last verified " + when(check.last_verified) + ".";
  }
  el("now-listening").textContent = b.title;
  el("now-author").textContent = b.author.join(", ");
  el("book-art").replaceChildren(cover(b));
  const facts = b.editions.some(e => e.source) ? [sourceLine([b], "p")] : [];
  if (b.details.series) facts.push(element("p", b.details.series));
  if (b.narrator.length) facts.push(element("p", "Read by " + b.narrator.join(", ")));
  const lengthAndYear = [lengthWords(b), b.details.year].filter(Boolean).join(" · ");
  if (lengthAndYear) facts.push(element("p", lengthAndYear));
  if (b.details.edition) facts.push(element("p", b.details.edition));
  const addedRaw = b.details.added_at ?? b.added_at;
  if (addedRaw) {
    const parsed = Date.parse(addedRaw);
    if (Number.isFinite(parsed)) facts.push(element("p", "Added " + new Date(parsed).toLocaleDateString(undefined, { dateStyle: "medium" })));
  }
  const pills = [...(b.details.tags ?? []), ...(b.details.genres ?? [])];
  if (pills.length) {
    const row = element("div", "", "chips");
    for (const label of pills) row.append(element("span", label, "pill"));
    facts.push(row);
  }
  const when = dueWords(b);
  if (when || !b.copies.length) {
    const line = element("p");
    line.append(element("span", when ? when.words : "Unavailable", when?.soon ? "pill warn" : "pill"));
    facts.push(line);
  }
  el("book-facts").replaceChildren(...facts);
  const about = (b.details.description || "").split(/\n\n+/).filter(Boolean);
  el("about-panel").hidden = !about.length;
  el("book-description").replaceChildren(...about.map(words => element("p", words)));
  el("copies-summary").textContent = b.copies.length
    ? b.copies.length + (b.copies.length === 1 ? " copy" : " copies") + " and stream address"
    : "Stream address";
  el("book-copies").replaceChildren(
    ...b.copies.map(c =>
      element("p", [c.source, c.library, c.saved ? (isMusic(b) ? "Saved music" : "Saved audiobook") : c.due + " at last sync"].filter(Boolean).join(" / "))
    )
  );
  el("book-address").textContent = b.address;
  el("book-said").textContent = "";
  el("book-metadata-status").textContent = "";
}

export function chooseEdition(editionSheet, group, onOpen) {
  el("edition-title").textContent = group[0].title;
  el("edition-options").replaceChildren(
    ...group.map(b => {
      const credits = [b.narrator.length ? "Read by " + b.narrator.join(", ") : "", lengthWords(b), b.details.edition, b.copies.length ? "" : "Unavailable"];
      const pick = button("", () => {
        editionSheet.close();
        onOpen(b);
      });
      pick.append(sourceLine([b]), credits.filter(Boolean).join(" · "));
      return pick;
    })
  );
  editionSheet.showModal();
}

/** The sources that have signed the household browser out, and how many titles each one holds. */
export function signedOut(books) {
  const out = new Map();
  for (const e of books.flatMap(book => book.editions).filter(one => one.signed_out)) {
    out.set(e.integration, { id: e.integration, name: e.source, count: (out.get(e.integration)?.count ?? 0) + 1 });
  }
  return [...out.values()];
}

const readers = b => b.narrator.map(name => name.trim().toLocaleLowerCase()).sort().join();

function shelfItem(b, inUse, onOpen, onChoose, ambiguous) {
  const recordings = b.recordings ?? [b];
  const item = element("li");
  const open = element("button", "", b.copies.length ? "shelf-item" : "shelf-item gone");
  open.type = "button";
  open.onclick = () => (b.recordings ? onChoose(recordings) : onOpen(b));
  open.append(cover(recordings.find(coverSource) ?? recordings[0]), element("span", b.title, "shelf-title"));
  // Several sources with one recording are one line of icons. Different readers are worth a word.
  const known = new Set(recordings.map(readers).filter(Boolean)).size;
  if (known > 1) open.append(element("span", known + " recordings", "shelf-by"));
  else if (ambiguous) open.append(element("span", [...b.narrator, lengthWords(b)].filter(Boolean).join(" \u00b7 "), "shelf-by"));
  if (b.author.length) open.append(element("span", b.author.join(", "), "shelf-by"));
  if (b.editions.some(e => e.source)) open.append(sourceLine([b]));
  const when = dueWords(b);
  if (recordings.some(book => inUse.has(whole(book.address)))) open.append(element("span", "In use", "pill ok"));
  if (when || !b.copies.length) open.append(element("span", when ? when.words : "Unavailable", when?.soon ? "pill warn" : "pill"));
  item.append(open);
  return item;
}

/** The shelf's cards for these titles, in order. One that several sources hold asks which to open. */
export function shelfCards(list, inUse, onOpen, onChoose) {
  const sameTitle = new Map();
  const key = b => b.title.normalize("NFC").trim().toLocaleLowerCase();
  for (const book of list) sameTitle.set(key(book), (sameTitle.get(key(book)) ?? 0) + 1);
  return list.map(b => shelfItem(b, inUse, onOpen, onChoose, !isMusic(b) && sameTitle.get(key(b)) > 1));
}
