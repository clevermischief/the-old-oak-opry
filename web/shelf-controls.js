// Player sheet controls: music transport, chapters/tracks, speed picker and seek form.
import { button, el, element, isMusic, savedBook, stamp, whole } from "/shelf-view.js";

export function createControls(ctx) {
  let seeking = false;
  let seekWindow = null;
  let chapters = [];
  let liveChapter = -1;
  let contentsRequest = 0;
  let contentsReady = false;
  let speedBusy = false;
  let musicBusy = false;

  const canJump = start => seekWindow && start >= seekWindow.first && start <= seekWindow.last;

  function jumpChapter(index) {
    if (chapters[index] && canJump(chapters[index].start_seconds)) void seek({ book: chapters[index].start_seconds });
  }
  el("previous-chapter").onclick = () => seek("previous_chapter");
  el("next-chapter").onclick = () => seek("next_chapter");

  const musicLabels = {
    shuffle: { off: "Shuffle off", on: "Shuffle on", smart: "Smart Shuffle" },
    repeat: { off: "Repeat off", collection: "Repeat album or playlist", track: "Repeat this song" },
  };

  function musicControls(state) {
    const controls = state?.away ? null : state?.controls;
    el("music-controls").hidden = !isMusic(ctx.selected()) || !controls;
    for (const key of ["previous", "next"]) el("music-" + key).disabled = musicBusy || !controls?.[key];
    for (const key of ["shuffle", "repeat"]) {
      const btn = el("music-" + key);
      const label = musicLabels[key][controls?.[key]];
      btn.hidden = !label;
      if (label) btn.textContent = label;
      btn.disabled = musicBusy;
    }
  }

  for (const key of ["previous", "next", "shuffle", "repeat"]) {
    el("music-" + key).onclick = async () => {
      const book = ctx.selected();
      if (!isMusic(book) || musicBusy) return;
      musicBusy = true;
      musicControls(ctx.latestPlayer());
      let observed;
      try {
        const response = await fetch("/api/collection/" + encodeURIComponent(book.id) + "/music-control", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(key),
        });
        const result = await response.json();
        if (!response.ok) throw Error(result.error);
        observed = result;
      } catch (error) {
        if (ctx.selected() === book) el("player-said").textContent = error.message;
      } finally {
        musicBusy = false;
        musicControls(ctx.selected() === book && observed ? observed : ctx.latestPlayer());
      }
    };
  }

  async function chooseChapter(i) {
    const b = ctx.selected();
    const entry = chapters[i];
    if (!b || !entry) return;
    const status = el("contents-status");
    try {
      const r = await fetch("/api/collection/" + encodeURIComponent(b.id) + "/chapter", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ number: i + 1, label: entry.label }),
      });
      if (!r.ok) throw Error((await r.json()).error);
      if (ctx.selected() === b) status.textContent = "Playing " + entry.label + ".";
    } catch (error) {
      if (ctx.selected() === b) status.textContent = error.message;
    }
  }

  async function chooseTrack(index) {
    const book = ctx.selected();
    const track = chapters[index];
    if (!book || !track?.playable) return;
    const status = el("contents-status");
    try {
      const response = await fetch("/api/collection/" + encodeURIComponent(book.id) + "/track", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ number: index + 1, item: track.item }),
      });
      if (!response.ok) throw Error((await response.json()).error);
      if (ctx.selected() === book) status.textContent = "Playing " + track.title + ".";
    } catch (error) {
      if (ctx.selected() === book) status.textContent = error.message;
    }
  }

  function renderContents(entries) {
    chapters = entries;
    const cur = ctx.selected();
    if (isMusic(cur)) {
      el("chapter-list").replaceChildren(...entries.map((track, i) => {
        const row = element("li");
        const label = [track.title, track.artists.join(", "), track.seconds == null ? "" : stamp(track.seconds)].filter(Boolean).join(" · ");
        const pick = button(label, () => void chooseTrack(i));
        pick.disabled = true;
        row.append(pick);
        return row;
      }));
      return;
    }
    if (savedBook(cur)) {
      el("seek-from").replaceChildren(new Option("Start of book", "book"));
      el("chapter-list").replaceChildren(...entries.map((entry, i) => {
        const li = element("li");
        const duration = entry.duration_seconds == null ? "" : stamp(entry.duration_seconds);
        const label = [entry.label, duration, entry.finished ? "Finished" : ""].filter(Boolean).join(" · ");
        const pick = button(label, () => void chooseChapter(i));
        pick.disabled = true;
        li.append(pick);
        return li;
      }));
      return;
    }
    const from = el("seek-from");
    const previous = from.value;
    from.replaceChildren(new Option("Start of book", "book"), ...entries.map((entry, i) => new Option("Entry " + (i + 1) + " · " + entry.label, String(i + 1))));
    if ([...from.options].some(option => option.value === previous)) from.value = previous;
    el("chapter-list").replaceChildren(...entries.map((entry, i) => {
      const li = element("li");
      const pick = button(entry.label + " \u00b7 " + stamp(entry.start_seconds), () => jumpChapter(i));
      pick.disabled = true;
      li.append(pick);
      return li;
    }));
  }

  function chapterControls(state) {
    const cur = ctx.selected();
    if (isMusic(cur)) {
      el("chapter-navigation").hidden = true;
      for (const [i, row] of [...el("chapter-list").children].entries()) {
        const track = chapters[i];
        const pick = row.firstElementChild;
        pick.disabled = !track.playable || !state?.playing || !ctx.inUse().has(whole(cur.address));
        if (track.item === state?.item) pick.setAttribute("aria-current", "true");
        else pick.removeAttribute("aria-current");
      }
      return;
    }
    if (savedBook(cur)) {
      const index = chapters.findIndex(chapter => chapter.label === state?.chapter);
      const controls = state?.chapter_controls;
      el("chapter-navigation").hidden = !controls?.previous && !controls?.next;
      const previous = el("previous-chapter");
      const next = el("next-chapter");
      previous.textContent = "Previous chapter";
      previous.disabled = !controls?.previous || index < 0 || (index === 0 && state.timing.position_seconds === 0);
      next.hidden = false;
      next.disabled = !controls?.next || index < 0 || index + 1 >= chapters.length;
      for (const [i, li] of [...el("chapter-list").children].entries()) {
        const pick = li.firstElementChild;
        pick.disabled = !state?.playing || !ctx.inUse().has(whole(cur.address));
        if (chapters[i].label === state?.chapter) pick.setAttribute("aria-current", "true");
        else pick.removeAttribute("aria-current");
      }
      return;
    }
    liveChapter = chapters.findIndex(c => c.start_seconds === state?.chapter_start_seconds);
    const track = !chapters.length && state && Object.hasOwn(state, "previous_start_seconds") && state.chapter_number == null;
    el("chapter-navigation").hidden = !chapters.length && !track;
    const previous = el("previous-chapter");
    const start = state?.previous_start_seconds;
    previous.textContent = track ? "Previous track" : "Previous chapter";
    previous.disabled = !Number.isInteger(start) || !canJump(start);
    el("next-chapter").hidden = !!track;
    el("next-chapter").disabled = liveChapter < 0 || !canJump(chapters[liveChapter + 1]?.start_seconds);
    for (const [i, li] of [...el("chapter-list").children].entries()) {
      const pick = li.firstElementChild;
      pick.disabled = !canJump(chapters[i].start_seconds);
      if (i === liveChapter) pick.setAttribute("aria-current", "true");
      else pick.removeAttribute("aria-current");
    }
  }

  function maybeReadLoanContents() {
    // Contents are read by background post-sync filling or on demand via Read contents;
    // never hijack the browser lane automatically while a listener is opening or playing a title.
  }

  async function loadContents(b, read, hydrate = false) {
    const serial = ++contentsRequest;
    const status = el("contents-status");
    const action = el("read-contents");
    action.disabled = true;
    if (read) status.textContent = isMusic(b) ? "Reading tracks…" : "Opening the book in the household browser to read its contents. This can take half a minute…";
    try {
      const options = read ? { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" } : { cache: "no-store" };
      const response = await fetch("/api/collection/" + encodeURIComponent(b.id) + "/contents", options);
      const result = await response.json();
      if (ctx.selected() !== b || serial !== contentsRequest) return;
      if (!response.ok) throw Error(result.error || "The contents could not be read.");
      renderContents(result);
      chapterControls(ctx.latestPlayer());
      contentsReady = true;
      if (isMusic(b)) {
        if (hydrate && ctx.sheetOpen() && b.copies.length && b.details.cover_source !== "page") {
          await ctx.details(b, true);
          if (ctx.selected()?.id !== b.id || serial !== contentsRequest || !ctx.sheetOpen()) return;
        }
        if (!read && hydrate && !result.length) { void loadContents(ctx.selected(), true); return; }
        if (read) {
          await ctx.loadShelf();
          if (ctx.selected()?.id !== b.id || serial !== contentsRequest || !ctx.sheetOpen()) return;
          ctx.showBook(ctx.selected());
        }
        const episodes = result.some(entry => entry.episode);
        const songs = result.some(entry => !entry.episode);
        el("contents-heading").textContent = episodes ? (songs ? "Tracks and episodes" : "Episodes") : "Tracks";
        el("read-contents").textContent = episodes ? "Refresh list" : "Refresh tracks";
        const count = ctx.selected().editions[0].listed_count;
        if (count > result.length) status.textContent = result.length + " of " + count + " entries are visible in the source.";
        else if (!result.length) status.textContent = "No tracks are available.";
        else status.textContent = episodes ? result.length + " entries." : "Choose a track while listening.";
        return;
      }
      if (savedBook(b)) status.textContent = result.length ? "Choose a chapter while listening." : "Read the chapters from the household browser.";
      else status.textContent = result.length ? result.length + " entries. Times are from the start of the book." : "Opry reads the chapters after each sync. To read them now, choose Read contents.";
      if (hydrate && ctx.sheetOpen() && b.copies.length && (!b.details.description || (savedBook(b) && (!b.details.description_complete || !result.length || b.details.cover_source !== "page")))) {
        await ctx.details(b, true);
      }
      maybeReadLoanContents();
      if (read && savedBook(b)) {
        await ctx.loadShelf();
        ctx.refreshShown(b);
      }
    } catch (error) {
      if (ctx.selected() === b && serial === contentsRequest) status.textContent = error.message + (chapters.length ? " The saved contents are still available." : "");
    } finally {
      if (ctx.selected()?.id === b.id && serial === contentsRequest) action.disabled = false;
    }
  }
  el("read-contents").onclick = () => { if (ctx.selected()) void loadContents(ctx.selected(), true); };

  const speedLabel = percent => String(percent / 100) + "\u00d7";
  function showSpeed(percent) {
    el("speed-panel").hidden = !Number.isInteger(percent);
    if (Number.isInteger(percent)) el("speed-options").textContent = "Speed " + speedLabel(percent);
  }
  async function requestSpeed(percent) {
    if (!ctx.selected() || speedBusy) return;
    const b = ctx.selected();
    const view = ctx.playerView();
    speedBusy = true;
    const options = el("speed-options");
    const form = el("speed-form");
    const select = el("speed-value");
    const status = el("speed-status");
    options.disabled = true;
    select.disabled = true;
    try {
      const response = await fetch("/api/collection/" + encodeURIComponent(b.id) + "/speed", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(percent == null ? {} : { percent }),
      });
      const data = await response.json();
      if (ctx.selected() !== b || ctx.playerView() !== view) return;
      if (!response.ok) throw Error(data.error || "Speed is unavailable.");
      showSpeed(data.percent);
      if (percent == null) {
        const choices = data.choices ?? [];
        if (!data.choices) {
          for (let n = data.min_percent; n <= data.max_percent; n += data.step_percent) choices.push(n);
        }
        select.replaceChildren(...choices.map(n => new Option(speedLabel(n), String(n))));
        select.value = String(data.percent);
        form.hidden = false;
        options.setAttribute("aria-expanded", "true");
        status.textContent = "";
      } else {
        form.hidden = true;
        options.setAttribute("aria-expanded", "false");
        status.textContent = "Speed set to " + speedLabel(data.percent) + ".";
      }
    } catch (error) {
      if (ctx.selected() === b && ctx.playerView() === view) status.textContent = error.message;
    } finally {
      if (ctx.selected() === b && ctx.playerView() === view) {
        speedBusy = false;
        options.disabled = false;
        select.disabled = false;
      }
    }
  }
  el("speed-options").onclick = () => {
    if (el("speed-form").hidden) void requestSpeed(null);
    else { el("speed-form").hidden = true; el("speed-options").setAttribute("aria-expanded", "false"); }
  };
  el("speed-form").onsubmit = e => e.preventDefault();
  el("speed-value").onchange = () => void requestSpeed(Number(el("speed-value").value));

  async function seek(target) {
    const b = ctx.selected();
    if (!b || seeking || (!seekWindow && !ctx.latestPlayer()?.chapter_controls)) return;
    const view = ctx.playerView();
    seeking = true;
    updateSeekForm();
    const status = el("seek-status");
    status.textContent = "Seeking…";
    try {
      const response = await fetch("/api/collection/" + encodeURIComponent(b.id) + "/seek", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(target),
      });
      const result = await response.json();
      if (ctx.selected() !== b || view !== ctx.playerView()) return;
      if (!response.ok) { status.textContent = result.error; return; }
      const chapter = result.chapter_duration_seconds == null ? "" : " · " + result.chapter + " · " + stamp(result.chapter_position_seconds) + " of " + stamp(result.chapter_duration_seconds);
      const label = savedBook(b) ? result.chapter : "Book";
      status.textContent = label + " · " + stamp(result.timing.position_seconds) + " of " + stamp(result.timing.duration_seconds) + chapter;
    } catch {
      if (ctx.selected() === b && view === ctx.playerView()) status.textContent = "The player could not confirm the seek.";
    } finally {
      if (view === ctx.playerView()) { seeking = false; updateSeekForm(); }
    }
  }

  function jumpSeconds(book) {
    return ctx.latestPlayer()?.chapter_controls?.step_seconds ?? (savedBook(book) ? 15 : 30);
  }
  el("back-thirty").onclick = () => seek({ relative: -jumpSeconds(ctx.selected()) });
  el("ahead-thirty").onclick = () => seek({ relative: jumpSeconds(ctx.selected()) });

  function selectedChapter() {
    if (el("seek-from").value === "book") return null;
    const number = Number(el("seek-from").value);
    const start = chapters[number - 1]?.start_seconds;
    const total = ctx.latestPlayer()?.timing?.scope === "book" ? ctx.latestPlayer().timing.duration_seconds : null;
    const end = chapters[number]?.start_seconds ?? total;
    return { number, start, length: end == null ? null : end - start };
  }

  function updateSeekForm() {
    const chapter = selectedChapter();
    el("seek-go").disabled = !seekWindow || seeking;
    if (chapter && chapter.length != null) el("seek-range").textContent = "Chapter duration " + stamp(chapter.length) + ". Choose a time before the end.";
    else if (!chapter && seekWindow) el("seek-range").textContent = "Available book times from " + stamp(seekWindow.first) + " to " + stamp(seekWindow.last) + ".";
    else el("seek-range").textContent = chapter ? "The player will check this chapter’s duration." : "Read the table of contents to choose a chapter.";
  }

  function editSeekForm() {
    el("seek-url").hidden = true;
    el("seek-status").textContent = "";
    updateSeekForm();
  }
  el("seek-from").onchange = editSeekForm;
  el("seek-time").oninput = editSeekForm;
  el("seek-form").onsubmit = async event => {
    event.preventDefault();
    const input = el("seek-time").value.trim();
    if (!/^(?:\d{1,3}:[0-5]\d:[0-5]\d|\d{1,4}:[0-5]\d)$/.test(input)) { el("seek-status").textContent = "Enter m:ss or h:mm:ss."; return; }
    const seconds = input.split(":").reduce((sum, part) => sum * 60 + Number(part), 0);
    const chapter = selectedChapter();
    if (chapter?.length != null && seconds >= chapter.length) { el("seek-status").textContent = "Choose a time before the end of the chapter."; return; }
    const target = chapter ? { chapter: { number: chapter.number, seconds } } : { book: seconds };
    const absolute = (chapter?.start ?? 0) + seconds;
    if (event.submitter === el("copy-seek")) {
      if (!chapter && ctx.latestPlayer()?.timing?.scope === "book" && seconds > ctx.latestPlayer().timing.duration_seconds) {
        el("seek-status").textContent = "Choose a time within the book."; return;
      }
      const remoteUrl = ctx.remoteUrl();
      if (!remoteUrl) { el("seek-status").textContent = "This installation has no remote control address."; return; }
      const file = chapter ? "seek-chapter-" + chapter.number + "-" + seconds + ".mp3" : "seek-book-" + seconds + ".mp3";
      const field = el("seek-url");
      field.value = new URL(file, remoteUrl).href;
      field.hidden = false;
      try { await navigator.clipboard.writeText(field.value); el("seek-status").textContent = "Seek address copied."; }
      catch { field.focus(); field.select(); el("seek-status").textContent = "Select and copy the seek address shown."; }
      return;
    }
    if (!canJump(absolute)) { el("seek-status").textContent = "Choose a time within the range shown."; return; }
    await seek(target);
  };

  return {
    musicControls,
    chapterControls,
    maybeReadLoanContents,
    loadContents,
    showSpeed,
    jumpSeconds,
    updateSeekForm,
    isSpeedBusy: () => speedBusy,
    isSeeking: () => seeking,
    hasMissingContents: () => contentsReady && !chapters.length,
    tracks: () => isMusic(ctx.selected()) ? chapters : [],
    setSeekWindow(next) { seekWindow = next; },
    resetForBook() {
      speedBusy = false;
      showSpeed(null);
      el("speed-form").hidden = true;
      el("speed-options").disabled = false;
      el("speed-options").setAttribute("aria-expanded", "false");
      el("speed-status").textContent = "";
      renderContents([]);
      el("contents-panel").open = false;
      el("contents-status").textContent = "";
      chapterControls(null);
      musicControls(null);
      contentsReady = false;
      seeking = false;
      seekWindow = null;
      el("seek-panel").hidden = true;
      el("seek-status").textContent = "";
      el("seek-time").value = "";
      el("time-panel").open = false;
      el("seek-url").hidden = true;
      updateSeekForm();
    },
  };
}
