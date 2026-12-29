// Activity: what is playing now and who has listened. Each active source shows what
// Opry knows of its sound and the speakers taking it: each one's name, the format it is sent,
// why, and how fast it reads, with a way to name it, change its format or end its stream.
// Every piece of text from the trunk goes in as text, never as markup.
import { busy, button, element, fallback, formatMenu, nameButton, received, sameQuestion, send, title, where } from "/speaker-ui.js";

const byId = (id) => document.getElementById(id);
const said = (words) => (byId("status").textContent = words);

const clock = new Intl.DateTimeFormat(undefined, { timeStyle: "short" });
const date = new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long" });

/** How long something lasted, in the largest two units that matter. */
function lasted(seconds) {
  const minutes = Math.round(seconds / 60);
  if (seconds < 60) return "under a minute";
  if (minutes < 60) return minutes + " min";
  return Math.floor(minutes / 60) + " h " + (minutes % 60) + " min";
}

function dayName(when) {
  const start = (d) => new Date(d).setHours(0, 0, 0, 0);
  const days = Math.round((start(Date.now()) - start(when)) / 86400000);
  return days === 0 ? "Today" : days === 1 ? "Yesterday" : date.format(when);
}

let covers = new Map(); // a title's id -> its cover
let hosts = {}; // an address at home -> what the home's name server calls it
let formats = []; // every format a speaker can be sent, best first
let drawn = ""; // what the page last drew, so nothing is redrawn under a finger for no reason

/** A title's cover, or the first letter of what was listened to. */
function art(entry) {
  const cover = covers.get(entry.branch_id);
  if (!cover) return element("span", (entry.label || "A").charAt(0).toUpperCase(), "visit-art cover-fallback");
  const picture = element("img", "", "visit-art");
  picture.alt = "";
  picture.loading = "lazy";
  picture.src = cover;
  return picture;
}

/** Who listened: the name a parent gave the speaker, else the home's name for its address. */
function listener(entry) {
  if (!entry.from) return "";
  return entry.speaker ? `${entry.speaker} (${entry.from})` : where(entry.from, hosts);
}

// ---- playing now ----

const KINDS = { browser: "Household browser capture", tone: "Generated test tone", receiver: "Receiver", check: "Opry's test music" };
const STATES = { playing: ["Playing", "ok"], paused: ["Paused", ""], nothing: ["Nothing ready", "warn"], unknown: ["Away", "warn"] };

function sound(source) {
  const s = source.sound;
  if(source.kind === "direct") {
    if(!s.rate) return "Waiting for the recording’s audio format";
    return ["Direct library audio",source.codec?.toUpperCase(), (s.rate/1000)+" kHz", s.bits ? s.bits+"-bit" : "", s.channels===2 ? "stereo" : s.channels+" channel"+(s.channels===1 ? "" : "s")].filter(Boolean).join(" · ");
  }
  return `Source: ${KINDS[source.kind] ?? "Source"} · ${s.rate / 1000} kHz · ${s.bits}-bit · ${s.channels === 2 ? "stereo" : s.channels + " channels"}`;
}

function taking(speaker) {
  if (speaker.taking === "checking") return ["Sound check step " + speaker.step, "ok"];
  if (speaker.taking === "counting_down") return ["Counting down", "warn"];
  if (speaker.taking === "waiting") return ["Waiting for the source", "warn"];
  return ["Listening", "ok"];
}

/** One speaker on a source, with what it is sent and what a parent can do. */
function speakerRow(speaker, source) {
  const row = element("li");
  const head = element("div", "", "speaker-head");
  const [label, tone] = taking(speaker);
  head.append(element("span", title(speaker), "speaker-name"), element("span", label, "pill " + tone));
  const since = speaker.since ? " · since " + clock.format(new Date(speaker.since)) : "";
  row.append(head, element("span", where(speaker.from, hosts) + since, "hint"));
  const rate = speaker.kbps == null ? "" : ` · reading ${speaker.kbps} kbit/s`;
  let delivery=received(speaker.format,formats);
  if(speaker.profile && ["wav","flac"].includes(speaker.format)){
    const [hz,bits]=speaker.profile;
    delivery=speaker.format.toUpperCase()+" · "+hz/1000+" kHz · "+bits+"-bit stereo";
    if(source.sound.rate && source.sound.rate!==hz)delivery+=" · resampled";
    if(source.sound.bits>bits)delivery+=" · reduced precision";
    if(source.sound.channels>2)delivery+=" · mixed to stereo";
  }
  row.append(element("span","Gets "+delivery+rate));
  if (speaker.label && speaker.taking !== "checking") row.append(element("span", "Address: " + speaker.label, "hint"));
  if (speaker.fallback) row.append(element("span", fallback(speaker.fallback), "hint"));
  const known = { addr: speaker.from, name: speaker.name };
  if (speaker.asking) row.append(element("p", "This may not be the speaker that was named at this address. Answer on the Speakers page.", "hint"));
  if (!speaker.from) return row;
  const actions = element("div", "", "actions");
  if (!speaker.asking) actions.append(nameButton(known, refresh, said));
  if (speaker.listener != null) {
    actions.append(
      button("Disconnect", "danger", async () => {
        try {
          await send("POST", `/api/v1/listeners/${speaker.listener}/disconnect`, {});
          said(`${title(speaker)} was disconnected. A speaker may ask again by itself.`);
          refresh();
        } catch (error) {
          said(error.message);
        }
      }),
    );
  }
  row.append(actions);
  if (!speaker.asking && speaker.taking !== "checking") row.append(formatMenu(known, speaker.fallback ? "" : speaker.format, formats, refresh, said));
  return row;
}

