// Low-latency live MP3 player for phones using MediaSource Extensions (MSE), with
// automatic fallback to native <audio src> when MSE or audio/mpeg is unavailable or
// when the stream uses another format (WAV/FLAC). Keeps under ~2 s buffered in memory.

import { bindNowPlaying } from "/now-playing.js";

const TARGET_HIGH_SEC = 0.75;
const TARGET_LOW_SEC = 0.4;
const KEEP_BEHIND_SEC = 1.5;
const TRIM_TRIGGER_SEC = 3.5;

/** The private request goes to this phone's authenticated door. Never fall back to a public address. */
export function privateStream(url) {
  const path = new URL(url, location.href).pathname;
  const match = /^\/s\/([a-zA-Z0-9_-]+)(?:\/1\.mp3)?$/.exec(path);
  if (!match) throw new Error("Private listening is unavailable for this address.");
  return "/api/listen/" + match[1];
}

export function privateOption(target) {
  const label = document.createElement("label");
  label.className = "choice";
  const check = document.createElement("input");
  check.type = "checkbox";
  check.autocomplete = "off";
  label.append(check, document.createTextNode("Private listening on this device"));
  const hint = document.createElement("p");
  hint.className = "hint";
  hint.textContent = "Skips the finished Activity visit and hides title details from media controls. Live views and permitted apps can still show playback. The source may keep progress and history.";
  target.before(label, hint);
  return check;
}

function canUseMse() {
  return typeof MediaSource !== "undefined" &&
    typeof MediaSource.isTypeSupported === "function" &&
    MediaSource.isTypeSupported("audio/mpeg") &&
    typeof fetch === "function" &&
    typeof ReadableStream !== "undefined";
}

