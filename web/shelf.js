// The collection: a shelf of audiobooks, and one sheet that shows a book and plays it.
import { browse, onBrowse, works } from "/browse.js";
import { bookSheet } from "/direct.js";
import { inSession, watchSessions } from "/browser-sessions.js";
import { createPhonePlayer, privateOption } from "/phone-player.js";
import { createControls } from "/shelf-controls.js";
import {
  button,
  chooseEdition,
  el,
  element,
  fields,
  isMusic,
  remotePlayback,
  renderBookSheet,
  savedBook,
  shelfCards,
  stamp,
  whole,
} from "/shelf-view.js";

let books = [];
let sessions = [];
let liveRoots = [];
let remoteUrl = "";
let inUse = new Set(); // the addresses a speaker is on now
const player = el("player");
const sheet = el("player-sheet");
const phonePlayer = createPhonePlayer(player, {
  onError: message => { el("player-said").textContent = message; },
  onStop: () => {
    phoneAudio = null;
    phoneTracks = [];
    showActive();
  },
});

// selected: the book the sheet shows and follows. active: the book the dock is for.
let selected = null;
let active = null;
let phoneAudio = null;
let phoneTracks = [];
let shown = null;
let playerTimer;
let playerView = 0;
let latestPlayer = null;

const controls = createControls({
  selected: () => selected,
  latestPlayer: () => latestPlayer,
  inUse: () => inUse,
  sheetOpen: () => sheet.open,
  playerView: () => playerView,
  remoteUrl: () => remoteUrl,
  details,
  loadShelf,
  showBook,
  refreshShown: b => { if (shown?.id === b.id) showBook(books.find(x => x.id === b.id) ?? b); },
});

export async function loadShelf() {
  const response = await fetch("/api/collection?covers=links", { cache: "no-store" });
  if (!response.ok) throw new Error("The collection could not be loaded.");
  const data = await response.json();
  remoteUrl = data.remote_url ? new URL(data.remote_url, location.href).href : "";
  books = data.titles.map(fields);
  // The same books are new objects after a reload: keep following the ones in use.
  const again = old => old && (books.find(b => b.id === old.id) ?? old);
  active = again(active);
  phoneAudio = again(phoneAudio);
  refreshSessions();
  if (selected) {
    clearTimeout(playerTimer);
    selected = again(selected);
    refreshPlayer(selected, ++playerView);
  }
  draw();
  const id = new URLSearchParams(location.hash.slice(1)).get("book");
  const requested = id && books.find(b => b.id === id);
  if (requested) {
    history.replaceState(null, "", location.pathname + location.search);
    openBook(requested);
  }
  return books;
}

/** Ends listening on this phone and puts the dock away. The household player is left as it is. */
function closePlayer() {
  active = null;
  phoneAudio = null;
  phonePlayer.stop();
  showActive();
  if (!sheet.open) {
    selected = null;
    clearTimeout(playerTimer);
    playerView++;
  }
}
el("stop-listening").onclick = closePlayer;

/** The dock and the sheet's buttons follow the book this phone or the household player was last asked to play. */
function showActive() {
  el("dock").hidden = !active;
  if (active) el("dock-title").textContent = active.title;
  const here = Boolean(selected) && phoneAudio === selected && phonePlayer.isActive();
  el("listen-here").textContent = here ? "Stop listening on this device" : "Listen on this device";
  el("listen-here").disabled = !selected?.copies.length;
  el("stop-listening").hidden = !selected || active !== selected;
  drawSessions();
}
const privacy = privateOption(el("listen-here").parentElement);
privacy.onchange = () => { if (phonePlayer.isActive()) phonePlayer.stop(); };
el("listen-here").onclick = () => {
  const b = selected;
  if (!b) return;
  if (phoneAudio === b && phonePlayer.isActive()) {
    phoneAudio = null;
    phonePlayer.stop();
    showActive();
    return;
  }
  active = b;
  phoneAudio = b;
  el("player-said").textContent = "";
  phonePlayer.start(b.address, privacy.checked);
  describePlayback(b, latestPlayer);
  showActive();
};

