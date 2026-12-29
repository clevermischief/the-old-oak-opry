// Speakers: every speaker Opry has seen, with the name a parent gave it, the format it is
// sent and when it last asked for an address. A parent names or renames one, answers
// "Is this still ...?", picks its format or forgets it. The sound check below is soundcheck.js.
// Text from the trunk goes in as text, never as markup.
import { browserDelayMenu, busy, element, forgetButton, formatMenu, nameButton, sameQuestion, title, where } from "/speaker-ui.js";
import { call } from "/direct.js";

const byId = (id) => document.getElementById(id);
const said = (words) => (byId("status").textContent = words);
const day = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "long", hour: "numeric", minute: "2-digit" });
const PROOFS = { heard: "this phone's microphone heard it", told: "a parent heard it", chosen: "chosen by hand" };

let direct = { accounts: [], speakers: {}, profiles: {}, music_assignments: {} };

function directSettings(speaker) {
  const box = element("div", "", "stack");
  const add = (name, options, current, save) => {
    const label = element("label", name);
    const select = element("select");
    for (const [text, value] of options) select.add(new Option(text, value));
    if (current && !options.some(([, value]) => value === current)) {
      select.add(new Option("Disconnected listener · choose a replacement", current));
    }
    select.value = current;
    label.append(select);
    box.append(label);
    select.onchange = async () => {
      try {
        await save(select.value);
        await refresh();
      } catch (error) {
        said(error.message);
      }
    };
  };
  const books = direct.accounts.filter((account) => account.protocol !== "music");
  for (const server of new Set(direct.accounts.filter((account) => account.protocol === "music").map((account) => account.server))) {
    const accounts = direct.accounts.filter((account) => account.protocol === "music" && account.server === server);
    add(
      `Usual music listener · ${server}`,
      [["Use household setting", ""], ...accounts.map((account) => [account.label, account.id])],
      direct.music_assignments[server]?.speakers[speaker.addr] || "",
      (account) => call("/assign", { music_server: server, speaker: speaker.addr, account: account || null }),
    );
  }
  if (books.length) {
    add(
      "Usual listener",
      [["Use household setting", ""], ...books.map((account) => [account.label, account.id])],
      direct.speakers[speaker.addr] || "",
      (account) => call("/assign", { speaker: speaker.addr, account: account || null }),
    );
  }
  if (["flac", "wav"].includes(speaker.format?.format)) {
    const profiles = [44100, 48000, 88200, 96000, 192000].flatMap((rate) => [16, 24].map((bits) => [`${rate / 1000} kHz · ${bits} bit`, `${rate}/${bits}`]));
    const saved = direct.profiles[speaker.addr];
    const current = saved?.format === speaker.format.format ? `${saved.rate}/${saved.bits}` : "44100/16";
    add("Direct audio profile this speaker plays", profiles, current, (value) => {
      const [rate, bits] = value.split("/").map(Number);
      return call("/profile", { speaker: speaker.addr, rate, bits });
    });
  }
  return box;
}

let drawn = "";
let timer;

function speakerCard(speaker, formats, hosts, occupancy) {
  const canManage = window.opryMe ? Boolean(window.opryMe.capabilities?.manage_speakers) : true;
  const occ = occupancy?.[speaker.addr] || "idle";
  const card = element("div", "", "card");
  const top = element("div", "", "card-top");
  const pill = speaker.asking
    ? ["Asks a question", "warn"]
    : occ === "in_use"
      ? ["In use", "warn"]
      : occ === "playing"
        ? ["Playing", ""]
        : speaker.format?.lapsed
          ? ["Back on MP3", "warn"]
          : ["", ""];
  top.append(element("h3", title(speaker)), element("span", pill[0], `pill ${pill[1]}`));
  const seenText = speaker.seen ? `${where(speaker.addr, hosts)} · last asked ${day.format(new Date(speaker.seen))}` : where(speaker.addr, hosts);
  card.append(top, element("p", seenText, "hint"));
  if (canManage && speaker.asking) card.append(sameQuestion(speaker, speaker.asking, draw, said));
  const kept = speaker.format;
  const formatName = kept ? formats.find((item) => item.id === kept.format)?.name ?? kept.format : "";
  const how = kept
    ? `${formatName}: ${PROOFS[kept.proof] ?? "saved"} on ${day.format(new Date(kept.since))}.`
    : "MP3 at 128 kbit/s: not checked.";
  card.append(element("p", how, "hint"));
  if (kept?.lapsed) {
    card.append(
      element(
        "p",
        `It kept stopping at once on ${day.format(new Date(kept.lapsed))}, so it gets MP3 at 128 kbit/s. Check it again, or choose its format to send it once more.`,
        "hint",
      ),
    );
  }
  if (canManage) {
    card.append(nameButton(speaker, draw, said), formatMenu(speaker, kept && !kept.lapsed ? kept.format : "", formats, draw, said));
    if (["wav", "mp3_high"].includes(kept?.format) && !kept.lapsed && !speaker.asking) {
      card.append(browserDelayMenu(speaker, draw, said));
    }
    const self = element("details");
    self.append(element("summary", "How it names itself"), element("p", speaker.said.join(" · ") || "Nothing", "hint"));
    if (speaker.name && !speaker.asking) card.append(directSettings(speaker));
    card.append(self, forgetButton(speaker, draw, said));
  }
  return card;
}

/** Draws the speakers Opry answered with, unless a parent is typing or choosing on the page. */
function draw(page) {
  const now = JSON.stringify([page, direct]);
  if (now === drawn || busy(byId("known"))) return;
  drawn = now;
  const speakers = page.speakers ?? [];
  const emptyMsg = "None yet. A speaker is listed once it has played any of Opry's addresses for a few seconds.";
  byId("known").replaceChildren(
    ...(speakers.length ? speakers.map((item) => speakerCard(item, page.formats ?? [], page.hosts ?? {}, page.occupancy ?? {})) : [element("p", emptyMsg, "quiet")]),
  );
}

async function refresh() {
  clearTimeout(timer);
  if (document.hidden) return;
  try {
    const response = await fetch("/api/v1/speakers", { cache: "no-store", signal: AbortSignal.timeout(10000) });
    if (!response.ok) throw new Error("no answer");
    direct = await call("");
    draw(await response.json());
  } catch {
    if (!drawn) byId("known").replaceChildren(element("p", "Opry is not answering.", "quiet"));
  }
  timer = setTimeout(refresh, 5000);
}

/** How long Opry keeps speakers nobody named: as long as it keeps Activity. */
async function kept() {
  try {
    const response = await fetch("/api/v1/activity", { cache: "no-store", signal: AbortSignal.timeout(10000) });
    if (!response.ok) return;
    const days = (await response.json()).days;
    byId("known-kept").textContent =
      days === 0
        ? "Named speakers are kept until you forget them. With no Activity history kept, Opry writes down no other speaker and no times."
        : `Named speakers are kept until you forget them. Others are forgotten ${days} ${days === 1 ? "day" : "days"} after they last asked, as Activity is.`;
  } catch {
    // The line stays empty.
  }
}

window.addEventListener("opry-speakers", refresh);
document.addEventListener("visibilitychange", refresh);
refresh();
kept();
