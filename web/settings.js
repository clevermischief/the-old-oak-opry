// Settings: what belongs to neither a book nor a website. Light or dark, the household
// browser's health and how many recordings it plays at once, the remote control addresses and
// what this Opry is.
const byId = (id) => document.getElementById(id);

// ---- light or dark ----

for (const option of document.querySelectorAll('input[name="theme"]')) {
  option.checked = option.value === window.opryTheme.choice();
  option.addEventListener("change", () => window.opryTheme.set(option.value));
}

// ---- the household browser ----

function time(seconds) {
  const parts = [Math.floor(seconds / 60) % 60, seconds % 60];
  if (seconds >= 3600) parts.unshift(Math.floor(seconds / 3600));
  return parts.map((n, i) => (i ? String(n).padStart(2, "0") : String(n))).join(":");
}

function display(report) {
  const said = byId("inspect-status");
  if (!report.on_site) {
    said.textContent = "The browser is showing another site. Open the library when you are ready.";
    return;
  }
  const count = (n, noun) => n + " " + noun + (n === 1 ? "" : "s");
  byId("observed").textContent = report.loans
    ? `Listening links for ${count(report.recordings, "recording")} across ${count(report.loans, "loan")} on this page.`
    : "No direct loan links were identified on this page.";
  byId("clock").textContent = report.player
    ? `${report.player.state} · ${time(report.player.position_seconds)} of ${time(report.player.duration_seconds)} on the player clock.`
    : "";
  const marks = report.labels.join(", ");
  said.textContent = [marks ? "Visible controls and headings include " + marks + "." : "", report.limited ? "Only part of the page could be checked." : ""].filter(Boolean).join(" ");
  byId("result").hidden = false;
}

byId("inspect").addEventListener("click", async () => {
  const button = byId("inspect");
  const said = byId("inspect-status");
  byId("result").hidden = true;
  button.disabled = true;
  said.textContent = "Checking the current page…";
  try {
    const response = await fetch("/api/library/action", { method: "POST", cache: "no-store", headers: { "Content-Type": "application/json" }, body: JSON.stringify("inspect") });
    const answer = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(answer.error || (response.status === 404 ? "This installation has no household browser." : "Opry could not complete the request."));
    display(answer);
  } catch (error) {
    said.textContent = error.message;
  } finally {
    button.disabled = false;
  }
});

// ---- the remote control addresses ----

async function copy(field, message) {
  const said = byId("remote-status");
  try {
    await navigator.clipboard.writeText(field.value);
    said.textContent = message;
  } catch {
    field.focus();
    field.select();
    said.textContent = "Select and copy the address shown.";
  }
}

async function remote() {
  const response = await fetch("/api/collection?covers=links", { cache: "no-store" });
  if (!response.ok) return;
  const data = await response.json();
  byId("remote-panel").hidden = !data.remote_url;
  if (!data.remote_url) return;
  byId("remote-url").value = new URL(data.remote_url, location.href).href;
  byId("copy-remote").addEventListener("click", () => copy(byId("remote-url"), "Remote control address copied."));
  const tracks = [
    ["back_30_url", "Back 30"],
    ["forward_30_url", "Forward 30"],
    ["previous_chapter_url", "Previous chapter"],
    ["next_chapter_url", "Next chapter"],
  ];
  byId("remote-tracks").replaceChildren(
    ...tracks
      .filter(([key]) => data[key])
      .map(([key, label]) => {
        const button = document.createElement("button");
        button.type = "button";
        button.textContent = "Copy " + label;
        button.addEventListener("click", () => {
          const field = byId("command-url");
          field.value = new URL(data[key], location.href).href;
          byId("command-label").textContent = label + " address";
          byId("command-address").hidden = false;
          return copy(field, label + " address copied.");
        });
        return button;
      }),
  );
}

// ---- what this Opry is ----

async function about() {
  const said = byId("about");
  try {
    const response = await fetch("/api/v1/info", { cache: "no-store" });
    if (!response.ok) throw new Error("no answer");
    const info = await response.json();
    said.textContent = `${info.name} ${info.version} · MP3 ${info.format.bit_rate_kbps} kbit/s for a speaker that has not been checked`;
    byId("sign-in").textContent = info.sign_in ? "" : "Sign-in is off while Opry is being tested. Anyone on this network can open these pages.";
  } catch {
    said.textContent = "Opry is not answering.";
  }
}

// ---- what each speaker is sent ----

