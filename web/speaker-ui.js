// What the Activity and Speakers pages share about a speaker: its name and a way to give
// or change it, the format it is sent and why, the "Is this still ...?" question, and the
// calls behind them. Text from the trunk goes in as text, never as markup.

export function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

export function button(words, className, press) {
  const node = element("button", words, className);
  node.type = "button";
  node.addEventListener("click", press);
  return node;
}

/** Makes one call that changes something. Throws the trunk's own words when it says no. */
export async function send(method, path, body) {
  const response = await fetch(path, { method, cache: "no-store", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
  const answer = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(answer.error || "Opry could not do that.");
  return answer;
}

const speakerPath = (addr) => "/api/v1/speakers/" + encodeURIComponent(addr);

/** What a speaker is called: the name a parent gave it, or what it is until it has one. */
export function title(speaker) {
  return speaker.name || "Unnamed speaker";
}

/** Where a speaker is: its address, with what the home's name server calls it. */
export function where(addr, hosts) {
  const host = hosts?.[addr];
  return host ? `${host.split(".")[0]} (${addr})` : addr;
}

const LOSSLESS = new Set(["flac", "wav"]);

/** The format a speaker is sent, in a parent's words, and what that does to the sound. */
export function received(format, formats) {
  const name = formats.find((f) => f.id === format)?.name ?? format;
  return `${name} · ${LOSSLESS.has(format) ? "no loss added" : "re-encoded by Opry"}`;
}

const FALLBACKS = {
  unconfirmed: "It named itself in a new way, so it gets MP3 until you say it is the same speaker.",
  lapsed: "It kept stopping on its own format, so it went back to MP3. Choose its format again to retry.",
  busy: "As many speakers as can have their own format were playing, so it got MP3 this time.",
  failed: "Its own encoder would not start, so it got MP3 this time.",
};

/** Why a speaker with a format of its own was sent MP3, or nothing. */
export function fallback(reason) {
  return FALLBACKS[reason] ?? "";
}

/**
 * A "Name" or "Rename" button that opens a small form in place. `done` gets Opry's answer;
 * `said` shows what went wrong.
 */
export function nameButton(speaker, done, said) {
  const wrap = element("div", "", "stack");
  const open = button(speaker.name ? "Rename" : "Name", "plain", () => {
    open.hidden = true;
    form.hidden = false;
    field.value = speaker.name || "";
    field.focus();
  });
  const form = element("form", "", "inline-form");
  form.hidden = true;
  const field = element("input");
  Object.assign(field, { type: "text", maxLength: 40, placeholder: "Kitchen speaker", autocomplete: "off" });
  field.setAttribute("aria-label", "Speaker name");
  const save = element("button", "Save", "primary");
  const cancel = button("Cancel", "", () => {
    form.hidden = true;
    open.hidden = false;
  });
  form.append(field, save, cancel);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    save.disabled = true;
    try {
      const answer = await send("PUT", speakerPath(speaker.addr), { name: field.value });
      field.blur(); // the page may draw again once the field is let go
      done(answer);
      said(field.value.trim() ? `Saved. This speaker is called ${field.value.trim()}.` : "Name cleared.");
    } catch (error) {
      said(error.message);
      save.disabled = false;
    }
  });
  wrap.append(open, form);
  return wrap;
}

/** A menu of every format for a speaker. Picking one keeps it for that speaker. */
export function formatMenu(speaker, current, formats, done, said) {
  const field = element("label", "Format for this speaker");
  const select = element("select");
  if (!current) select.add(new Option("Choose…", ""));
  for (const format of formats) select.add(new Option(format.name, format.id));
  select.value = current ?? "";
  select.addEventListener("change", async () => {
    select.blur(); // the page may draw again once the menu is let go
    if (!select.value) return;
    try {
      done(await send("PUT", speakerPath(speaker.addr), { format: select.value }));
      said(`Saved. ${title(speaker)} gets ${formats.find((f) => f.id === select.value)?.name} from its next play.`);
    } catch (error) {
      said(error.message);
    }
  });
  field.append(select);
  return field;
}

export function browserDelayMenu(speaker, done, said) {
  const field = element("label", "Browser playback delay");
  const select = element("select");
  select.add(new Option("Standard", "standard"));
  select.add(new Option("Shorter delay", "short"));
  const saved = speaker.format.short_browser_delay ? "short" : "standard";
  select.value = saved;
  select.addEventListener("change", async () => {
    select.blur();
    select.disabled = true;
    try {
      done(await send("PUT", speakerPath(speaker.addr) + "/browser-delay", { shorten: select.value === "short" }));
      said("Saved. Play the title address again to use this setting.");
    } catch (error) {
      select.value = saved;
      said(error.message);
    } finally {
      select.disabled = false;
    }
  });
  field.append(select);
  return field;
}

/** "Is this still Kitchen?" for an address that named itself in a new way. */
export function sameQuestion(speaker, asking, done, said) {
  const box = element("div", "", "confirm");
  box.setAttribute("role", "group");
  box.append(element("p", `Is this still ${title(speaker)}? Something at ${speaker.addr} now calls itself “${asking}”.`));
  const answer = (same) => async () => {
    try {
      done(await send("POST", speakerPath(speaker.addr) + "/same", { same }));
      said(same ? `Saved. It is still ${title(speaker)}.` : `${title(speaker)}'s name and format are forgotten. Name the new device when you like.`);
    } catch (error) {
      said(error.message);
    }
  };
  const pair = element("div", "", "pair");
  pair.append(button("Yes, the same speaker", "primary", answer(true)), button("No, another device", "", answer(false)));
  box.append(pair);
  return box;
}

/** "Forget", which asks once before it forgets. */
export function forgetButton(speaker, done, said) {
  const wrap = element("div", "", "stack");
  const ask = button("Forget this speaker", "danger", () => {
    ask.hidden = true;
    box.hidden = false;
  });
  const box = element("div", "", "confirm");
  box.hidden = true;
  box.append(element("p", `Forget ${title(speaker)}? Its name and format go, and it gets MP3 at 128 kbit/s.`));
  const pair = element("div", "", "pair");
  pair.append(
    button("Keep it", "", () => {
      box.hidden = true;
      ask.hidden = false;
    }),
    button("Forget it", "danger-fill", async () => {
      try {
        done(await send("DELETE", speakerPath(speaker.addr)));
        said(`Forgotten. ${speaker.addr} gets MP3 at 128 kbit/s again.`);
      } catch (error) {
        said(error.message);
      }
    }),
  );
  box.append(pair);
  wrap.append(ask, box);
  return wrap;
}

/** Reports whether a parent is in the middle of something on the page: a menu or a form. */
export function busy(root) {
  const active = document.activeElement;
  return Boolean(active && root.contains(active) && (active.tagName === "SELECT" || active.tagName === "INPUT"));
}