function sourceCard(source) {
  const card = element("div", "", "card");
  const top = element("div", "", "card-top");
  const [state, tone] = source.state ? STATES[source.state] ?? ["", ""] : ["", ""];
  top.append(element("h3", source.name), element("span", state, "pill " + tone));
  card.append(top);
  const playing = [source.title, source.artist].filter(Boolean).join(" · ");
  if (playing) card.append(element("p", playing, "title"));
  card.append(element("p", sound(source), "hint"));
  if (!source.speakers.length) {
    card.append(element("p", "No speaker is on it.", "quiet"));
    return card;
  }
  const list = element("ul", "", "speaker-list");
  list.append(...source.speakers.map(speaker=>speakerRow(speaker,source)));
  card.append(list);
  return card;
}

function showPlaying(playing) {
  byId("now-none").textContent = "Nothing is playing.";
  byId("now-none").hidden = playing.length > 0;
  byId("playing").replaceChildren(...playing.map(sourceCard));
}

// ---- downloads ----

const SHOWN_DOWNLOADS = 5;
const DOWNLOADS = {
  waiting: ["Waiting its turn", "warn"],
  downloading: ["Downloading", "warn"],
  done: ["Copied", "ok"],
  failed: ["Did not download", "bad"],
  stopped: ["Stopped", ""],
};

/** One title an app asked for: which app, which title, when, and how it went. */
function downloadRow(download) {
  const [state, tone] = DOWNLOADS[download.state] ?? ["", ""];
  const item = element("li", "", "visit");
  const what = element("div", "", "visit-what");
  const asked = new Date(download.asked);
  what.append(
    element("strong", download.title),
    element("span", `Asked for by ${download.app}`, "hint"),
    element("span", `${download.source} · ${dayName(asked)} ${clock.format(asked)}`, "visit-when"),
    element("span", state, "pill " + tone),
  );
  item.append(art({ branch_id: download.item, label: download.title }), what);
  return item;
}

function showDownloads(downloads) {
  byId("downloads-section").hidden = downloads.length === 0;
  // What is arriving comes first, however many are waiting behind it.
  const arriving = (download) => download.state === "downloading";
  const sorted = [...downloads.filter(arriving), ...downloads.filter((download) => !arriving(download))];
  byId("downloads").replaceChildren(...sorted.slice(0, SHOWN_DOWNLOADS).map(downloadRow));
  byId("downloads-rest").replaceChildren(...sorted.slice(SHOWN_DOWNLOADS).map(downloadRow));
  byId("downloads-more").hidden = sorted.length <= SHOWN_DOWNLOADS;
}

// ---- who listened ----

/** A pause this short is a speaker moving to the next chapter, or a moment's break, not a new sitting. */
const BREAK = 2 * 60 * 1000;
const opened = new Set(); // the rows whose sittings a parent has opened

/** One day's visits by title, the latest first. A title's visits from one speaker join into sittings. */
function byTitle(visits) {
  const titles = new Map();
  for (const visit of visits) {
    const name = (visit.label || "An address").trim();
    const key = visit.label ? name.toLocaleLowerCase() : visit.branch_id;
    if (!titles.has(key)) titles.set(key, { key, name, branch_id: visit.branch_id, label: visit.label, visits: [], seconds: 0 });
    const title = titles.get(key);
    title.visits.push(visit);
    title.seconds += (new Date(visit.ended) - new Date(visit.began)) / 1000;
  }
  for (const title of titles.values()) {
    title.sittings = [];
    for (const visit of [...title.visits].sort((a, b) => new Date(a.began) - new Date(b.began))) {
      const who = [visit.source, listener(visit)].filter(Boolean).join(" · ");
      const [began, ended] = [new Date(visit.began), new Date(visit.ended)];
      const last = title.sittings.filter((sitting) => sitting.who === who).at(-1);
      if (last && began - last.ended <= BREAK) {
        last.ended = new Date(Math.max(last.ended, ended));
        last.seconds += (ended - began) / 1000;
      } else title.sittings.push({ who, began, ended, seconds: (ended - began) / 1000 });
    }
  }
  return [...titles.values()];
}