function describePlayback(book, state) {
  if (book !== phoneAudio) return;
  if (book === selected) phoneTracks = controls.tracks();
  const here = state?.matched && !state.away && !state.output_device;
  phonePlayer.describe(book, here ? {
    chapter: state.chapter,
    track: state.track,
    artists: state.item ? phoneTracks.find(track => track.item === state.item)?.artists : undefined,
  } : {});
}

function showPosition(state) {
  const t = state?.timing;
  const inChapter = state?.chapter_duration_seconds != null;
  const now = inChapter ? state.chapter_position_seconds : t?.position_seconds;
  const end = inChapter ? state.chapter_duration_seconds : t?.duration_seconds;
  el("chapter-name").textContent = state?.track ?? state?.chapter ?? "";
  el("progress").hidden = end == null;
  el("progress").value = end ? Math.min(1, now / end) : 0;
  el("time-now").textContent = end == null ? "" : stamp(now);
  el("time-end").textContent = end == null ? "" : stamp(end);
  const wholeTime = t ? (t.scope === "book" ? "Book" : "Media segment") + " \u00b7 " + stamp(t.position_seconds) + " of " + stamp(t.duration_seconds) : "";
  el("book-position").textContent = isMusic(selected) ? "" : inChapter ? wholeTime : t && t.scope !== "book"
    ? (state.chapter && selected?.copies.some(c => c.saved) ? "Times are for this chapter." : "Times are for this media segment.") : "";
  if (state?.contents_open && t?.scope !== "book") el("book-position").textContent += " Close Contents in View browser to return to book-time controls.";
  if (selected === active) {
    el("dock-position").textContent = remotePlayback(selected, state) ||
      [state?.track ?? state?.chapter, end == null ? "" : stamp(now) + " of " + stamp(end)].filter(Boolean).join(" \u00b7 ");
  }
}

async function readPlayer(book) {
  try {
    const response = await fetch("/api/collection/" + encodeURIComponent(book.id) + "/player", { cache: "no-store" });
    return response.ok ? await response.json() : null;
  } catch {
    return null; // Show the connection warning and keep the last confirmed playback details.
  }
}

// Keep following the sound if the phone locks with a different sheet open.
let checkingAudio = false;
async function followAudio(book, view) {
  if (checkingAudio || !book || book === selected || !phonePlayer.isActive() || !navigator.mediaSession) return;
  checkingAudio = true;
  const state = await readPlayer(book);
  checkingAudio = false;
  if (state && view === playerView) describePlayback(book, state);
}

async function refreshPlayer(book, view) {
  void followAudio(phoneAudio, view);
  const state = await readPlayer(book);
  if (selected !== book || view !== playerView) return;
  if (state) describePlayback(book, state);
  const btn = el("transport");
  btn.disabled = !!state?.away || !state?.matched || (!state.visible_transport && !state.native);
  btn.textContent = state?.playing ? "Pause" : "Play";
  if (book === active) {
    el("dock-transport").disabled = btn.disabled;
    el("dock-transport").textContent = btn.textContent;
  }
  const away = remotePlayback(book, state);
  el("play-state").textContent = !state
    ? "The household player could not be reached. Retrying…"
    : away || (state?.matched ? (state.playing ? "Playing" : "Paused")
      : state?.access_unconfirmed ? "Open this title in the household browser to check full-book access."
      : book === phoneAudio && phonePlayer.isActive() ? "Waiting for the household browser to confirm playback."
      : "Tap Listen on this device to start playback.");
  latestPlayer = state;
  const jump = controls.jumpSeconds(book);
  el("back-thirty").textContent = "−" + jump + " s";
  el("ahead-thirty").textContent = "+" + jump + " s";
  controls.musicControls(state);
  if (!controls.isSpeedBusy()) controls.showSpeed(state?.speed_percent);
  const t = state?.timing;
  const seekWindow = state?.seek;
  controls.setSeekWindow(seekWindow);
  el("seek-panel").hidden = !seekWindow && !state?.chapter_controls?.back && !state?.chapter_controls?.forward;
  if (savedBook(book)) {
    el("back-thirty").disabled = controls.isSeeking() || !state?.chapter_controls?.back;
    el("ahead-thirty").disabled = controls.isSeeking() || !state?.chapter_controls?.forward;
  }
  el("time-panel").hidden = savedBook(book) && !seekWindow;
  if (seekWindow && t && !state.chapter_controls) {
    el("back-thirty").disabled = controls.isSeeking() || Math.max(0, t.position_seconds - 30) < seekWindow.first;
    el("ahead-thirty").disabled = controls.isSeeking() || Math.min(t.duration_seconds, t.position_seconds + 30) > seekWindow.last;
  }
  showPosition(state);
  controls.chapterControls(state);
  controls.maybeReadLoanContents();
  controls.updateSeekForm();
  playerTimer = setTimeout(() => refreshPlayer(book, view), 2000);
}