async function speakers() {
  try {
    const response = await fetch("/api/v1/speakers", { cache: "no-store" });
    if (!response.ok) return;
    const all = (await response.json()).speakers ?? [];
    if (!all.length) return;
    const count = (n, one, many) => `${n} ${n === 1 ? one : many}`;
    const named = all.filter((s) => s.name).length;
    const own = all.filter((s) => s.format && !s.format.lapsed && s.format.format !== "mp3").length;
    const look = all.filter((s) => s.asking || s.format?.lapsed).length;
    byId("speakers-said").textContent =
      `${count(all.length, "speaker", "speakers")} seen, ${named} named, ${count(own, "with a better format", "with a better format")}.` +
      (look ? ` ${count(look, "needs", "need")} a look.` : "");
  } catch {
    // The line keeps what the page came with.
  }
}

// ---- how long Opry keeps who listened ----

let keptDays = 0;

function showDays(days) {
  keptDays = days;
  const menu = byId("history-days");
  if (![...menu.options].some((option) => Number(option.value) === days)) menu.add(new Option(days + (days === 1 ? " day" : " days"), String(days)));
  menu.value = String(days);
  menu.disabled = false;
  byId("history-confirm").hidden = true;
}

async function keep(days) {
  const said = byId("history");
  try {
    const response = await fetch("/api/v1/activity", { method: "PUT", cache: "no-store", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ days }) });
    const answer = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(answer.error || "Opry could not save that.");
    showDays(answer.days);
    said.textContent = answer.days === 0 ? "Opry keeps no history now, and has forgotten what it kept." : `Saved. Visits are kept for ${answer.days} ${answer.days === 1 ? "day" : "days"}.`;
  } catch (error) {
    showDays(keptDays);
    said.textContent = error.message;
  }
}

byId("history-days").addEventListener("change", () => {
  const days = Number(byId("history-days").value);
  byId("history").textContent = "";
  // Keeping less forgets something for good, so that asks first.
  if (days >= keptDays) return void keep(days);
  byId("history-question").textContent = days === 0 ? "Keep no history? Every visit Opry has kept is forgotten now." : `Keep ${days} days? Visits older than that are forgotten now.`;
  byId("history-confirm").hidden = false;
  byId("history-keep").focus();
});
byId("history-keep").addEventListener("click", () => showDays(keptDays));
byId("history-sure").addEventListener("click", () => keep(Number(byId("history-days").value)));

async function history() {
  try {
    const response = await fetch("/api/v1/activity", { cache: "no-store" });
    if (!response.ok) throw new Error("no answer");
    showDays((await response.json()).days);
    byId("history").textContent = "";
  } catch {
    byId("history").textContent = "Opry is not answering.";
  }
}

// ---- whether system usage is recorded ----

let usageOn = true;

function showUsage(on) {
  usageOn = on;
  const menu = byId("usage-keep");
  menu.value = on ? "on" : "off";
  menu.disabled = false;
  byId("usage-confirm").hidden = true;
}

async function recordUsage(on) {
  const said = byId("usage-said");
  try {
    const response = await fetch("/api/v1/stats", { method: "PUT", cache: "no-store", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ enabled: on }) });
    const answer = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(answer.error || "Opry could not save that.");
    showUsage(answer.enabled);
    said.textContent = answer.enabled ? "Saved. Opry records system usage." : "Saved. Opry records no system usage, and has erased what it kept.";
  } catch (error) {
    showUsage(usageOn);
    said.textContent = error.message;
  }
}

byId("usage-keep").addEventListener("change", () => {
  const on = byId("usage-keep").value === "on";
  byId("usage-said").textContent = "";
  // Turning it off erases what was recorded, so that asks first.
  if (on) return void recordUsage(true);
  byId("usage-confirm").hidden = false;
  byId("usage-leave").focus();
});
byId("usage-leave").addEventListener("click", () => showUsage(usageOn));
byId("usage-sure").addEventListener("click", () => recordUsage(false));

async function usage() {
  const said = byId("usage-said");
  try {
    const response = await fetch("/api/v1/stats?window=24h", { cache: "no-store" });
    // Only a super admin sees this card; anyone else is told nothing here.
    if (response.status === 403) return void (said.textContent = "");
    if (!response.ok) throw new Error("no answer");
    showUsage((await response.json()).enabled);
    said.textContent = "";
  } catch {
    said.textContent = "Opry is not answering.";
  }
}

// ---- how many recordings the browser plays at once, and its memory ----

let streamLimit = 0; // what Opry last said the limit is; none yet
let streamsTimer;
let streamsAsked = 0; // only the latest question sets the next one
const megabytes = (n) => `${n} MB`;
const recordings = (n) => (n === 1 ? "1 recording" : `${n} recordings`);

