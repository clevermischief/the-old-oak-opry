import { bindAddressBar, inSession, laneOf, primaryLane } from "/browser-sessions.js";
import { watchTabs, forgetTabs, tabAction } from "/browser-tabs.js";
import { connectView, gesture } from "/browser-link.js";
import { privateStream } from "/phone-player.js";

const el = id => document.getElementById(id);
const screen = el("screen"), statusLine = el("status");
let frame = null, live = true;
let timer, lastPicture = 0, lastEdit = -Infinity;
let pending = Promise.resolve();
let active = true, generation = 0;
let editWarning = "";
// Follow the selected tab within this browser pool.
let lane = laneOf(new URLSearchParams(location.search).get("session"));
el("site-settings").href = inSession("/settings#security", primaryLane(lane));

const speaker = new Audio();
speaker.preload = "none";
// Load the address in advance so play() runs inside the tap on phones.
let branchAddress;
const listen = el("listen");
const listenStatus = el("listen-status");
const privacy = el("private-listen");
privacy.onchange = stopListening;
async function prepareListening() {
  const asked = lane;
  listen.disabled = true;
  branchAddress = undefined;
  try {
    const response = await fetch(inSession("/api/browser/address", asked), {
      method: "PUT", cache: "no-store", headers: {"Content-Type":"application/json"}, body: "{}",
    });
    if (!response.ok) throw new Error("address unavailable");
    const branch = await response.json();
    if (asked !== lane) return; // the view moved to another tab meanwhile, and asked again
    // The phone may have opened Opry on its LAN address instead of the configured public name.
    branchAddress = new URL(branch.address, location.href).pathname;
    listen.textContent = "Listen on this device";
  } catch {
    if (asked !== lane) return;
    listenStatus.textContent = "The browser audio address is unavailable.";
    listen.textContent = "Retry audio setup";
  } finally {
    if (asked === lane) listen.disabled = false;
  }
}
function stopListening() {
  speaker.pause();
  speaker.removeAttribute("src");
  speaker.load();
  listen.textContent = "Listen on this device";
}
window.addEventListener("pagehide", stopListening);
listen.onclick = async () => {
  listenStatus.textContent = "";
  if (speaker.hasAttribute("src")) return stopListening();
  if (!branchAddress) return prepareListening();
  speaker.src = privacy.checked ? privateStream(branchAddress) : branchAddress;
  try {
    await speaker.play();
    listen.textContent = "Stop listening on this device";
  } catch {
    stopListening();
    listenStatus.textContent = "This device could not play the browser stream. Check whether another title is in use, then try again.";
    await prepareListening();
  }
};

async function send(payload, session = lane) {
  const response = await gesture(payload, session);
  if (response.status === 423) {
    clearView(); forgetTabs(); stopListening();
    throw new Error("Another phone is entering details. This picture is hidden for privacy.");
  }
  if (response.status === 401 || response.status === 403) denied(response.status);
  return response;
}

function denied(status) {
  disconnect();
  branchAddress = undefined;
  location.replace(status === 401 ? "/signin" : "/");
}

function responseTime(state, value = state, tone = "") {
  const badge = el("response-time"), announcement = el("response-state");
  if (!badge || !announcement) return;
  badge.textContent = value;
  badge.className = ("pill " + tone).trim();
  // Announce changes of state, never every frame's measurement.
  if (announcement.textContent !== state) announcement.textContent = state;
}

// Time foreground requests through parsing and retries. Ignore background keepalives.
async function call(payload) {
  const current = generation;
  const start = performance.now();
  const visible = () => active && current === generation;
  const slow = setTimeout(() => { if (visible()) responseTime("Slow", "Slow · over 0.5 s", "warn"); }, 500);
  const waiting = setTimeout(() => { if (visible()) responseTime("Waiting", "Waiting · over 2 s", "warn"); }, 2000);
  try {
    const result = await request(payload);
    if (visible()) {
      const ms = Math.round(performance.now() - start);
      if (ms >= 500) responseTime("Slow", "Slow · " + (ms / 1000).toFixed(1) + " s", "warn");
      else responseTime("Responding", ms + " ms", "ok");
    }
    return result;
  } catch (error) {
    if (visible() && error.name !== "AbortError") responseTime(error.name === "BrowserRefusal" ? "Unavailable" : "No reply", undefined, "bad");
    throw error;
  } finally {
    clearTimeout(slow);
    clearTimeout(waiting);
  }
}

