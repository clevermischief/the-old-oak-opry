// When a library was last read in full, in words, for every page that says so.
const MESSAGES = {
  never: "Not synced yet",
  synced: when => `Last synced ${when}`,
  failed: when => `The sync on ${when} failed`,
  signedOut: "Signed out: its titles are hidden until someone signs in",
};

export function clock(when) {
  return new Date(when).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

/** `last` as the trunk gives it: `failed_at` only counts while nothing has worked since. */
export function syncedWords(last) {
  const words = last?.synced_at ? MESSAGES.synced(clock(last.synced_at)) : last?.failed_at ? "" : MESSAGES.never;
  return [words, last?.signed_out ? MESSAGES.signedOut : last?.failed_at ? MESSAGES.failed(clock(last.failed_at)) : ""].filter(Boolean).join(" · ");
}
