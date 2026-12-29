// Phone-first sign-in flow. Renders no server text as markup.

const notices = document.getElementById("notices");
const form = document.getElementById("signin-form");
const usernameInput = document.getElementById("username");
const secretLabel = document.getElementById("secret-label");
const secretInput = document.getElementById("secret");
const modePassword = document.getElementById("mode-password");
const modePin = document.getElementById("mode-pin");
const submitBtn = document.getElementById("signin-submit");
const errorBox = document.getElementById("signin-error");
const oidcBox = document.getElementById("oidc-box");
const MODE_STORAGE_KEY = "opry-signin-mode";

function applyInputMode(mode) {
  const isPin = mode === "pin";
  modePin.checked = isPin;
  modePassword.checked = !isPin;
  secretLabel.textContent = isPin ? "PIN" : "Password";
  secretInput.inputMode = isPin ? "numeric" : "text";
  if (isPin) {
    secretInput.setAttribute("pattern", "[0-9]*");
  } else {
    secretInput.removeAttribute("pattern");
  }
}

modePassword.addEventListener("change", () => applyInputMode("password"));
modePin.addEventListener("change", () => applyInputMode("pin"));
try {
  const saved = localStorage.getItem(MODE_STORAGE_KEY);
  if (saved === "pin" || saved === "password") applyInputMode(saved);
} catch (err) {
  console.warn("Could not read saved sign-in mode:", err?.message || err);
}

function showHttpNotice() {
  if (location.protocol === "https:" || ["localhost", "127.0.0.1"].includes(location.hostname)) return;
  const details = document.createElement("details");
  details.className = "notice";
  const summary = document.createElement("summary");
  summary.textContent = "This page is not using HTTPS";
  const body = document.createElement("p");
  body.textContent = "Anything typed here could be read on your home network. Opry still works without a proxy.";
  details.append(summary, body);
  notices.append(details);
}

function showError(message) {
  errorBox.textContent = message;
  errorBox.hidden = !message;
}

async function submitLogin(username, secret) {
  showError("");
  submitBtn.disabled = true;
  try {
    const res = await fetch("/auth/login", {
      method: "POST",
      redirect: "error",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ username, secret: secret || null, device_label: navigator.userAgent.slice(0, 60) }),
      cache: "no-store",
      signal: AbortSignal.timeout(10000),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      showError(data.error || "Sign-in failed. Check your username and PIN or password.");
      return;
    }
    if (data.status === "mfa_required" && data.publicKey) {
      secretInput.value = "";
      const { answerPasskey } = await import("/passkeys.js");
      await answerPasskey("/auth/passkeys", data);
      location.replace("/");
      return;
    }
    if (data.status === "mfa_required") {
      showError(`A second factor (${(data.methods || []).join(", ")}) is required for this account.`);
      return;
    }
    if (data.credential_kind === "pin" || data.credential_kind === "password") {
      try {
        localStorage.setItem(MODE_STORAGE_KEY, data.credential_kind);
      } catch (err) {
        console.warn("Could not save sign-in mode:", err?.message || err);
      }
    }
    location.replace("/");
  } catch (err) {
    showError(err?.message || "Could not reach Opry.");
  } finally {
    submitBtn.disabled = false;
  }
}

async function init() {
  showHttpNotice();
  try {
    const statusRes = await fetch("/auth/status", { cache: "no-store", signal: AbortSignal.timeout(8000) });
    if (!statusRes.ok) throw new Error("Reload to check sign-in status.");
    const status = await statusRes.json();
    if (status.setup_required) {
      location.replace("/setup");
      return;
    }
    if (status.auth_mode === "local-owner") {
      location.replace("/");
      return;
    }
    form.removeAttribute("inert");
    if (status.oidc_enabled) oidcBox.hidden = false;
  } catch (err) {
    showError(err?.message || "Could not check server status.");
  }
}

form.addEventListener("submit", (event) => {
  event.preventDefault();
  submitLogin(usernameInput.value.trim(), secretInput.value);
});

init();