async function request(payload) {
  let response = await send(payload);
  // Refused for having sent too much, and so not acted on: what was typed waits a moment and goes again.
  for (let tries = 0; response.status === 429 && payload.action !== "picture" && tries < 20; tries++) {
    await new Promise(done => setTimeout(done, 500));
    response = await send(payload);
  }
  if (!response.ok) {
    throw new DOMException(response.status === 409 ? "The page changed. Tap the field or control again." :
      "The browser is unavailable. Check the source in Opry and try Refresh picture.", "BrowserRefusal");
  }
  return response.json();
}

const overlays = new Map();
const missed = new Map(); // how many pictures in a row a field has been absent from
let editing = null;

function schedule(delay = screen.dataset.picture ? 100 : 240, once = false, burst = true) {
  clearTimeout(timer);
  // Give the next edit priority over a refresh, with a periodic chance to update during long bursts.
  if (once && performance.now() - lastPicture < (screen.dataset.picture ? 700 : 1200)) {
    delay = screen.dataset.picture ? (burst ? 80 : 0) : 110;
  }
  if (active && (live || once)) timer = setTimeout(() => queue(picture), delay);
}

function queue(task) {
  clearTimeout(timer);
  const current = generation;
  pending = pending.then(() => active && current === generation && task()).catch(error => {
    statusLine.textContent = error.message;
    schedule(1000);
  });
}

async function picture() {
  lastPicture = performance.now();
  const current = generation;
  const width = Math.round(el("navigate").getBoundingClientRect().width);
  const result = await call({action:"picture", width, height:Math.round(window.innerHeight * 0.72), live});
  if (!active || current !== generation) return;
  if (result.reusePicture) {
    if (screen.hidden || !screen.complete || !screen.naturalWidth || frame?.pictureId !== result.reusePicture ||
        screen.dataset.picture !== String(result.reusePicture)) throw new Error("Refresh the picture to continue.");
  } else {
    const incoming = new Image();
    incoming.src = (result.format === "png" ? "data:image/png;base64," : "data:image/jpeg;base64,") + result.image;
    delete result.image;
    await incoming.decode();
    if (!active || current !== generation) return;
    screen.src = incoming.src;
  }
  screen.dataset.picture = String(result.pictureId ?? "");
  screen.hidden = false;
  frame = result;
  el("origin").textContent = result.origin;
  statusLine.textContent = editWarning || (result.cropped ? "Switch to live view to scroll further." : "");
  drawFields(result);
  if (result.reusePicture && result.idle && !editing) schedule(150);
  else schedule(screen.dataset.picture && result.moving === true && !editing ? Math.max(20, 110 - (performance.now() - lastPicture)) : undefined);
}

function action(data) {
  editWarning = "";
  queue(async () => { await call(data); await picture(); });
}

function point(event) {
  const bounds = screen.getBoundingClientRect();
  return {x:(event.clientX - bounds.left) * frame.width / bounds.width,
          y:(event.clientY - bounds.top) * frame.height / bounds.height};
}

function begin(input, where) {
  // The native input is already under the finger when the phone decides to open its keyboard.
  const session = {input, token:null, typed:null};
  editWarning = "";
  editing = session;
  const tap = {action:"focus", field:Number(input.dataset.id), frame:frame.frame, ...where};
  queue(async () => {
    try {
      const result = await call(tap);
      if (result.password !== (input.type === "password")) throw new Error("The field changed. Tap it again.");
      session.token = result.edit;
    } catch (error) {
      if (editing === session) { editWarning = error.message; input.blur(); }
      throw error;
    }
    schedule(0, true);
  });
}

