// The phone has one media session, even when a Collection stream continues behind another sheet.
const playing = new Map();
let displayed = null;

/** Reuse the shelf's local artwork. A stream address must never reach the media controls. */
export function coverSource(book) {
  if (book.direct_api && book.accounts?.length && book.has_art !== false) {
    return "/api/direct/books/" + encodeURIComponent(book.id) + "/cover";
  }
  const path = "/api/collection/" + encodeURIComponent(book.id) + "/cover";
  if (typeof book.cover_url === "string" && (book.cover_url === path || book.cover_url.startsWith(path + "?"))) return book.cover_url;
  return book.details?.cover ? "data:image/jpeg;base64," + book.details.cover : "";
}

function publish() {
  const current = [...playing.values()].at(-1) ?? null;
  if (current === displayed) return;
  displayed = current;
  try {
    navigator.mediaSession.metadata = current && new MediaMetadata(current);
  } catch {
    // A browser may implement only part of Media Session. Keep the stream playing.
    console.warn("This browser could not display playback details.");
  }
}

/** Only an element that has started playing can claim the phone's media controls. */
export function bindNowPlaying(audio) {
  let details = null;
  const listeners = new AbortController();
  const options = { signal: listeners.signal };
  function show() {
    if (!navigator.mediaSession || typeof MediaMetadata !== "function" || !audio.hasAttribute("src")) return;
    playing.set(audio, details);
    publish();
  }
  function clear() {
    if (playing.delete(audio)) publish();
  }
  function update(book, { track, artists, chapter } = {}) {
    const title = track || [book.title, chapter].filter(Boolean).join(" · ");
    const artist = artists?.join(", ") || book.author?.join(", ") || "";
    const album = track || chapter ? book.title : "";
    const src = coverSource(book);
    // Polls also report elapsed time. Don't make Android reload an unchanged cover on every tick.
    if (details && title === details.title && artist === details.artist && album === details.album && src === (details.artwork[0]?.src ?? "")) return;
    details = { title, artist, album, artwork: src ? [{ src }] : [] };
    if (playing.has(audio)) show();
  }
  audio.addEventListener("playing", show, options);
  for (const event of ["pause", "ended", "error", "emptied"]) audio.addEventListener(event, clear, options);
  return { update, clear, dispose() { clear(); listeners.abort(); } };
}
