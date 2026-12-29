// What the Collection page shows: audiobooks or music, what was filtered and searched for, and in what order.
const el = id => document.getElementById(id);
const KINDS = [["books", "Audiobooks"], ["music", "Music"]];
const MESSAGES = {
  filterCount: count => (count ? `Filter (${count})` : "Filter"),
  removeFilter: label => `Remove filter: ${label}`,
  matches: (kind, count) => {
    if (!count) return "Nothing here matches.";
    if (kind === "music") return count === 1 ? "1 album or playlist" : `${count} albums and playlists`;
    return count === 1 ? "1 audiobook" : `${count} audiobooks`;
  },
  moreInOtherKind: (count, label) => `${count} more in ${label}`,
  showCount: count => `Show ${count}`,
};
const order = new Intl.Collator(undefined, {sensitivity:"base", numeric:true});
const onLoan = book => book.copies.some(copy => !copy.saved);
const isMusic = book => book.editions[0]?.music === true;
const kindOf = book => isMusic(book) ? "music" : "books";
const ANY = {platform:"", listener:"", tag:"", genre:"", itemKind:"", length:"", state:""};
const LENGTHS = [["short", "Under 5 hours"], ["medium", "5 to 10 hours"], ["long", "10 hours or more"]];
const ITEM_KINDS = [["album", "Albums"], ["playlist", "Playlists"]];
const STATES = [["loan", "On loan"], ["gone", "Unavailable"]];
let choice = {kind:"books", ...ANY};
let redraw = () => {};
try { choice = {...choice, ...JSON.parse(sessionStorage.getItem("collection") ?? "{}")}; } catch { /* Storage is off: the page starts at the beginning each time. */ }
function remember(next) {
  choice = {...choice, ...next};
  try { sessionStorage.setItem("collection", JSON.stringify(choice)); } catch { /* as above */ }
  redraw();
}

const plain = text => text.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase().match(/[\p{L}\p{N}]+/gu)?.join(" ") ?? text;
const everyOne = lists => [...new Map(lists.flat().map(name => [plain(name), name])).values()];

/** One work from the recordings several sources hold, with what each source knows about it. */
function joined(recordings) {
  const known = recordings.toSorted((a, b) => b.author.length - a.author.length);
  const first = known[0], all = facet => recordings.flatMap(facet);
  const fact = name => known.map(book => book.details[name]).find(Boolean);
  const added = recordings.map(addedStamp).filter(Boolean);
  return {
    ...first, recordings,
    editions: all(book => book.editions), copies: all(book => book.copies), source: all(book => book.source), accounts: all(book => book.accounts ?? []),
    narrator: everyOne(recordings.map(book => book.narrator)),
    details: {
      ...first.details, seconds: fact("seconds"), series: fact("series"), year: fact("year"),
      tags: everyOne(recordings.map(book => book.details.tags ?? [])), genres: everyOne(recordings.map(book => book.details.genres ?? [])),
      added_at: added.length ? new Date(Math.max(...added)).toISOString() : null,
    },
  };
}

/**
 * The same audiobook held by several sources, as one title. Punctuation and capitals are passed over. A source that
 * has not named an author yet is taken at its title, unless books by different authors share that title.
 */
export function works(books) {
  const titles = new Map();
  for (const book of books) {
    const key = isMusic(book) ? book.id : "title " + plain(book.title);
    titles.set(key, [...(titles.get(key) ?? []), book]);
  }
  return [...titles.values()].flatMap(alike => {
    let groups = [];
    for (const book of alike.filter(one => one.author.length)) {
      const names = book.author.map(plain);
      const shares = group => group.some(one => one.author.some(name => names.includes(plain(name))));
      groups = [[...groups.filter(shares).flat(), book], ...groups.filter(group => !shares(group))];
    }
    const unnamed = alike.filter(one => !one.author.length);
    if (groups.length > 1) groups.push(...unnamed.map(one => [one]));
    else groups = [[...groups.flat(), ...unnamed]];
    return groups.flatMap(group => {
      // What has gone back, or waits for a sign-in, is not a source to choose while another one has the title.
      const here = group.filter(one => one.copies.length), gone = group.filter(one => !one.copies.length);
      const [offered, rest] = here.length ? [here, gone] : [group, []];
      return [...(new Set(offered.flatMap(platforms)).size > 1 ? [joined(offered)] : offered), ...rest];
    });
  });
}

