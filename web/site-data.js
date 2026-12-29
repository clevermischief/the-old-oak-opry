import { inSession, primaryLane } from "/browser-sessions.js";

const el = id => document.getElementById(id);
const choice = el("site-pool"), list = el("site-list"), status = el("site-status");
const modes = { manual: "Manual", on_close: "When this browser closes", inactive: "After inactivity" };
const states = { waiting: "Waiting for browser to be idle", running: "Removing site data…",
  cleared: "Cleared on this browser", attention: "Needs attention. Review the site and retry or choose Manual." };
let generation = 0, timer;

function node(tag, label, style) {
  const item = document.createElement(tag);
  item.textContent = label;
  if (style) item.className = style;
  return item;
}

function button(label, style) {
  const item = node("button", label, style);
  item.type = "button";
  return item;
}

function row(site, report) {
  const box = node("section", "", "stack");
  const next = site.due ? " · Next removal " + new Date(site.due * 1000).toLocaleString() : "";
  box.append(node("h3", site.domain), node("p", modes[site.mode] + next, "hint"));
  if (states[site.phase]) box.append(node("p", states[site.phase], "hint"));
  if (!report.can_change) {
    box.append(node("p", "Only a super admin can change a browser shared by groups.", "hint"));
    return box;
  }
  const policy = node("label", "Remove local website data");
  const select = node("select", "");
  for (const [value, label] of Object.entries(modes)) select.add(new Option(label, value));
  select.value = site.mode;
  policy.append(select);
  const duration = node("label", "Minutes without use (1 to 525600)");
  const minutes = node("input", "");
  Object.assign(minutes, {type:"number", inputMode:"numeric", min:"1", max:"525600", required:true, value:site.minutes || 1440});
  duration.append(minutes);
  const actions = node("div", "", "actions");
  const save = button("Review setting"), forget = button("Forget now", "danger");
  const panel = node("div", "", "confirm");
  panel.setAttribute("role", "alertdialog");
  panel.setAttribute("aria-label", "Confirm website data setting");
  const reset = () => {
    panel.hidden = true;
    duration.hidden = select.value !== "inactive";
  };
  select.onchange = minutes.oninput = reset;
  reset();
  function preview(action) {
    if (action === "inactive" && !minutes.reportValidity()) return;
    clearTimeout(timer);
    const change = {id:site.id, preview:site.preview, action, confirm:true};
    if (action === "inactive") change.minutes = minutes.valueAsNumber;
    const cancel = button("Cancel");
    const confirm = button(action === "forget" ? "Forget website" : "Save setting", action === "forget" ? "danger-fill" : "primary");
    const messages = {
      forget: "Forget this website on this browser? Everyone who uses it here may need to sign in again.",
      manual: "Keep sign-ins and cancel any removal that has not started?",
      on_close: "Remove data when the household browser closes? It can close when idle. Closing this phone page or one tab does not count.",
      inactive: "Remove data after " + change.minutes + " minutes without use? Playback and deliberate use renew this time. Background sync does not."
    };
    panel.replaceChildren(node("p", messages[action]), node("p", site.domain + " and all its subdomains on " + report.pool + "."));
    if (action !== "manual") {
      panel.append(node("p", "This closes all tabs when the browser is idle. It removes local cookies, storage and permissions for every account on this site. Sync and playback may require a new sign-in. Separate sign-in services may sign you back in. Provider sessions and Opry data remain.", "hint"));
    }
    cancel.onclick = () => { reset(); save.focus(); };
    confirm.onclick = () => load(change);
    panel.append(cancel, confirm);
    panel.hidden = false;
    cancel.focus();
  }
  save.onclick = () => preview(select.value);
  forget.onclick = () => preview("forget");
  actions.append(save, forget);
  if (site.phase === "waiting") {
    const stop = button("Cancel and use Manual");
    stop.onclick = () => preview("manual");
    actions.append(stop);
  }
  box.append(policy, duration, actions, panel);
  return box;
}

async function network(pool, current, change) {
  const box = el("site-network");
  const options = {cache:"no-store", redirect:"error", signal:AbortSignal.timeout(6000)};
  if (change) Object.assign(options, {method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(change)});
  try {
    const response = await fetch(inSession("/api/browser/network", pool), options);
    if (!response.ok) throw new Error();
    const policy = await response.json();
    if (generation !== current) return;
    const hosts = policy.hosts.length ? "Allowed HTTPS hosts are " + policy.hosts.join(", ") + "." : "Public HTTPS sites are allowed on port 443.";
    const local = policy.enabled ? "One local media exception is enabled." : "Home destinations are blocked.";
    box.replaceChildren(node("p", hosts + " " + local, "hint"));
    if (!policy.media) return;
    const target = policy.media[0] + " (" + policy.media[1] + ", port 443)";
    const review = button((policy.enabled ? "Withdraw access to " : "Review access to ") + target);
    box.append(review);
    review.onclick = () => {
      const cancel = button("Cancel");
      const confirm = button(policy.enabled ? "Withdraw" : "Allow", "danger-fill");
      const text = policy.enabled ? "End connections from this browser to " + target + "?" :
        "Allow any site in this browser to contact " + target + "? Only approve a dedicated media service you trust.";
      review.replaceWith(node("p", text), cancel, confirm);
      cancel.onclick = () => network(pool, current);
      confirm.onclick = () => {
        confirm.disabled = cancel.disabled = true;
        network(pool, current, {preview:policy.preview, enable:!policy.enabled, confirm:true});
      };
      cancel.focus();
    };
  } catch {
    if (generation === current) box.replaceChildren(node("p", "Network protection unknown. Refresh to check the gateway.", "hint"));
  }
}

