// Use the browser's own JSON conversion and authenticator UI.
const el = id => document.getElementById(id);
const account = "/api/v1/me/passkeys";

function supported() {
  return location.protocol === "https:" &&
    typeof window.PublicKeyCredential?.parseCreationOptionsFromJSON === "function" &&
    typeof window.PublicKeyCredential?.parseRequestOptionsFromJSON === "function";
}

async function submit(path, body) {
  const response = await fetch(path, {
    method:"POST", cache:"no-store", redirect:"error", signal:AbortSignal.timeout(15000),
    headers:{"Content-Type":"application/json"}, body:JSON.stringify(body),
  });
  const result = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(result.error || "Verification failed. Start again.");
  return result;
}

export async function answerPasskey(path, challenge) {
  if (!supported()) throw new Error("Open the configured HTTPS address in a browser with passkey support.");
  const options = challenge.publicKey;
  const credential = challenge.register ?
    await navigator.credentials.create({publicKey:PublicKeyCredential.parseCreationOptionsFromJSON(options)}) :
    await navigator.credentials.get({publicKey:PublicKeyCredential.parseRequestOptionsFromJSON(options)});
  if (!credential) throw new Error("No passkey selected.");
  return submit(path, {token:challenge.token, credential:credential.toJSON()});
}

export function setupPasskeys(me) {
  if (!me.is_super_admin || me.auth_mode !== "required" || !me.user_id) return;
  el("passkey-box").hidden = false;
  const info = el("passkey-info");
  if (me.credential_kind !== "password") {
    info.textContent = "Set a password first. A passkey adds a second step after your password.";
    return;
  }
  if (!supported() || me.passkey_origin !== location.origin) {
    info.textContent = "Use the configured HTTPS home name and a browser with passkey support.";
    return;
  }
  const remove = me.mfa_factors.some(f => f.kind === "webauthn");
  const form = el("passkey-form"), action = el("passkey-button"), result = el("passkey-result");
  info.textContent = (remove ?
    "Your password and a passkey are required. Removing both keys requires your password and one working key. If both are lost, use local recovery on the server." :
    "Use two different authenticators. Keep the backup somewhere separate. Both registrations must finish before the extra step takes effect.") +
    " Saving this change signs out every phone on your account.";
  action.textContent = remove ? "Verify and remove both passkeys" : "Add two passkeys";
  form.hidden = false;
  form.removeAttribute("inert");
  let next;
  form.onsubmit = async event => {
    event.preventDefault();
    action.disabled = true;
    const secret = el("passkey-secret");
    try {
      const first = next || submit(account, {secret:secret.value, remove});
      secret.value = "";
      result.textContent = "Waiting for your passkey…";
      const response = await answerPasskey(account + "/finish", await first);
      if (response.status === "signed_out") {
        location.replace("/signin");
        return;
      }
      next = response;
      result.textContent = "First passkey received. Use a different authenticator within two minutes. Neither key is active yet.";
      secret.required = false;
      secret.parentElement.hidden = true;
      action.textContent = "Add backup passkey";
    } catch (error) {
      next = null;
      secret.required = true;
      secret.parentElement.hidden = false;
      action.textContent = remove ? "Verify and remove both passkeys" : "Add two passkeys";
      result.textContent = error.message || "Verification failed. Start again.";
    } finally {
      action.disabled = false;
    }
  };
}
