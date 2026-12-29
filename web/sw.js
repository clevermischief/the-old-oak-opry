// Opry's service worker. It makes the pages installable and lets the shell open when the
// server is not answering. It always asks the network first, so the pages are never stale.
// Stream addresses and calls to the trunk are never touched and never kept.

const CACHE = "opry-shell-19";
const SHELL = ["/", "/tokens.css", "/app.css", "/theme.js", "/shell.js", "/install.js", "/collection.js", "/shelf-view.js", "/shelf-controls.js", "/phone-player.js", "/now-playing.js", "/shelf.js", "/browse.js", "/direct.js", "/browser-sessions.js", "/icons.svg", "/icon.svg", "/icon-192.png", "/manifest.webmanifest"];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((cache) => cache.addAll(SHELL.map((path) => new Request(path, { redirect: "error" }))))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((names) => Promise.all(names.filter((name) => name.startsWith("opry-shell-") && name !== CACHE).map((name) => caches.delete(name))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  const ours = url.origin === self.location.origin && !url.pathname.startsWith("/api/") && !url.pathname.startsWith("/auth/") && !url.pathname.startsWith("/s/");
  if (event.request.method !== "GET" || !ours) return;
  if (url.search || !SHELL.includes(url.pathname)) return;
  event.respondWith(
    fetch(event.request)
      .then((response) => {
        if (response.ok && !response.redirected) {
          const copy = response.clone();
          caches.open(CACHE).then((cache) => cache.put(event.request, copy));
        }
        return response;
      })
      .catch(() => caches.open(CACHE).then((cache) => cache.match(event.request)).then((kept) => kept || Response.error())),
  );
});
