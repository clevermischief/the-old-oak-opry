// Phone-first Account self-service and SuperAdmin/GroupAdmin Accounts & Groups UI.

import { browserAccess } from "/site-data.js";
import { setupPasskeys } from "/passkeys.js";
const byId = (id) => document.getElementById(id);

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined && text !== null && text !== "") node.textContent = String(text);
  if (className) node.className = className;
  return node;
}

async function apiJson(path, method = "GET", body) {
  const init = { method, redirect: "error", cache: "no-store", signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    init.headers = { "Content-Type": "application/json" };
    init.body = JSON.stringify(body);
  }
  const res = await fetch(path, init);
  if (res.status === 401) {
    location.replace("/signin");
    throw new Error("Sign in required.");
  }
  if (res.status === 204) return null;
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error || `Request failed (${res.status})`);
  return data;
}

function showSecretFields(kind, wrapper, ...fields) {
  wrapper.hidden = !kind || kind === "none";
  for (const field of fields) {
    field.required = !wrapper.hidden;
    field.inputMode = kind === "pin" ? "numeric" : "text";
    if (wrapper.hidden) field.value = "";
  }
}

function renderSelfCard(me) {
  const card = byId("account-card");
  if (!card || !me || me.auth_mode !== "required" || !me.user_id) {
    if (card) card.hidden = true;
    return;
  }
  card.hidden = false;
  const summary = byId("account-summary");
  const roleNames = me.is_super_admin
    ? "Super admin"
    : (me.memberships || []).map((m) => `${m.group_name}: ${m.role.replace("_", " ")}`).join(" · ") || "Household member";
  summary.textContent = `${me.display_name || me.username} (@${me.username}) · ${roleNames}`;

  const logoutBtn = byId("account-logout");
  logoutBtn.onclick = async () => {
    try {
      const response = await fetch("/auth/logout", { method: "POST", cache: "no-store", redirect: "error", signal: AbortSignal.timeout(8000) });
      if (response.status !== 204) throw new Error("Could not confirm sign-out. Try again.");
      location.replace("/signin");
    } catch (err) {
      byId("account-status").textContent = err?.message || "Could not sign out.";
    }
  };

  const credForm = byId("credential-form");
  const credKind = byId("cred-kind");
  const credCurrent = byId("cred-current");
  const credWrap = byId("cred-secret-wrap");
  const credNew = byId("cred-new");
  const credConfirm = byId("cred-confirm");
  const credStatus = byId("account-status");
  if (me.production || me.is_super_admin || me.memberships.some(m => m.role !== "library")) {
    credKind.querySelector('option[value="none"]')?.remove();
  }
  if (me.production && me.is_super_admin) credKind.querySelector('option[value="pin"]')?.remove();
  if (me.credential_kind === "none") credCurrent.required = false;
  if (me.credential_kind === "pin") credCurrent.inputMode = "numeric";

  const syncCredKind = () => showSecretFields(credKind.value, credWrap, credNew, credConfirm);
  credKind.onchange = syncCredKind;
  syncCredKind();

  credForm.onsubmit = async (event) => {
    event.preventDefault();
    if (credKind.value !== "none" && credNew.value !== credConfirm.value) {
      credStatus.textContent = "The two PIN/password fields did not match.";
      return;
    }
    credStatus.textContent = "Saving…";
    try {
      await apiJson("/api/v1/me/credential", "PUT", {
        current_secret: credCurrent.value || null,
        credential_kind: credKind.value,
        new_secret: credKind.value === "none" ? null : credNew.value,
      });
      credForm.reset();
      syncCredKind();
      credStatus.textContent = "Updated. Other signed-in devices were signed out.";
      loadSessions();
    } catch (err) {
      credStatus.textContent = err.message;
    }
  };
  credForm.removeAttribute("inert");

  loadSessions();
}