const span = (sitting) => clock.format(sitting.began) + " – " + clock.format(sitting.ended) + " · " + lasted(sitting.seconds);

/** One title on one day: how long it was listened to, by whom, and its sittings when there were several. */
function titleRow(title, day) {
  const item = element("li", "", "visit");
  const what = element("div", "", "visit-what");
  const people = [...new Set(title.sittings.map((sitting) => sitting.who))].filter(Boolean);
  what.append(element("strong", title.name), ...people.map((who) => element("span", who, "hint")));
  item.append(art(title), what);
  if (title.sittings.length === 1) {
    what.append(element("span", span(title.sittings[0]), "visit-when"));
    return item;
  }
  what.append(element("span", lasted(title.seconds) + " in all", "visit-when"));
  const more = element("details", "", "visit-sittings");
  const key = day + "/" + title.key;
  more.open = opened.has(key);
  more.addEventListener("toggle", () => (more.open ? opened.add(key) : opened.delete(key)));
  const list = element("ul");
  list.append(...[...title.sittings].reverse().map((sitting) => element("li", span(sitting) + (people.length > 1 ? " · " + sitting.who : ""), "visit-when")));
  more.append(element("summary", title.sittings.length + " sittings"), list);
  item.append(more);
  return item;
}

/** Where a title's cover is: with the title, or kept by the household's own library server. */
function artwork(title) {
  if (title.cover_url) return title.cover_url;
  return title.direct_api && title.accounts?.length && title.has_art !== false ? `/api/direct/books/${encodeURIComponent(title.id)}/cover` : null;
}

/** The covers of the household's titles, for the rows that are titles. An Opry with no collection has none. */
async function loadCovers() {
  try {
    const response = await fetch("/api/collection?covers=links", { cache: "no-store", signal: AbortSignal.timeout(10000) });
    if (!response.ok) return;
    covers = new Map((await response.json()).titles.map((title) => [title.id, artwork(title)]).filter(([, cover]) => cover));
  } catch {
    // The rows show a letter instead.
  }
}

function showPast(past, days) {
  const groups = new Map();
  for (const visit of past) {
    const ended = new Date(visit.ended);
    const name = dayName(ended);
    if (!groups.has(name)) groups.set(name, []);
    groups.get(name).push(visit);
  }
  byId("past").replaceChildren(
    ...[...groups].map(([name, visits]) => {
      const list = element("ul", "", "list");
      list.append(...byTitle(visits).map((title) => titleRow(title, name)));
      const group = element("div", "", "stack");
      group.append(element("h3", name, "hint"), list);
      return group;
    }),
  );
  const none = byId("past-none");
  none.hidden = past.length > 0 || days === 0;
  none.textContent = "Nothing has been listened to yet.";
  byId("kept").textContent =
    days === 0
      ? "This Opry keeps no history. Only what is playing now is shown."
      : `Opry keeps this for ${days} ${days === 1 ? "day" : "days"}, then forgets it. A fetch of a few seconds is not kept.`;
}

let timer;
async function refresh() {
  clearTimeout(timer);
  if (document.hidden) return;
  try {
    const response = await fetch("/api/v1/activity", { cache: "no-store", signal: AbortSignal.timeout(10000) });
    if (!response.ok) throw new Error("no answer");
    const activity = await response.json();
    const now = JSON.stringify(activity);
    // A parent typing a name or choosing from a menu keeps what they see until they finish.
    if (now !== drawn && !busy(byId("playing"))) {
      drawn = now;
      hosts = activity.hosts ?? {};
      formats = activity.formats ?? formats;
      showPlaying(activity.playing ?? []);
      byId("requests").replaceChildren(...(activity.requests || []).map(([ip,why])=>element("p",where(ip,hosts)+" · "+why,"notice")));
      showDownloads(activity.downloads ?? []);
      showPast(activity.past, activity.days);
    }
  } catch {
    byId("now-none").hidden = false;
    byId("now-none").textContent = "Opry is not answering.";
  }
  timer = setTimeout(refresh, 3000);
}

document.addEventListener("visibilitychange", refresh);
loadCovers().then(refresh);