function openSheet() { if (!sheet.open) sheet.showModal(); }
el("dock-open").onclick = () => { if (active) openBook(active); };
el("dock-transport").onclick = () => el("transport").click();
el("player-done").onclick = () => sheet.close();
sheet.addEventListener("click", event => { if (event.target === sheet) sheet.close(); });
sheet.addEventListener("close", () => {
  if (active) {
    if (selected !== active) { showBook(active); watch(active); }
  } else {
    selected = null;
    clearTimeout(playerTimer);
    playerView++;
  }
  showActive();
});

function watch(b, hydrate = false) {
  clearTimeout(playerTimer);
  selected = b;
  latestPlayer = null;
  el("player-said").textContent = "";
  showPosition(null);
  controls.resetForBook();
  const saved = b.copies.some(copy => copy.saved);
  el("contents-heading").textContent = isMusic(b) ? "Tracks" : "Table of contents";
  el("read-contents").textContent = isMusic(b) ? "Refresh tracks" : "Read contents";
  el("contents-panel").open = isMusic(b);
  el("contents-panel").hidden = false;
  el("time-panel").hidden = saved;
  el("back-thirty").textContent = saved ? "\u221215 s" : "\u221230 s";
  el("ahead-thirty").textContent = saved ? "+15 s" : "+30 s";
  el("read-details").hidden = isMusic(b);
  void controls.loadContents(b, false, hydrate);
  el("play-state").textContent = "Checking the household player…";
  el("book-position").textContent = "";
  el("transport").disabled = true;
  refreshPlayer(b, ++playerView);
}

function showBook(b) {
  shown = b;
  renderBookSheet(b);
}
el("copy-address").onclick = async () => {
  if (!shown) return;
  try { await navigator.clipboard.writeText(shown.address); el("book-said").textContent = "Address copied."; }
  catch { el("book-said").textContent = "Select and copy the address shown."; }
};
el("read-details").onclick = () => { if (shown) details(shown).catch(err => { el("book-said").textContent = err.message; }); };

function openBook(b) {
  if (b.direct_api) { bookSheet(b); return; }
  showBook(b);
  el("title-browser").href = inSession("/browser", laneFor(b));
  openSheet();
  if (selected !== b) watch(b, false);
  else if (controls.hasMissingContents()) void controls.loadContents(b, false, false);
  showActive();
}

el("transport").onclick = async () => {
  const b = selected;
  if (!b) return;
  const btn = el("transport");
  const cmd = btn.textContent === "Pause" ? "pause" : "play";
  btn.disabled = true;
  btn.textContent = cmd === "play" ? "Pause" : "Play";
  if (b === active) el("dock-transport").textContent = btn.textContent;
  if (cmd === "play" && !phoneAudio) { active = b; showActive(); }
  try {
    const response = await fetch("/api/collection/" + encodeURIComponent(b.id) + "/player", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ cmd }),
    });
    if (!response.ok && selected === b) el("player-said").textContent = (await response.json()).error;
    else if (selected === b) {
      clearTimeout(playerTimer);
      playerTimer = setTimeout(() => refreshPlayer(b, playerView), 250);
    }
  } catch {
    if (selected === b) el("player-said").textContent = "The player could not be reached.";
  }
};
player.onerror = () => { if (phonePlayer.isActive()) el("player-said").textContent = "Playback could not start. Open View browser to check the player."; };