async function load(change) {
  const current = ++generation, pool = choice.value;
  clearTimeout(timer);
  list.replaceChildren();
  el("site-access").textContent = "";
  el("site-network").replaceChildren();
  el("site-open").hidden = true;
  status.textContent = change ? "Saving…" : "Checking…";
  try {
    const options = {cache:"no-store", redirect:"error", signal:AbortSignal.timeout(60000)};
    if (change) Object.assign(options, {method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(change)});
    const response = await fetch(inSession("/api/browser/sites", pool), options);
    if (current !== generation) return;
    if (response.status === 409) {
      status.textContent = "The preview changed. Refresh settings and check the site again.";
      return;
    }
    if (!response.ok) throw new Error();
    const report = await response.json();
    if (current !== generation || report.pool !== pool) return;
    const groups = report.groups.join(", ") || "Super admins";
    if (report.gateway_configured) network(pool, current);
    else el("site-network").textContent = "Network restrictions unknown.";
    el("site-access").textContent = "Managed by super admins and authorized managers in " + groups + "." +
      " Household installs block downloads. Live enforcement is unverified.";
    el("site-open").href = inSession("/browser", pool);
    el("site-open").hidden = false;
    list.replaceChildren(...report.sites.map(site => row(site, report)));
    status.textContent = report.attention ? "Needs attention. Check the browser assignment and confirm its settings again." :
      !report.sites.length ? "No websites with a verified scope. Use a separate browser for this sign-in." :
      change ? "Request saved." : "";
    if (report.sites.some(s => s.phase === "waiting" || s.phase === "running")) {
      timer = setTimeout(() => load(), 4000);
    }
  } catch {
    if (current === generation) status.textContent = "Unavailable for this shared browser. Refresh to check the latest state before retrying.";
  }
}

async function start(me) {
  el("security-transport").textContent = (location.protocol === "https:" ? "This phone uses HTTPS." : "This connection uses HTTP. Avoid entering secrets.") +
    (me.auth_mode === "local-owner" ? " Local owner testing is enabled. No phone sign-in is required." : " Review signed-in devices under Your account.") +
    (me.trusted_proxy ? " A trusted proxy can read the connection." : " No forwarded addresses are trusted.") +
    (me.http_speakers ? " The separate HTTP speaker port exposes audio and address keys to anyone monitoring it." : "");
  if (!me.capabilities?.manage_integrations) return;
  try {
    const response = await fetch("/api/integrations", {cache:"no-store"});
    if (!response.ok) throw new Error();
    const pools = (await response.json()).browser_pools.filter(p => p.can_manage);
    choice.replaceChildren(...pools.map(p => new Option(poolLabel(p), p.root_id)));
    const requested = primaryLane(new URLSearchParams(location.search).get("session"));
    if (requested) choice.value = requested;
    if (!choice.value) throw new Error();
    await load();
  } catch {
    status.textContent = "No available browser. Check the group assignment and try again.";
  }
}
choice.onchange = () => load();
el("site-refresh").onclick = () => start(window.opryMe);
window.addEventListener("pagehide", () => { ++generation; clearTimeout(timer); list.replaceChildren(); });
window.addEventListener("pageshow", e => { if (e.persisted && window.opryMe) start(window.opryMe); });
window.addEventListener("opry-me", e => start(e.detail));
if (window.opryMe) start(window.opryMe);

const addresses = el("issued-addresses");
const result = el("address-result");
let issued = [], requestId = 0;