export function createPhonePlayer(audio, { onError, onStop } = {}) {
  const media = bindNowPlaying(audio);
  let privatePlay = false;
  let active = false;
  let token = 0;
  let abort = null;
  let objectUrl = null;
  let mediaSource = null;
  let internalPause = false;
  let playbackStarted = false;

  function reportError(message) {
    if (typeof onError === "function") onError(message);
  }

  function cleanupMedia() {
    if (abort) {
      abort.abort();
      abort = null;
    }
    if (mediaSource && mediaSource.readyState === "open" && mediaSource.sourceBuffers.length > 0) {
      try {
        mediaSource.endOfStream();
      } catch (err) {
        if (err && err.name !== "InvalidStateError") reportError(err.message || "Stream cleanup warning.");
      }
    }
    mediaSource = null;
    if (objectUrl) {
      URL.revokeObjectURL(objectUrl);
      objectUrl = null;
    }
    audio.playbackRate = 1;
  }

  function stop({ notify = true } = {}) {
    const wasActive = active;
    media.clear();
    token++;
    active = false;
    playbackStarted = false;
    internalPause = true;
    cleanupMedia();
    audio.pause();
    audio.removeAttribute("src");
    audio.load();
    internalPause = false;
    if (wasActive && notify && typeof onStop === "function") onStop();
  }

  function handlePlayFailure(runId, err) {
    if (runId !== token || err?.name === "AbortError") return;
    stop();
    reportError("Press play to listen, or check the household player.");
  }

  function startNative(url, runId) {
    internalPause = true;
    cleanupMedia();
    internalPause = false;
    if (runId !== token) return;
    audio.preload = "none";
    audio.src = url;
    playbackStarted = true;
    const playing = audio.play();
    if (playing && typeof playing.catch === "function") {
      playing.catch(err => handlePlayFailure(runId, err));
    }
  }

  function governLatency(sb) {
    if (!sb || sb.updating || audio.paused || sb.buffered.length === 0) return;
    const end = sb.buffered.end(sb.buffered.length - 1);
    const lead = end - audio.currentTime;
    if (lead > TARGET_HIGH_SEC && audio.playbackRate === 1) {
      audio.preservesPitch = true;
      audio.playbackRate = 1.04;
    } else if (lead <= TARGET_LOW_SEC && audio.playbackRate !== 1) {
      audio.playbackRate = 1;
    }
    const start = sb.buffered.start(0);
    if (audio.currentTime > TRIM_TRIGGER_SEC && audio.currentTime - KEEP_BEHIND_SEC > start) {
      try {
        sb.remove(start, audio.currentTime - KEEP_BEHIND_SEC);
      } catch (err) {
        if (err && err.name !== "InvalidStateError") reportError(err.message || "Buffer trim error.");
      }
    }
  }

  function startMse(url, runId) {
    const controller = new AbortController();
    abort = controller;
    // Attach MediaSource and call audio.play() synchronously inside the click gesture so mobile
    // browsers keep autoplay permission while fetch() and the first MP3 frame arrive.
    const ms = new MediaSource();
    mediaSource = ms;
    objectUrl = URL.createObjectURL(ms);
    audio.src = objectUrl;
    const initialPlay = audio.play();
    if (initialPlay && typeof initialPlay.then === "function") {
      initialPlay.then(() => {
        if (runId === token) playbackStarted = true;
      }).catch(err => handlePlayFailure(runId, err));
    }

    const queue = [];
    let sb = null;

    function flush() {
      if (runId !== token || !sb || sb.updating || ms.readyState !== "open") return;
      if (queue.length > 0) {
        try {
          sb.appendBuffer(queue.shift());
        } catch (err) {
          if (err?.name === "QuotaExceededError" && sb.buffered.length > 0) {
            const trimTo = Math.max(sb.buffered.start(0) + 0.5, audio.currentTime - 0.5);
            if (trimTo > sb.buffered.start(0)) {
              sb.remove(sb.buffered.start(0), trimTo);
              return;
            }
          }
          startNative(url, runId);
        }
        return;
      }
      governLatency(sb);
    }

    ms.addEventListener("sourceopen", () => {
      if (runId !== token) return;
      try {
        sb = ms.addSourceBuffer("audio/mpeg");
      } catch (err) {
        if (err) startNative(url, runId);
        return;
      }
      sb.mode = "sequence";
      sb.addEventListener("updateend", () => {
        if (runId !== token) return;
        flush();
      });
      flush();
    }, { once: true });

    void (async () => {
      let response;
      try {
        response = await fetch(url, { cache: "no-store", signal: controller.signal });
      } catch (err) {
        if (runId !== token || err?.name === "AbortError") return;
        startNative(url, runId);
        return;
      }
      if (runId !== token) {
        controller.abort();
        return;
      }
      const mime = (response.headers.get("content-type") || "").split(";")[0].trim().toLowerCase();
      if (!response.ok || !response.body || mime !== "audio/mpeg") {
        controller.abort();
        startNative(url, runId);
        return;
      }
      const reader = response.body.getReader();
      try {
        while (runId === token) {
          const { done, value } = await reader.read();
          if (done || runId !== token) break;
          if (value && value.byteLength > 0) {
            queue.push(value);
            flush();
          }
        }
        if (runId === token) stop();
      } catch (err) {
        if (runId === token && err?.name !== "AbortError") {
          stop();
          reportError("Playback could not continue. Check the household player.");
        }
      } finally {
        reader.cancel().catch(err => {
          if (err && err.name !== "AbortError") reportError(err.message || "Reader close warning.");
        });
      }
    })();
  }

  function onNativePause() {
    if (!active || internalPause || !playbackStarted || audio.seeking) return;
    stop();
  }

  function onPageLeave() {
    if (active || audio.hasAttribute("src")) stop({ notify: false });
  }

  audio.addEventListener("pause", onNativePause);
  window.addEventListener("pagehide", onPageLeave);

  function start(url, withoutHistory = false) {
    stop({ notify: false });
    privatePlay = withoutHistory;
    if (privatePlay) {
      try { url = privateStream(url); }
      catch (error) { reportError(error.message); return; }
      media.update({title:"Private listening"});
    }
    const runId = ++token;
    active = true;
    if (canUseMse()) {
      startMse(url, runId);
    } else {
      startNative(url, runId);
    }
  }

  function dispose() {
    stop({ notify: false });
    media.dispose();
    audio.removeEventListener("pause", onNativePause);
    window.removeEventListener("pagehide", onPageLeave);
  }

  return {
    start,
    describe: (...args) => { if (!privatePlay) media.update(...args); },
    stop: () => stop(),
    dispose,
    isActive: () => active,
  };
}