async function loadSessions() {
  const box = byId("sessions-list");
  if (!box) return;
  try {
    const { sessions = [] } = await apiJson("/api/v1/me/sessions");
    if (!sessions.length) {
      box.replaceChildren(el("p", "No other active sessions.", "hint"));
      return;
    }
    const nodes = sessions.map((s) => {
      const row = el("div", "", "account-row");
      const info = el("div", "", "stack");
      info.append(el("strong", s.current ? "This device" : s.label || "Signed-in device"));
      info.append(el("span", `Last seen ${new Date(s.last_seen).toLocaleString()}`, "hint"));
      row.append(info);
      if (!s.current) {
        const btn = el("button", "Sign out", "plain");
        btn.type = "button";
        btn.onclick = async () => {
          try {
            await apiJson(`/api/v1/me/sessions/${encodeURIComponent(s.id)}`, "DELETE");
            loadSessions();
          } catch (err) {
            byId("account-status").textContent = err.message;
          }
        };
        row.append(btn);
      }
      return row;
    });
    box.replaceChildren(...nodes);
  } catch (err) {
    box.replaceChildren(el("p", err.message, "hint"));
  }
}

let cachedGroups = [];

async function renderAdminAccounts(me) {
  const card = byId("admin-accounts-card");
  if (!card || !me?.capabilities?.manage_users) {
    if (card) card.hidden = true;
    return;
  }
  card.hidden = false;
  const adminStatus = byId("admin-accounts-status");
  try {
    const [{ groups = [] }, { users = [] }] = await Promise.all([apiJson("/api/v1/groups"), apiJson("/api/v1/users")]);
    cachedGroups = groups;
    populateGroupSelect(groups, me);
    renderUsersList(users, groups, adminStatus);
    const listing = me.capabilities.super_admin ? await apiJson("/api/integrations").catch(() => null) : null;
    renderGroupsList(groups, me, adminStatus, listing?.browser_pools || []);
  } catch (err) {
    adminStatus.textContent = err.message;
  }
}

function populateGroupSelect(groups, me) {
  const select = byId("new-user-group");
  if (!select) return;
  const assignable = groups.filter((g) => me.capabilities.super_admin || g.can_admin);
  select.replaceChildren(...assignable.map((g) => new Option(g.name, g.id)));
  const superWrap = byId("new-user-super-wrap");
  if (superWrap) superWrap.hidden = !me.capabilities.super_admin;
}

function askToRemove(button, description, label, remove) {
  button.onclick = () => {
    const panel = el("div", "", "confirm");
    const cancel = el("button", "Cancel", "plain");
    const confirm = el("button", label, "danger-fill");
    cancel.type = confirm.type = "button";
    const actions = button.parentElement;
    actions.hidden = true;
    cancel.onclick = () => {
      panel.remove();
      actions.hidden = false;
      button.focus();
    };
    confirm.onclick = async () => {
      confirm.disabled = cancel.disabled = true;
      await remove();
      cancel.disabled = confirm.disabled = false;
    };
    panel.append(el("p", description), cancel, confirm);
    actions.after(panel);
    cancel.focus();
  };
}

function editAccount(user, groups, button, status) {
  const form = byId("edit-account").content.firstElementChild.cloneNode(true);
  const fields = form.elements;
  const actions = button.parentElement;
  form.querySelector("h3").textContent = `Edit @${user.username}`;
  fields.display.value = user.display_name;
  fields.disabledAccount.checked = user.disabled;
  if (window.opryMe.production && user.is_super_admin) fields.kind.querySelector('option[value="pin"]')?.remove();
  const roles = groups.filter(group => group.can_admin).map(group => {
    const label = el("label", group.name);
    const choice = byId("new-user-role").cloneNode(true);
    choice.removeAttribute("id");
    choice.dataset.group = group.id;
    choice.prepend(new Option("No access", ""));
    const role = user.memberships.find(m => m.group_id === group.id)?.role || "";
    choice.value = role;
    label.append(choice);
    form.querySelector("fieldset").append(label);
    return { choice, role };
  });
  fields.kind.onchange = () => {
    fields.secret.value = fields.confirmation.value = "";
    showSecretFields(fields.kind.value, fields.secret.closest(".stack"), fields.secret, fields.confirmation);
  };
  const cancel = form.querySelector("button");
  cancel.onclick = () => {
    form.reset();
    form.remove();
    actions.hidden = false;
    button.focus();
  };
  form.onsubmit = async event => {
    event.preventDefault();
    const message = form.querySelector("[role=status]");
    const submit = form.querySelector("[type=submit]");
    if (submit.disabled) return;
    const changes = {};
    if (fields.display.value !== user.display_name) changes.display_name = fields.display.value.trim();
    if (fields.disabledAccount.checked !== user.disabled) changes.disabled = fields.disabledAccount.checked;
    if (roles.some(({ choice, role }) => choice.value !== role)) {
      changes.memberships = roles.filter(({ choice }) => choice.value).map(({ choice }) => ({ group_id: choice.dataset.group, role: choice.value }));
      if (!user.is_super_admin && !changes.memberships.length) {
        message.textContent = "Choose at least one group. To pause access, disable the account instead.";
        return;
      }
    }
    if (fields.kind.value) {
      if (fields.secret.value !== fields.confirmation.value) {
        message.textContent = "The two PIN/password fields did not match.";
        return;
      }
      changes.credential_kind = fields.kind.value;
      changes.secret = fields.secret.value;
    }
    submit.disabled = cancel.disabled = true;
    try {
      await apiJson(`/api/v1/users/${encodeURIComponent(user.id)}`, "PATCH", changes);
      form.reset();
      status.textContent = `Updated @${user.username}.`;
      await renderAdminAccounts(window.opryMe);
    } catch (err) {
      message.textContent = err.message;
    } finally {
      submit.disabled = cancel.disabled = false;
    }
  };
  actions.hidden = true;
  actions.after(form);
  fields.display.focus();
}

