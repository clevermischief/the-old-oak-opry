// The sound check, on the Speakers page: how a parent finds the best format a speaker
// plays. A speaker plays the check address; this shows the step it is on and takes the answer,
// from this phone's microphone (hear.js) or from a tap. The list of speakers is speakers.js.
// Text from the trunk goes in as text.
import { cannotListen, listen } from "/hear.js";

const byId = (id) => document.getElementById(id);
const said = byId("status");

let formats = []; // Opry's formats, best first: { id, name, tones }
let timer;
let asked = 0; // only the latest question draws the page

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function button(words, className, press) {
  const node = element("button", words, className);
  node.type = "button";
  node.addEventListener("click", press);
  return node;
}

const nameOf = (id) => formats.find((format) => format.id === id)?.name ?? "the usual format";

/** Makes one call that changes something, says how it went and has the whole page drawn again. */
async function change(method, path, body, done) {
  try {
    const response = await fetch(path, { method, cache: "no-store", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body ?? {}) });
    const answer = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(answer.error || "Opry could not do that.");
    said.textContent = done;
    window.dispatchEvent(new Event("opry-speakers"));
    return true;
  } catch (error) {
    said.textContent = error.message;
    return false;
  }
}

const answerPath = (addr) => "/api/v1/soundcheck/speakers/" + encodeURIComponent(addr) + "/answer";

/** A menu of every format, for choosing one by hand. */
function menu(label, chosen, pick) {
  const field = element("label", label);
  const select = element("select");
  if (!chosen) select.add(new Option("Choose…", ""));
  for (const format of formats) select.add(new Option(format.name, format.id));
  select.value = chosen ?? "";
  select.addEventListener("change", () => {
    select.blur(); // the page is drawn again once the menu is let go
    if (select.value) pick(select.value);
  });
  field.append(select);
  return field;
}

const choose = (addr) => (format) => change("PUT", "/api/v1/speakers/" + encodeURIComponent(addr), { format }, `Saved. ${addr} now gets ${nameOf(format)}.`);

// ---- the checks under way ----

const STAGES = {
  waiting: ["Waiting", "", (check) => (check.step > 1 ? `The step before was not heard. Play the check address on the speaker again to try ${nameOf(check.format)}.` : "Play the check address on this speaker.")],
  playing: ["Playing now", "ok", () => "The speaker is taking this step now. Do you hear the signal and the music?"],
  left_early: ["Stopped", "warn", () => "The speaker stopped after a moment. Play the check address again: it tries this step once more, then the next format."],
  unanswered: ["Needs an answer", "warn", () => "The speaker took this step. Did the music come out of it?"],
  passed: ["Saved", "ok", (check) => `This speaker now gets ${nameOf(check.format)}.`],
  none_heard: ["Nothing heard", "bad", () => "Nothing was heard on any step, so the speaker keeps MP3 at 128 kbit/s. Check its volume, then play the check address to start again."],
};

function checkCard(check) {
  const [label, tone, words] = STAGES[check.stage] ?? ["", "", () => ""];
  const card = element("div", "", "card");
  const top = element("div", "", "card-top");
  top.append(element("h3", check.addr), element("span", label, "pill " + tone));
  card.append(top);
  if (check.format) card.append(element("p", `Step ${check.step} of ${check.of} · ${nameOf(check.format)}`));
  card.append(element("p", words(check), "hint"));
  const played = ["playing", "left_early", "unanswered"].includes(check.stage);
  const open = played || check.stage === "waiting";
  if (open) {
    const answers = element("div", "", "pair");
    const yes = button("I heard the music", "primary", () => change("POST", answerPath(check.addr), { heard: true }, `Saved. ${check.addr} now gets ${nameOf(check.format)}.`));
    yes.disabled = !played;
    const no = button(played ? "I heard nothing" : "Skip this format", "", () => change("POST", answerPath(check.addr), { heard: false }, "Play the check address on the speaker again for the next format."));
    answers.append(yes, no);
    card.append(answers);
  }
  if (check.stage !== "passed") card.append(menu("Or choose its format by hand", "", choose(check.addr)));
  return card;
}

let drawn = ""; // what the page last drew, so that nothing is redrawn under a finger for no reason

function draw(view) {
  formats = view.formats ?? formats;
  const field = byId("check-url");
  // An open menu is a parent's until they leave it.
  if (document.activeElement?.tagName === "SELECT") return;
  const now = JSON.stringify(view);
  if (now === drawn) return;
  drawn = now;
  if (view.address) field.value = new URL(view.address, location.href).href;
  const checks = view.checks ?? [];
  byId("checks").replaceChildren(...(checks.length ? checks.map(checkCard) : [element("p", "No speaker is being checked. Play the address above on one.", "quiet")]));
}

/** Asked again every second and a half while the page is in view, so a step shows as it plays. */
async function refresh() {
  clearTimeout(timer);
  const mine = ++asked;
  if (document.hidden) return;
  try {
    const response = await fetch("/api/v1/soundcheck", { cache: "no-store" });
    if (!response.ok) throw new Error("no answer");
    const view = await response.json();
    if (mine === asked) draw(view);
  } catch {
    if (!formats.length) byId("checks").replaceChildren(element("p", "Opry is not answering.", "quiet"));
  }
  if (mine === asked && !document.hidden) timer = setTimeout(refresh, 1500);
}

byId("copy-check").addEventListener("click", async () => {
  const field = byId("check-url");
  try {
    await navigator.clipboard.writeText(field.value);
    said.textContent = "Sound check address copied.";
  } catch {
    field.focus();
    field.select();
    said.textContent = "Select and copy the address shown.";
  }
});

// ---- this phone's microphone ----

let stop = null; // lets the microphone go, while it is listening
let reporting = false;

function stopListening(words) {
  stop?.();
  stop = null;
  byId("listen").textContent = "Listen with this device";
  byId("level").hidden = true;
  byId("listen-status").textContent = words;
}

/** A step's signal was heard. Opry is told which step, and nothing else. */
async function heard(format) {
  if (reporting) return;
  reporting = true;
  byId("listen-status").textContent = `Heard the signal for ${nameOf(format)}…`;
  const kept = await change("POST", "/api/v1/soundcheck/heard", { format }, `Heard it. That speaker now gets ${nameOf(format)}.`);
  byId("listen-status").textContent = kept ? `Heard ${nameOf(format)}, and saved it. Still listening.` : `Heard the signal for ${nameOf(format)}, but no check is on that step. Still listening.`;
  // The same signal sounds again at the end of the step: one report is enough.
  setTimeout(() => (reporting = false), 5000);
}

byId("listen").addEventListener("click", async () => {
  if (stop) return stopListening("Stopped listening.");
  const cannot = cannotListen();
  if (cannot) return void (byId("listen-status").textContent = cannot);
  try {
    byId("listen-status").textContent = "Asking for the microphone…";
    stop = await listen(formats, heard, (loud) => (byId("level").value = Math.min(1, loud * 8)));
    byId("listen").textContent = "Stop listening";
    byId("level").hidden = false;
    byId("listen-status").textContent = "Listening. Start the check on the speaker and hold this device near it.";
  } catch {
    stopListening("This device did not allow the microphone. Answer by hand instead.");
  }
});
window.addEventListener("opry-speakers", refresh);
document.addEventListener("visibilitychange", () => {
  // A phone stops a hidden page's microphone anyway; say so rather than seem to listen.
  if (document.hidden && stop) stopListening("Stopped listening while the page was hidden.");
  refresh();
});

const cannot = cannotListen();
if (cannot) {
  byId("listen").disabled = true;
  byId("listen-status").textContent = cannot;
}
refresh();