const detailRequests = new Map();
function details(b, automatic = false) {
  if (detailRequests.has(b.id)) return detailRequests.get(b.id);
  const request = readDetails(b, automatic).catch(error => {
    if (!automatic) throw error;
    if (sheet.open && shown?.id === b.id) el("book-metadata-status").textContent = error.message;
  }).finally(() => detailRequests.delete(b.id));
  detailRequests.set(b.id, request);
  return request;
}
async function readDetails(b, automatic) {
  const status = el(automatic ? "book-metadata-status" : "book-said");
  if (!isMusic(b)) status.textContent = "Reading book details in the household browser…";
  const response = await fetch("/api/collection/" + encodeURIComponent(b.id) + "/details", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ open: true }),
  });
  if (automatic && (!sheet.open || shown?.id !== b.id)) return;
  await loadShelf();
  const fresh = books.find(x => x.id === b.id);
  if (!fresh || shown?.id !== b.id || (automatic && !sheet.open)) return;
  showBook(fresh);
  if (savedBook(fresh) && !isMusic(fresh)) void controls.loadContents(fresh, false);
  if (automatic) {
    if (isMusic(fresh)) return;
    if (!response.ok) status.textContent = (await response.json().catch(() => ({}))).error || "Could not read book details.";
    else if (!fresh.details.description) status.textContent = "The source did not show a description.";
    return;
  }
  if (!response.ok) throw new Error((await response.json()).error || "Could not save details.");
  if (!el("book-page-warning").hidden) { el("book-said").textContent = "Some details need another check."; return; }
  el("book-said").textContent = response.headers.get("opry-cover-read") === "no"
    ? "Book details saved. The cover was unreadable. Let it load in View browser, then read details again."
    : "Book details saved.";
}

const editionSheet = el("edition-sheet");
el("edition-done").onclick = () => editionSheet.close();
const openEdition = group => chooseEdition(editionSheet, group, openBook);

function draw() {
  const { loans, rest, split } = browse(works(books));
  el("on-loan").hidden = !loans.length;
  el("loans").replaceChildren(...shelfCards(loans, inUse, openBook, openEdition));
  el("rest-heading").hidden = !split;
  el("titles").replaceChildren(...shelfCards(rest, inUse, openBook, openEdition));
}

const laneFor = b => sessions.find(s => s.title_id === b.id)?.id;
let sessionsDrawn = "";
function drawSessions() {
  if (shown) el("title-browser").href = inSession("/browser", laneFor(shown));
  const rows = sessions.map(session => {
    const branch = liveRoots.find(r => r.id === session.id)?.branches.find(b => b.listener);
    const book = books.find(b => b.id === (session.title_id ?? branch?.id));
    const ready = session.enabled && session.connected;
    const state = !ready ? "Unavailable" : session.playing ? "Playing" : "Paused";
    const words = [session.label || book?.title || "Browser audio", state, branch?.report?.speaker].filter(Boolean).join(" · ");
    return { session, book: ready ? book : null, words };
  });
  const now = JSON.stringify(rows.map(row => [row.session.id, row.book?.id, row.words, row.book === active]));
  el("listening-sessions").hidden = rows.length < 2;
  if (now === sessionsDrawn) return;
  sessionsDrawn = now;
  el("session-controls").replaceChildren(...rows.map(({ session, book, words }) => {
    if (!book) {
      const link = element("a", words, "button");
      link.href = inSession("/browser", session.id);
      return link;
    }
    const pick = button(words, () => { if (!phoneAudio) active = book; openBook(book); });
    if (book === active) pick.setAttribute("aria-current", "true");
    return pick;
  }));
}

const refreshSessions = watchSessions(list => { sessions = list; drawSessions(); });
new EventSource("/api/v1/events").addEventListener("state", event => {
  liveRoots = JSON.parse(event.data).roots;
  refreshSessions();
  const now = new Set(liveRoots.flatMap(root => root.branches).filter(branch => branch.listener).map(branch => whole(branch.address)));
  const same = now.size === inUse.size && [...now].every(address => inUse.has(address));
  inUse = now;
  if (!same) draw();
});
onBrowse(draw);
