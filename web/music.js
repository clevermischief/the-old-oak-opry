import { call, choices } from "/direct.js";
import { syncedWords } from "/synced.js";

const el = (id) => document.getElementById(id);
const announce = (words) => {
  el("status").textContent = words;
};
const form = el("music-connect");
let verified = "",
  offset = 0,
  request = 0;

function button(words, run) {
  const node = document.createElement("button");
  node.type = "button";
  node.textContent = words;
  node.onclick = async () => {
    node.disabled = true;
    try {
      await run();
    } catch (e) {
      announce(e.message);
    } finally {
      node.disabled = false;
    }
  };
  return node;
}
function accountPath(id) {
  return "/accounts/" + encodeURIComponent(id);
}
async function browse() {
  const sequence = ++request,
    id = el("listener").value,
    kind = el("kind").value;
  el("results").replaceChildren();
  el("next").disabled = true;
  el("prev").disabled = offset === 0;
  if (!id) return;
  const path = accountPath(id);
  const { items } = await call(path + "/browse", { kind, offset });
  if (sequence !== request) return;
  for (const item of items) {
    const row = document.createElement("div"),
      name = document.createElement("span");
    row.className = "pair";
    name.textContent = item.name;
    row.append(name);
    if (item.selected) {
      const saved = document.createElement("span");
      saved.textContent = "In Collection";
      row.append(saved);
      row.append(
        button("Remove", async () => {
          await call(path + "/select", { item: item.id, remove: true });
          announce("Removed for this listener.");
          await refresh();
        }),
      );
    } else
      row.append(
        button("Add", async () => {
          await call(path + "/select", { item: item.id });
          announce("Added to Music.");
          await refresh();
        }),
      );
    el("results").append(row);
  }
  if (!items.length) el("results").textContent = "No selections on this page.";
  el("next").disabled = items.length < 50;
}
async function refresh() {
  const data = await call("");
  const accounts = data.accounts.filter((a) => a.protocol === "music");
  const old = el("listener").value;
  el("listener").replaceChildren(...accounts.map((a) => new Option(a.label + " · " + a.server, a.id)));
  if (accounts.some((a) => a.id === old)) el("listener").value = old;
  el("accounts").replaceChildren();
  for (const server of new Set(accounts.map((a) => a.server))) {
    const group = accounts.filter((a) => a.server === server);
    for (const a of group) {
      const row = document.createElement("div"),
        label = document.createElement("p");
      label.textContent = a.label + " · " + a.books + " in Collection" + (a.issue ? " · " + a.issue : "") + " · " + syncedWords(a.sync);
      row.append(
        label,
        button("Refresh selections", async () => {
          await call(accountPath(a.id) + "/sync", {});
          await refresh();
          announce("Selections refreshed.");
        }),
        button("Remove listener", async () => {
          if (!confirm("Disconnect " + a.label + " and retire their personal addresses?")) return;
          await call(accountPath(a.id) + "/remove", {});
          await refresh();
        }),
      );
      el("accounts").append(row);
    }
    const label = document.createElement("label"),
      select = document.createElement("select");
    label.textContent = "Usual listener for " + server;
    choices(
      select,
      group,
      data.music_assignments[server]?.default_account,
      "Use speaker assignment or single listener",
    );
    select.onchange = () =>
      call("/assign", { music_server: server, account: select.value || null }).catch((e) =>
        announce(e.message),
      );
    label.append(select);
    el("accounts").append(label);
  }
  el("browse-card").hidden = !accounts.length;
  await browse();
}
form.oninput = () => {
  verified = "";
  el("submit").textContent = "Verify account";
};
form.onsubmit = async (event) => {
  event.preventDefault();
  const data = { ...Object.fromEntries(new FormData(form)), protocol: "music" };
  el("submit").disabled = true;
  try {
    if (!verified) {
      const result = await call("/verify", data);
      verified = result.user;
      el("submit").textContent = "Connect " + result.label;
      return;
    }
    await call("/accounts", { ...data, user: verified });
    form.reset();
    verified = "";
    el("submit").textContent = "Verify account";
    offset = 0;
    await refresh();
    announce("Listener connected.");
  } catch (e) {
    announce(e.message);
  } finally {
    el("submit").disabled = false;
  }
};
form.removeAttribute("inert");
for (const id of ["kind", "listener"])
  el(id).onchange = () => {
    offset = 0;
    browse().catch((e) => announce(e.message));
  };
for (const [id, delta] of [
  ["prev", -50],
  ["next", 50],
])
  el(id).onclick = () => {
    offset = Math.max(0, offset + delta);
    browse().catch((e) => announce(e.message));
  };
refresh().catch((e) => announce(e.message));