function renderUsersList(users, groups, statusEl) {
  const box = byId("users-list");
  if (!box) return;
  const nameOf = new Map(groups.map((g) => [g.id, g.name]));
  if (!users.length) {
    box.replaceChildren(el("p", "No accounts yet.", "hint"));
    return;
  }
  const rows = users.map((u) => {
    const row = el("div", "", "account-row");
    const info = el("div", "", "stack");
    const badge = u.is_super_admin ? "Super admin" : (u.memberships || []).map((m) => `${nameOf.get(m.group_id) || m.group_id}: ${m.role}`).join(", ");
    const emailPart = u.email ? ` · ${u.email}` : "";
    info.append(el("strong", `${u.display_name || u.username} (@${u.username})`));
    info.append(el("span", `${badge || "No group"} · ${u.credential_kind}${emailPart}${u.locked ? " · locked" : ""}${u.disabled ? " · disabled" : ""}`, "hint"));
    row.append(info);
    if (u.can_modify && u.id !== window.opryMe.user_id) {
      const actions = el("div", "", "actions");
      const edit = el("button", "Edit", "plain");
      edit.type = "button";
      edit.onclick = () => editAccount(u, groups, edit, statusEl);
      actions.append(edit);
      if (u.locked) {
        const unlock = el("button", "Unlock", "plain");
        unlock.type = "button";
        unlock.onclick = async () => {
          try {
            await apiJson(`/api/v1/users/${encodeURIComponent(u.id)}`, "PATCH", { unlock: true });
            statusEl.textContent = `Unlocked @${u.username}.`;
            renderAdminAccounts(window.opryMe);
          } catch (err) {
            statusEl.textContent = err.message;
          }
        };
        actions.append(unlock);
      }
      const remove = el("button", "Remove", "plain");
      remove.type = "button";
      askToRemove(remove, `Remove @${u.username} and sign them out on all devices?`, "Remove account", async () => {
        try {
          await apiJson(`/api/v1/users/${encodeURIComponent(u.id)}`, "DELETE");
          statusEl.textContent = `Removed @${u.username}.`;
          renderAdminAccounts(window.opryMe);
        } catch (err) {
          statusEl.textContent = err.message;
        }
      });
      actions.append(remove);
      row.append(actions);
    }
    return row;
  });
  box.replaceChildren(...rows);
}

