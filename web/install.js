// Offers to install Opry as an app, where this browser can, until a parent says no.
const KEPT = "opry-install";
const MESSAGES = {
  offer: "Put Opry on this device as an app.",
  share: "Put Opry on your Home Screen: tap Share, then Add to Home Screen.",
  install: "Install",
  dismiss: "Not now",
};

function refused() {
  try {
    return localStorage.getItem(KEPT) === "no";
  } catch {
    return false; // Storage is off: the offer comes back with the next page.
  }
}

let banner;
function close() {
  banner?.remove();
  banner = null;
}

function button(words, className, run) {
  const node = document.createElement("button");
  node.type = "button";
  node.textContent = words;
  node.className = className;
  node.onclick = run;
  return node;
}

function offer(words, install) {
  const tabs = document.querySelector("nav.tabs");
  if (!tabs || banner || refused()) return;
  banner = document.createElement("aside");
  banner.className = "install";
  banner.id = "install-offer";
  const said = document.createElement("p");
  said.textContent = words;
  banner.append(said);
  if (install) banner.append(button(MESSAGES.install, "primary", install));
  banner.append(button(MESSAGES.dismiss, "plain", () => {
    try {
      localStorage.setItem(KEPT, "no");
    } catch {
      // As above.
    }
    close();
  }));
  tabs.before(banner); // below the content, so nothing on the page moves when it appears
}

// A browser that can install Opry, and has not, says so with this event and hands over its own question.
window.addEventListener("beforeinstallprompt", event => {
  event.preventDefault();
  offer(MESSAGES.offer, async () => {
    close();
    await event.prompt();
  });
});
window.addEventListener("appinstalled", close);

// An iPhone or iPad installs a page from its Share menu and has no such event. Only there is this `false`.
if (navigator.standalone === false) offer(MESSAGES.share, null);