function sendEdit(input, payload, leaving = () => {}) {
  const session = editing;
  if (!session || session.input !== input) return;
  const now = performance.now();
  const burst = now - lastEdit < 100;
  lastEdit = now;
  queue(async () => {
    leaving();
    if (!session.token) return;
    try {
      await call({...payload, edit:session.token});
    } catch (error) {
      session.token = null;
      if (editing === session) { editWarning = error.message; input.blur(); }
      throw error;
    }
    schedule(0, true, burst || now !== lastEdit);
  });
}

/** Sends what was typed, in order. Letters typed while the browser is busy go together in one step. */
function sendText(input, text) {
  const session = editing;
  if (!text || !session || session.input !== input) return;
  if (session.typed) { session.typed.text += text; return; }
  const typed = session.typed = {action:"text", text};
  sendEdit(input, typed, () => { if (session.typed === typed) session.typed = null; });
}

function makeField(field) {
  const input = document.createElement("input");
  input.type = field.password ? "password" : "text";
  input.dataset.id = field.id;
  input.autocomplete = "off";
  input.setAttribute("autocorrect", "off");
  input.autocapitalize = "none";
  input.spellcheck = false;
  input.setAttribute("aria-label", field.password ? "Remote password field" : "Remote text field");
  // A single disposable space lets soft keyboards delete even when the remote field had existing text.
  function reset() { input.value = " "; input.setSelectionRange(1, 1); }
  let tapped;
  input.onpointerdown = event => { tapped = point(event); };
  input.onfocus = () => {
    reset();
    const rect = input.getBoundingClientRect();
    begin(input, tapped || point({clientX:rect.left + rect.width/2, clientY:rect.top + rect.height/2}));
    tapped = null;
  };
  input.onclick = event => {
    if (tapped) begin(input, point(event));
    tapped = null;
  };
  input.onblur = () => {
    input.value = "";
    tapped = null;
    if (editing?.input === input) editing = null;
  };
  wireTyping(input, reset);
  return input;
}

function wireTyping(input, reset) {
  const text = data => sendText(input, data);
  const key = key => {
    if (editing) editing.typed = null; // what is typed after this key goes after it
    sendEdit(input, {action:"key", key});
  };
  const keys = ["Backspace","Delete","Enter","Tab","Escape","ArrowLeft","ArrowRight","ArrowUp","ArrowDown"];
  let composing = false;
  input.onkeydown = event => {
    if (composing || event.isComposing || !keys.includes(event.key)) return;
    event.preventDefault();
    key(event.key);
    if (event.key === "Tab" || event.key === "Escape") input.blur();
  };
  input.onpaste = event => {
    if (!event.clipboardData) return;
    event.preventDefault();
    text(event.clipboardData.getData("text/plain"));
  };
  input.addEventListener("compositionstart", () => { composing = true; });
  input.addEventListener("compositionend", event => {
    composing = false;
    text(event.data);
    reset();
  });
  input.onbeforeinput = event => {
    if (composing || event.isComposing || !event.cancelable) return;
    event.preventDefault();
    if (event.inputType === "deleteContentBackward") key("Backspace");
    else if (event.inputType === "deleteContentForward") key("Delete");
    else if (["insertLineBreak","insertParagraph"].includes(event.inputType)) key("Enter");
    else if (event.inputType !== "insertFromComposition") text(event.data);
  };
  input.oninput = event => {
    if (composing || event.isComposing) return;
    if (event.inputType === "deleteContentBackward") key("Backspace");
    else if (event.inputType === "deleteContentForward") key("Delete");
    else if (event.inputType !== "insertFromComposition") text(event.data ?? input.value.replace(/^ /, ""));
    reset();
  };
}

function drawFields(result) {
  const seen = new Set();
  for (const field of result.fields) {
    const id = field.id;
    seen.add(id);
    missed.delete(id);
    let input = overlays.get(id);
    if (!input || (input.type === "password") !== field.password) {
      input?.remove();
      input = makeField(field);
      el("fields").append(input);
      overlays.set(id, input);
    }
    input.style.left = (100 * field.x / result.width) + "%";
    input.style.top = (100 * field.y / result.height) + "%";
    input.style.width = (100 * field.width / result.width) + "%";
    input.style.height = (100 * field.height / result.height) + "%";
  }
  for (const [id,input] of overlays) {
    if (seen.has(id)) continue;
    // A page being redrawn can lose its field for a picture or two. Taking it away would close the phone's keyboard.
    const times = (missed.get(id) ?? 0) + 1;
    missed.set(id, times);
    if (frame && input === document.activeElement && times < 5) continue;
    missed.delete(id);
    input.remove();
    overlays.delete(id);
  }
}