/** When a book is due, as a time, counted from the sync that read it. */
export function due(book) {
  const deadlines = book.copies.flatMap(c => {
    const label = c.due?.toLowerCase();
    const days = label === "due today" ? 0 : label === "due tomorrow" ? 1 : /^due in (\d+) days?\.?$/.exec(label)?.[1];
    return days == null ? [] : [Date.parse(c.checked) + Number(days)*86400000];
  });
  return deadlines.length ? Math.min(...deadlines) : null;
}

const listeners = book => [...new Set((book.accounts ?? []).map(account => account.label))];
const platforms = book => [...new Set(book.source.filter(Boolean))];
const tagsOf = book => [...new Set((book.details.tags ?? []).filter(Boolean))];
const genresOf = book => [...new Set((book.details.genres ?? []).filter(Boolean))];
const itemKindOf = book => book.details.kind ? [book.details.kind] : [];
function lengthOf(book) {
  const seconds = book.details.seconds;
  return !seconds ? "" : seconds < 18000 ? "short" : seconds < 36000 ? "medium" : "long";
}
const stateOf = book => !book.copies.length ? "gone" : onLoan(book) ? "loan" : "";
const FACETS = {platform:platforms, listener:listeners, tag:tagsOf, genre:genresOf, itemKind:itemKindOf, length:book => [lengthOf(book)], state:book => [stateOf(book)]};

/** The groups in the filter, each with the choices that would leave some titles out. */
function groups(books) {
  const names = list => [...new Set(list)].sort(order.compare).map(name => [name, name]);
  const held = books.filter(book => listeners(book).length);
  // Listeners who all hold the same books cannot be told apart by them.
  const differ = held.some(book => listeners(book).length < new Set(held.flatMap(listeners)).size);
  const found = [
    ["platform", "Platform", names(books.flatMap(platforms))],
    ["listener", "Listener", differ ? names(held.flatMap(listeners)) : []],
    ["tag", "Tags", names(books.flatMap(tagsOf))],
    ["genre", "Genres", names(books.flatMap(genresOf))],
    ["itemKind", "Type", ITEM_KINDS],
    ["length", "Length", LENGTHS],
    ["state", "Availability", STATES],
  ];
  const some = (facet, id) => books.some(book => FACETS[facet](book).includes(id));
  // How many titles a tap would leave, with what is searched for and chosen in the other groups.
  const count = (facet, id) => books.filter(book => passes(book, words(), {...choice, [facet]:id})).length;
  const subset = (facet, options) => facet === "state" || ((facet === "tag" || facet === "genre") && options.length > 0 && books.some(book => FACETS[facet](book).length === 0));
  return found
    .map(([facet, label, options]) => [facet, label, options.filter(([id]) => some(facet, id)).map(([id, name]) => [id, name, count(facet, id)])])
    .filter(([facet, , options]) => options.length > 1 || (options.length === 1 && subset(facet, options)));
}

const words = () => el("search").value.trim().toLocaleLowerCase();
const says = (book, query) => [book.title, ...book.author, ...book.narrator, book.details.series, ...(book.details.tags ?? []), ...(book.details.genres ?? [])]
  .filter(Boolean).some(s => s.toLocaleLowerCase().includes(query));
function passes(book, query, wanted = choice) {
  if (query && !says(book, query)) return false;
  for (const [facet, of] of Object.entries(FACETS)) if (wanted[facet] && !of(book).includes(wanted[facet])) return false;
  // A search also finds a book that has gone back. The plain list leaves it out.
  return Boolean(query) || wanted.state === "gone" || book.copies.length > 0;
}

function addedStamp(book) {
  const raw = book.details.added_at ?? book.added_at;
  if (!raw) return null;
  const parsed = Date.parse(raw);
  return Number.isFinite(parsed) ? parsed : null;
}

/** Books with no known author, added date or length come after those that have one. */
function compare(a, b) {
  const gone = Number(!a.copies.length) - Number(!b.copies.length);
  if (gone) return gone;
  const sort = el("sort").value;
  const value = book => sort === "author" ? book.author[0] : sort === "added" ? addedStamp(book) : sort === "title" ? null : book.details.seconds;
  const [one, two] = [value(a), value(b)];
  if (one != null && two != null) {
    const c = typeof one === "number" ? (one-two)*(sort === "longest" || sort === "added" ? -1 : 1) : order.compare(one, two);
    if (c) return c;
  } else if (one !== two) return one == null ? 1 : -1;
  return order.compare(a.title, b.title) || order.compare(a.id, b.id);
}

