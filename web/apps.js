// Settings: the programs a parent let read the collection. A parent adds one, picks what
// it may see and copies its key into that program. The key is shown once, when it is made.
const byId = (id) => document.getElementById(id);

let sources = []; // what a parent can let an app see: its id and its name
let asked = null; // the app a parent is being asked about removing

function element(tag, text, css) {
  const made = document.createElement(tag);
  if (text) made.textContent = text;
  if (css) made.className = css;
  return made;
}

async function call(method, path, body) {
  const options = { method, cache: "no-store" };
  if (body) Object.assign(options, { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
  const response = await fetch("/api/v1/apps" + path, options);
  const answer = response.status === 204 ? {} : await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(answer.error || "Opry could not do that.");
  return answer;
}

function sees(app) {
  if (!app.sources) return "Sees every source";
  return "Sees only " + app.sources.map((id) => sources.find((source) => source.id === id)?.name ?? id).join(", ");
}

// The grants a parent switches on each app, each off until turned on: seeing what is playing
//, copying a title's files, reporting listening back and controlling what is
// playing: play, pause, skip, chapter or song, and speed.
const SWITCHES = [
  { field: "sessions", label: "May see what is playing", on: "may now see what is playing.", off: "no longer sees what is playing." },
  { field: "files", label: "May copy files", on: "may now copy the files of titles whose source allows it.", off: "no longer copies files." },
  { field: "listening", label: "May report listening", on: "may now report listening to the library server.", off: "no longer reports listening." },
  { field: "controls", label: "May control what is playing", on: "may now play, pause, skip and change the speed of what is playing.", off: "no longer controls what is playing." },
];

function allow(app, grant) {
  const label = element("label", "", "choice");
  const box = element("input");
  Object.assign(box, { type: "checkbox", checked: Boolean(app[grant.field]) });
  box.addEventListener("change", async () => {
    box.disabled = true;
    const said = byId("apps-said");
    try {
      await call("PUT", "/" + encodeURIComponent(app.id), { label: app.label, sources: app.sources ?? null, [grant.field]: box.checked });
      said.textContent = `${app.label} ${box.checked ? grant.on : grant.off}`;
    } catch (error) {
      said.textContent = error.message;
    }
    await load();
  });
  label.append(box, element("span", grant.label));
  return label;
}

function show(listing) {
  sources = listing.sources;
  const rows = listing.apps.map((app) => {
    const row = element("div", "", "card-top");
    const words = element("div");
    words.append(element("strong", app.label), element("p", sees(app), "hint"), ...SWITCHES.map((grant) => allow(app, grant)));
    const remove = element("button", "Remove", "plain");
    remove.type = "button";
    remove.addEventListener("click", () => ask(app));
    row.append(words, remove);
    return row;
  });
  byId("apps").replaceChildren(...(rows.length ? rows : [element("p", "No app is connected.", "quiet")]));
  byId("app-where").textContent =
    `In the other program, enter this key and the address of Opry's private door followed by ${listing.path}, ` +
    `such as http://192.168.1.10:7461${listing.path}. That door is not passed by the proxy. ` +
    "A Docker installation opens it only when compose.apps.yaml is in use; the installation guide shows how.";
}

async function load() {
  try {
    show(await call("GET", ""));
    byId("app-add").disabled = false;
  } catch {
    byId("apps").replaceChildren(element("p", "Opry is not answering.", "quiet"));
  }
}

// ---- adding one ----

function choices() {
  const option = (id, name, checked) => {
    const label = element("label", "", "choice");
    const box = element("input");
    Object.assign(box, { type: "checkbox", value: id, checked });
    label.append(box, element("span", name));
    return label;
  };
  const every = option("", "Every source, and any set up later", true);
  const each = sources.map((source) => option(source.id, source.name, false));
  const boxes = each.map((label) => label.firstChild);
  const follow = () => boxes.forEach((box) => (box.disabled = every.firstChild.checked));
  every.firstChild.addEventListener("change", follow);
  byId("app-sources").replaceChildren(element("legend", "What it may see"), every, ...each);
  follow();
}

function wanted() {
  const boxes = [...byId("app-sources").querySelectorAll("input")];
  if (boxes[0].checked) return null;
  return boxes.filter((box) => box.value && box.checked).map((box) => box.value);
}

byId("app-add").addEventListener("click", () => {
  choices();
  byId("app-form").hidden = false;
  byId("app-add").hidden = true;
  byId("app-made").hidden = true;
  byId("apps-said").textContent = "";
  byId("app-label").focus();
});

function closeForm() {
  byId("app-form").hidden = true;
  byId("app-form").reset();
  byId("app-add").hidden = false;
}

byId("app-cancel").addEventListener("click", closeForm);

byId("app-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const said = byId("apps-said");
  const sources = wanted();
  if (sources && !sources.length) {
    said.textContent = "Choose at least one source, or every source.";
    return;
  }
  try {
    const added = await call("POST", "", { label: byId("app-label").value, sources });
    closeForm();
    byId("app-key").value = added.key;
    byId("app-made").hidden = false;
    said.textContent = `${added.app.label} is connected. Copy its key now: Opry does not show it again.`;
    await load();
  } catch (error) {
    said.textContent = error.message;
  }
});

byId("app-copy").addEventListener("click", async () => {
  const field = byId("app-key");
  try {
    await navigator.clipboard.writeText(field.value);
    byId("apps-said").textContent = "Key copied.";
  } catch {
    field.focus();
    field.select();
    byId("apps-said").textContent = "Select and copy the key shown.";
  }
});

byId("app-done").addEventListener("click", () => {
  byId("app-key").value = "";
  byId("app-made").hidden = true;
  byId("apps-said").textContent = "";
});

// ---- removing one ----

function ask(app) {
  asked = app;
  byId("app-question").textContent = `Remove ${app.label}? Its key stops working at once. Presets and bookmarks made from the addresses it was given keep playing.`;
  byId("app-confirm").hidden = false;
  byId("app-keep").focus();
}

byId("app-keep").addEventListener("click", () => {
  byId("app-confirm").hidden = true;
});

byId("app-sure").addEventListener("click", async () => {
  byId("app-confirm").hidden = true;
  try {
    await call("DELETE", "/" + encodeURIComponent(asked.id));
    byId("apps-said").textContent = `${asked.label} was removed.`;
    await load();
  } catch (error) {
    byId("apps-said").textContent = error.message;
  }
});

load();