function showAddresses() {
  const match = el("address-search").value.toLocaleLowerCase();
  const matches = issued.filter(a => [a.label, a.kind, a.listener].join(" ").toLocaleLowerCase().includes(match));
  const rows = matches.slice(0, 40).map(entry => {
    const row = node("div", "", "stack");
    const whom = entry.shared ? "Shared" : entry.listener || "Personal";
    const count = entry.chapters ? " · " + entry.chapters + " chapter presets" : "";
    const which = entry.id.slice(0, 8);
    row.append(node("strong", entry.label || "Speaker address"),
      node("p", whom + " · " + entry.kind + " · " + which + count + " · " + entry.active + " active requests", "hint"));
    const review = button("Replace address", "danger");
    review.onclick = () => {
      const panel = node("div", "", "confirm");
      panel.setAttribute("role", "alertdialog");
      panel.setAttribute("aria-label", "Replace speaker address");
      panel.append(node("p", "Retire all copies of this address, including its long form and chapters? Active streams will stop. Update presets from the title or stream page."));
      const cancel = button("Cancel"), confirm = button("Replace", "danger-fill");
      const checks = [];
      function agree(message) {
        const label = node("label", "", "choice");
        const box = node("input", "");
        box.type = "checkbox";
        box.onchange = () => { confirm.disabled = checks.some(item => !item.checked); };
        checks.push(box);
        label.append(box, node("span", message));
        panel.append(label);
      }
      if (entry.shared) agree("This affects everyone who uses this address.");
      if (entry.aliases) agree(entry.kind === "check" ?
        "Also replace the remote and seek addresses so the old sound check alias stops working." :
        "Replace all remote and seek addresses and the legacy sound check alias.");
      confirm.disabled = checks.length > 0;
      cancel.onclick = () => { panel.replaceWith(review); review.focus(); };
      confirm.onclick = () => {
        confirm.disabled = cancel.disabled = true;
        refreshAddresses({id:entry.id, confirm:true, shared:entry.shared, aliases:entry.aliases});
      };
      panel.append(cancel, confirm);
      review.replaceWith(panel);
      cancel.focus();
    };
    row.append(review);
    return row;
  });
  el("address-list").replaceChildren(...rows);
  if (matches.length > 40) el("address-list").append(node("p", "Showing 40 results. Narrow the search to see other addresses.", "hint"));
}

async function refreshAddresses(change) {
  const current = ++requestId;
  issued = [];
  showAddresses();
  result.textContent = "Checking…";
  try {
    const url = "/api/v1/addresses";
    if (change) {
      const update = await fetch(url, {method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(change), redirect:"error", cache:"no-store"});
      if (!update.ok) throw new Error();
    }
    const response = await fetch(url, {redirect:"error", cache:"no-store"});
    if (!response.ok) throw new Error();
    const rows = await response.json();
    if (current !== requestId || !addresses.open) return;
    issued = rows;
    showAddresses();
    result.textContent = change ? "Replaced. Update the affected presets." : rows.length + " addresses";
  } catch {
    if (current === requestId) result.textContent = "Could not verify the current addresses. Refresh and review before trying again.";
  }
}
function clearAddresses() {
  requestId++;
  issued = [];
  el("address-search").value = "";
  el("address-list").replaceChildren();
}
addresses.ontoggle = () => addresses.open ? refreshAddresses() : clearAddresses();
el("address-search").oninput = showAddresses;
el("address-refresh").onclick = () => refreshAddresses();
window.addEventListener("pagehide", clearAddresses);

function poolLabel(pool) {
  const name = pool.id === "default" ? "Shared household" : pool.id === "separate" ? "Separate browser" : pool.id;
  return name + " (" + pool.id + ") · " + pool.capacity + (pool.capacity === 1 ? " stream" : " streams");
}

export function browserAccess(info, group, pools, update) {
  const details = node("details");
  details.append(node("summary", "Browser access"), node("p", "Managers can use every sign-in in a selected browser. Use separate browsers to keep accounts apart. Changing access leaves websites and speaker addresses in place.", "hint"));
  const checks = pools.map(pool => {
    const item = node("label", "", "choice");
    const box = node("input");
    box.type = "checkbox";
    box.value = pool.root_id;
    box.checked = (group.browsers || []).includes(pool.root_id);
    item.append(box, node("span", poolLabel(pool)));
    details.append(item);
    return box;
  });
  const review = node("button", "Review access");
  review.type = "button";
  const actions = node("div", "", "actions");
  actions.append(review);
  details.append(actions);
  const prompt = node("div", "", "confirm");
  prompt.hidden = true;
  details.append(prompt);
  review.onclick = () => {
    const missing = (group.browsers || []).filter(id => !checks.some(box => box.value === id));
    const ids = [...missing, ...checks.filter(box => box.checked).map(box => box.value)];
    const cancel = button("Cancel"), confirm = button("Save access", "primary");
    const release = () => {
      prompt.hidden = true;
      checks.forEach(box => { box.disabled = false; });
      review.disabled = false;
      review.focus();
    };
    checks.forEach(box => { box.disabled = true; });
    review.disabled = true;
    cancel.onclick = release;
    confirm.onclick = async () => {
      cancel.disabled = confirm.disabled = true;
      try {
        await update(ids);
      } catch {
        release();
        status.textContent = "Could not save browser access. Review the current groups before retrying.";
      }
    };
    prompt.replaceChildren(node("p", "Allow " + group.name + " to use these browsers and their sign-ins? " + (ids.join(", ") || "No browser")), cancel, confirm);
    prompt.hidden = false;
    cancel.focus();
  };
  info.append(details);
}