function pick(label, count, on, chosen) {
  const chip = document.createElement("button");
  chip.type = "button"; chip.className = "chip"; chip.setAttribute("aria-pressed", String(on));
  chip.append(label);
  if (count != null) {
    const number = document.createElement("span");
    number.className = "chip-count"; number.textContent = count;
    chip.append(" ", number);
  }
  chip.onclick = chosen;
  return chip;
}

const chosen = () => Object.keys(ANY).filter(facet => choice[facet]);

/** The filter's sheet, and beside the list what is chosen in it, each with a tap that takes it away. */
function drawFilter(open) {
  const on = chosen();
  el("filter").hidden = !open.length;
  el("filter").textContent = MESSAGES.filterCount(on.length);
  el("filter-reset").disabled = !on.length;
  const chips = [];
  el("filter-groups").replaceChildren(...open.map(([facet, label, options]) => {
    const group = document.createElement("div"), name = document.createElement("h3"), row = document.createElement("div");
    group.className = "stack"; row.className = "chips";
    name.textContent = label; name.id = "filter-" + facet;
    row.setAttribute("role", "group"); row.setAttribute("aria-labelledby", name.id);
    row.append(...options.map(([id, words, count]) => {
      const picked = choice[facet] === id;
      if (picked) {
        const chip = pick(words + " ×", null, true, () => remember({[facet]:""}));
        chip.removeAttribute("aria-pressed"); chip.setAttribute("aria-label", MESSAGES.removeFilter(words));
        chips.push(chip);
      }
      return pick(words, count, picked, () => remember({[facet]:picked ? "" : id}));
    }));
    group.append(name, row);
    return group;
  }));
  el("filtered").hidden = !chips.length;
  el("filtered").replaceChildren(...chips);
}

/**
 * Draws the choices and returns the titles to show: the books on loan by due date, and the rest in the
 * chosen order.
 */
export function browse(books) {
  const query = words(), held = {};
  for (const [kind] of KINDS) held[kind] = books.filter(book => kindOf(book) === kind);
  if (!held[choice.kind].length) choice.kind = held.books.length ? "books" : "music";
  const all = held[choice.kind], open = groups(all);
  for (const facet of Object.keys(ANY)) if (!open.some(([id, , options]) => id === facet && options.some(([value]) => value === choice[facet]))) choice[facet] = "";

  el("kinds").hidden = !held.books.length || !held.music.length;
  el("kinds").replaceChildren(...KINDS.map(([kind, label]) => {
    const on = choice.kind === kind;
    return pick(label, held[kind].filter(book => book.copies.length).length, on, () => { if (!on) remember({kind, ...ANY}); });
  }));
  drawFilter(open);

  const shown = all.filter(book => passes(book, query)).sort(compare);
  const apart = !query && !chosen().length; // the plain list puts what must go back first
  const loans = apart || choice.state === "loan" ? shown.filter(onLoan).sort((a,b) => (due(a) ?? Infinity)-(due(b) ?? Infinity) || compare(a,b)) : [];
  const rest = loans.length ? shown.filter(book => !onLoan(book)) : shown;

  el("matches").textContent = MESSAGES.matches(choice.kind, shown.length);
  const others = KINDS.find(([kind]) => kind !== choice.kind);
  const elsewhere = query ? held[others[0]].filter(book => says(book, query)).length : 0;
  el("elsewhere").hidden = !elsewhere;
  el("elsewhere").textContent = MESSAGES.moreInOtherKind(elsewhere, others[1]);
  el("elsewhere").onclick = () => remember({kind:others[0], ...ANY});
  el("clear").hidden = shown.length > 0;
  el("sort-line").hidden = !shown.length;
  const authorOpt = el("sort").querySelector('option[value="author"]');
  if (authorOpt) authorOpt.textContent = choice.kind === "music" ? "Artist A to Z" : "Author A to Z";
  el("search").placeholder = choice.kind === "music" ? "Search album, artist, tag or genre" : "Search title, author, tag or genre";
  el("filter-done").textContent = MESSAGES.showCount(shown.length);
  return {loans, rest, split:loans.length > 0 && rest.length > 0};
}

/** Calls back whenever a parent changes what to show. */
export function onBrowse(draw) {
  redraw = draw;
  for (const id of ["search", "sort"]) el(id).addEventListener("input", draw);
  el("clear").onclick = () => { el("search").value = ""; remember(ANY); };
  el("filter").onclick = () => el("filter-sheet").showModal();
  el("filter-done").onclick = () => el("filter-sheet").close();
  el("filter-reset").onclick = () => remember(ANY);
  el("filter-sheet").addEventListener("click", event => { if (event.target === el("filter-sheet")) el("filter-sheet").close(); }); // a tap outside
}