function setLive(value) {
  live = value;
  el("live").textContent = value ? "Show whole-page still" : "Switch to live view";
  el("live").setAttribute("aria-pressed", String(value));
  el("live-scroll").hidden = !value;
}

// A visible still picture keeps the desktop in use without fetching another image.
setInterval(() => {
  if (!active || document.hidden || live) return;
  request({action:"view_present"}).catch(err => console.warn("view_present keepalive failed:", err?.message || err));
}, 15000);
el("live").onclick = () => { setLive(!live); queue(picture); };
el("refresh").onclick = () => queue(picture);
bindAddressBar(el("url"), address => action({action:"open", address}));
screen.onclick = event => {
  if (frame) action({action:"tap", frame:frame.frame, ...point(event)});
};
document.querySelectorAll("[data-action]").forEach(b => b.onclick = () => action({action:b.dataset.action}));
el("up").onclick = () => action({action:"scroll",delta:-Math.round(window.innerHeight / 2)});
el("down").onclick = () => action({action:"scroll",delta:Math.round(window.innerHeight / 2)});
// Erasing asks once, on the page, with a way back.
el("wipe").onclick = () => {
  el("wipe-confirm").hidden = false;
  el("wipe-keep").focus();
};
el("wipe-keep").onclick = () => { el("wipe-confirm").hidden = true; };
el("wipe-sure").onclick = () => {
  el("wipe-confirm").hidden = true;
  queue(async () => {
    const result = await call({action:"wipe"});
    if (result.ok !== true) throw new Error("Could not request profile erasure. Try again.");
    stopListening();
    follow(primaryLane(lane));
    clearView();
    statusLine.textContent = "Erase requested. The browser is restarting.";
    schedule(1000);
  });
};
function resetView() {
  generation++;
  responseTime("Checking");
  clearTimeout(timer);
  frame = null;
  editing = null;
  editWarning = "";
  drawFields({fields:[]});
  el("origin").textContent = "";
}
function clearView() {
  resetView();
  screen.removeAttribute("src"); screen.hidden = true;
  el("url").value = "";
}
function disconnect() {
  active = false;
  clearView();
  stopListening();
  forgetTabs();
}
window.addEventListener("pagehide", disconnect);
connectView(disconnect);
window.addEventListener("pageshow", () => { active = !document.hidden; prepareListening(); if (active) queue(picture); });
document.addEventListener("visibilitychange", () => {
  active = !document.hidden;
  if (active) queue(picture); else clearView();
});
window.addEventListener("resize", () => { if (active) queue(picture); });

/** The lane the view sends its gestures to from now on, and the one this phone would listen to. */
function follow(next) {
  next = laneOf(next);
  if (next === lane) return;
  lane = next;
  stopListening();
  listenStatus.textContent = "";
  prepareListening();
}

function lookAgain() { resetView(); queue(picture); }

/** Runs one thing in its turn among the pictures, and says how it ended. */
function inTurn(task) {
  return new Promise((resolve, reject) => {
    clearTimeout(timer);
    pending = pending.then(task).then(resolve, reject);
  });
}

watchTabs({
  speaker,
  session: () => lane,
  send,
  denied,
  show: tab => inTurn(async () => {
    await tabAction(tab, "show_tab");
    follow(tab.lane ?? primaryLane(lane));
    lookAgain();
  }),
  close: tab => inTurn(async () => {
    const {closed} = await tabAction(tab, "close_tab");
    // The view was following the tab that closed: it goes back to the first lane.
    if (closed && lane && laneOf(tab.lane) === lane) follow(primaryLane(lane));
    lookAgain();
    return Boolean(closed);
  }),
});