function showStreams(view) {
  const menu = byId("streams-limit");
  const most = Math.max(view.most, view.limit);
  if (menu.options.length !== most) menu.replaceChildren(...Array.from({ length: most }, (_, at) => new Option(String(at + 1), String(at + 1))));
  // A menu a parent has open is theirs until they leave it.
  if (!streamLimit || document.activeElement !== menu) menu.value = String(view.limit);
  streamLimit = view.limit;
  menu.disabled = false;
  byId("streams-use").textContent = `${view.in_use} of ${view.limit} in use now`;
}

async function limitStreams(limit) {
  const said = byId("streams-said");
  said.textContent = "";
  try {
    const response = await fetch("/api/v1/streams", { method: "PUT", cache: "no-store", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ limit }) });
    const answer = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(answer.error || "Opry could not save that.");
    showStreams(answer);
    byId("streams-limit").value = String(answer.limit);
    said.textContent = `Saved. The browser may play ${recordings(answer.limit)} at once.` + (answer.in_use > answer.limit ? " Those playing now carry on." : "");
  } catch (error) {
    byId("streams-limit").value = String(streamLimit);
    said.textContent = error.message;
  }
}

byId("streams-limit").addEventListener("change", () => limitStreams(Number(byId("streams-limit").value)));

/** The browser's memory, as the tab list reports it. A browser that is asleep reports none. */
async function browserMemory() {
  let memory = null;
  try {
    const response = await fetch("/api/browser/tabs", { cache: "no-store" });
    if (response.ok) memory = (await response.json()).memory;
  } catch {
    // Nothing to show; the line below says so.
  }
  const limit = memory?.limit_mb == null ? "no limit set" : megabytes(memory.limit_mb);
  byId("browser-memory").textContent =
    memory?.used_mb == null
      ? "Browser memory cannot be read now" + (memory?.limit_mb == null ? "." : `; its limit is ${limit}.`)
      : "Browser memory: " + megabytes(memory.used_mb) + (memory.limit_mb == null ? ", " : " of ") + limit;
}

/** Asked again every five seconds while the page is in view, so "in use now" stays true. */
async function streams() {
  clearTimeout(streamsTimer);
  const asked = ++streamsAsked;
  if (document.hidden) return;
  const said = byId("streams-said");
  try {
    const response = await fetch("/api/v1/streams", { cache: "no-store" });
    if (!response.ok) throw new Error("no answer");
    const first = !streamLimit;
    showStreams(await response.json());
    if (first) said.textContent = "";
  } catch {
    if (!streamLimit) said.textContent = "Opry is not answering.";
  }
  await browserMemory();
  if (asked === streamsAsked && !document.hidden) streamsTimer = setTimeout(streams, 5000);
}
document.addEventListener("visibilitychange", streams);

// ---- automatic periodic sync for personal servers ----

let directSyncMinutes = 15;

function showDirectSync(minutes) {
  directSyncMinutes = minutes;
  const menu = byId("direct-sync-minutes");
  if (!menu) return;
  if (![...menu.options].some((option) => Number(option.value) === minutes)) {
    menu.add(new Option(`Every ${minutes} minutes`, String(minutes)));
  }
  menu.value = String(minutes);
  menu.disabled = false;
}

async function saveDirectSync(minutes) {
  const said = byId("direct-sync-said");
  if (!said) return;
  said.textContent = "Saving…";
  try {
    const response = await fetch("/api/direct/sync-interval", {
      method: "PUT",
      cache: "no-store",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ minutes }),
      signal: AbortSignal.timeout(10000),
    });
    const answer = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(answer.error || "Opry could not save that.");
    showDirectSync(answer.minutes);
    said.textContent = answer.minutes === 0 ? "Saved. Automatic sync is off." : `Saved. Personal servers refresh every ${answer.minutes} minutes.`;
  } catch (error) {
    showDirectSync(directSyncMinutes);
    said.textContent = error.message;
  }
}

const directSyncMenu = byId("direct-sync-minutes");
if (directSyncMenu) {
  directSyncMenu.addEventListener("change", () => saveDirectSync(Number(directSyncMenu.value)));
}

async function loadDirectSync() {
  const said = byId("direct-sync-said");
  if (!said) return;
  try {
    const response = await fetch("/api/direct/sync-interval", { cache: "no-store", signal: AbortSignal.timeout(8000) });
    if (!response.ok) throw new Error("no answer");
    showDirectSync((await response.json()).minutes);
    said.textContent = "";
  } catch {
    said.textContent = "Opry is not answering.";
  }
}

remote().catch(err => {
  byId("remote-status").textContent = err?.message || "Could not load remote control addresses.";
});
speakers();
about();
history();
usage();
loadDirectSync();
streams();
