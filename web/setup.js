// Phone-first first-run bootstrap for the initial SuperAdmin account.

const form = document.getElementById("setup-form");
const intro = document.getElementById("setup-intro");
const tokenWrap = document.getElementById("setup-token-wrap");
const tokenInput = document.getElementById("setup-token");
const kindSelect = document.getElementById("setup-kind");
const pinNudge = document.getElementById("pin-nudge");
const secretInput = document.getElementById("setup-secret");
const confirmInput = document.getElementById("setup-confirm");
const submitBtn = document.getElementById("setup-submit");
const errorBox = document.getElementById("setup-error");

function showError(message) {
  errorBox.textContent = message;
  errorBox.hidden = !message;
}

kindSelect.addEventListener("change", () => {
  const isPin = kindSelect.value === "pin";
  pinNudge.hidden = !isPin;
  secretInput.inputMode = isPin ? "numeric" : "text";
  confirmInput.inputMode = isPin ? "numeric" : "text";
});

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  showError("");
  const token = tokenWrap.hidden ? "" : tokenInput.value.trim();
  const username = document.getElementById("setup-username").value.trim();
  const displayName = document.getElementById("setup-display").value.trim();
  const email = document.getElementById("setup-email").value.trim() || null;
  const credentialKind = kindSelect.value;
  const secret = secretInput.value;
  if (secret !== confirmInput.value) {
    showError("The two password/PIN fields did not match.");
    return;
  }
  submitBtn.disabled = true;
  try {
    const res = await fetch("/auth/setup", {
      method: "POST",
      redirect: "error",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        token,
        username,
        display_name: displayName,
        email,
        credential_kind: credentialKind,
        no_history: document.getElementById("setup-history").value === "none",
        secret,
        device_label: navigator.userAgent.slice(0, 60),
      }),
      cache: "no-store",
      signal: AbortSignal.timeout(10000),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      showError(data.error || "Could not create the admin account.");
      return;
    }
    location.replace("/");
  } catch (err) {
    showError(err?.message || "Could not reach Opry.");
  } finally {
    submitBtn.disabled = false;
  }
});

async function checkReady() {
  try {
    const res = await fetch("/auth/status", { cache: "no-store", signal: AbortSignal.timeout(8000) });
    if (!res.ok) throw new Error("Reload to check setup status.");
    const status = await res.json();
    if (!status.setup_required) {
      location.replace(status.auth_mode === "required" ? "/signin" : "/");
      return;
    }
    if (location.protocol !== "https:" && !["localhost", "127.0.0.1"].includes(location.hostname)) {
      document.getElementById("notices").textContent = "This page is not using HTTPS. Anything typed here could be read on your home network.";
    }
    const needsToken = Boolean(status.setup_token_required);
    const history = document.getElementById("setup-history");
    if (Number.isInteger(status.activity_days)) {
      history.options[0].textContent = status.activity_days ? "Keep " + status.activity_days + " days" : "No history";
      if (!status.activity_days) history.options[1].remove();
    }
    tokenWrap.hidden = !needsToken;
    tokenInput.required = needsToken;
    if (status.production) kindSelect.querySelector('option[value="pin"]')?.remove();
    form.removeAttribute("inert");
    if (needsToken) {
      intro.textContent = "Enter the one-time setup token printed when Opry started, then create the first super admin account.";
    }
  } catch (err) {
    showError(err?.message || "Could not check setup status.");
  }
}

checkReady();