function renderGroupsList(groups, me, statusEl, pools) {
  const section = byId("groups-admin-section");
  const box = byId("groups-list");
  if (!section || !box) return;
  section.hidden = !me.capabilities.super_admin;
  if (!me.capabilities.super_admin) return;
  const rows = groups.map((g) => {
    const row = el("div", "", "account-row");
    const info = el("div", "", "stack");
    info.append(el("strong", g.name));
    if (pools.length) browserAccess(info, g, pools, async ids => {
      await apiJson("/api/v1/groups/" + encodeURIComponent(g.id) + "/browsers", "PUT", {ids});
      statusEl.textContent = "Browser access saved.";
      await renderAdminAccounts(window.opryMe);
    });
    info.append(el("span", `${g.members_count} member(s) · browsers: ${(g.browsers || []).join(", ") || "none"}`, "hint"));
    row.append(info);
    if (g.id !== "default") {
      const del = el("button", "Delete", "plain");
      del.type = "button";
      askToRemove(del, `Delete the group “${g.name}”?`, "Delete group", async () => {
        try {
          await apiJson(`/api/v1/groups/${encodeURIComponent(g.id)}`, "DELETE");
          statusEl.textContent = `Deleted group ${g.name}.`;
          renderAdminAccounts(window.opryMe);
        } catch (err) {
          statusEl.textContent = err.message;
        }
      });
      const actions = el("div", "", "actions");
      actions.append(del);
      row.append(actions);
    }
    return row;
  });
  box.replaceChildren(...rows);
}

function wireForms() {
  const userForm = byId("add-user-form");
  const statusEl = byId("admin-accounts-status");
  if (userForm) {
    const kindSelect = byId("new-user-kind");
    const secretWrap = byId("new-user-secret-wrap");
    const secretInput = byId("new-user-secret");
    const confirmInput = byId("new-user-confirm");
    const syncNewUserKind = () => {
      const admin = byId("new-user-super").checked;
      const pin = kindSelect.querySelector('option[value="pin"]');
      const none = kindSelect.querySelector('option[value="none"]');
      if (window.opryMe?.production) none?.remove();
      pin.disabled = admin && Boolean(window.opryMe?.production);
      if (none) none.disabled = admin || byId("new-user-role").value !== "library";
      if (!kindSelect.value || kindSelect.selectedOptions[0].disabled) {
        kindSelect.value = "password";
        secretInput.value = confirmInput.value = "";
      }
      showSecretFields(kindSelect.value, secretWrap, secretInput, confirmInput);
    };
    kindSelect.addEventListener("change", syncNewUserKind);
    byId("new-user-super").addEventListener("change", syncNewUserKind);
    byId("new-user-role").addEventListener("change", syncNewUserKind);
    window.addEventListener("opry-me", syncNewUserKind);
    syncNewUserKind();

    userForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      const kind = kindSelect.value;
      if (kind !== "none" && secretInput.value !== confirmInput.value) {
        statusEl.textContent = "The two PIN/password fields did not match.";
        return;
      }
      statusEl.textContent = "Adding account…";
      const isSuper = Boolean(byId("new-user-super")?.checked);
      const groupId = byId("new-user-group").value;
      const role = byId("new-user-role").value;
      try {
        await apiJson("/api/v1/users", "POST", {
          username: byId("new-user-username").value.trim(),
          display_name: byId("new-user-display").value.trim(),
          email: byId("new-user-email").value.trim() || null,
          is_super_admin: isSuper,
          credential_kind: kind,
          secret: kind === "none" ? "" : secretInput.value,
          memberships: groupId ? [{ group_id: groupId, role }] : [],
        });
        userForm.reset();
        syncNewUserKind();
        statusEl.textContent = "Account created.";
        renderAdminAccounts(window.opryMe);
      } catch (err) {
        statusEl.textContent = err.message;
      }
    });
    userForm.removeAttribute("inert");
  }
  const groupForm = byId("add-group-form");
  if (groupForm) {
    groupForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      statusEl.textContent = "Creating group…";
      const name = byId("new-group-name").value.trim();
      if (!name) return;
      try {
        await apiJson("/api/v1/groups", "POST", { name, browsers: cachedGroups.length ? [] : ["browser-trial"] });
        groupForm.reset();
        statusEl.textContent = `Created group ${name}.`;
        renderAdminAccounts(window.opryMe);
      } catch (err) {
        statusEl.textContent = err.message;
      }
    });
  }
}

wireForms();

function onMe(me) {
  setupPasskeys(me);
  renderSelfCard(me);
  renderAdminAccounts(me);
}

if (window.opryMe) onMe(window.opryMe);
window.addEventListener("opry-me", (event) => onMe(event.detail));
