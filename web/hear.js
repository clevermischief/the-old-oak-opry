// Hearing the sound check with a phone's microphone. Each step of the check opens with
// three short bursts of two tones, and every step has two tones of its own. This file measures
// how much of the sound in the room is those tones. What the microphone picks up stays in this
// page for a moment and is thrown away: nothing of it is kept and nothing of it is sent. The
// page tells Opry only which step it heard.

/** Samples looked at at once: about a twentieth of a second. */
export const BLOCK = 2048;
/** How often the page looks, in milliseconds. */
export const EVERY = 40;
/** Each of a step's two tones must be at least this share of the sound: a small speaker or a
 *  room's echoes can leave one far weaker than the other, */
const EACH = 0.015;
/** and the two together at least this. Anything else in the room is the rest. */
const BOTH = 0.35;
/** Quieter than this is taken as nothing at all, where 1 is as loud as a microphone goes. */
const FLOOR = 0.0005;
/** A step is heard once it has been found this many times */
const NEEDED = 5;
/** inside this many milliseconds. Three bursts last a little over one second. */
const WITHIN = 2500;

let windowFor = new Float32Array(0);

/** A bell-shaped weight for each sample, so a tone does not smear across its neighbours. */
function weights(length) {
  if (windowFor.length !== length) {
    windowFor = Float32Array.from({ length }, (_, n) => 0.5 - 0.5 * Math.cos((2 * Math.PI * n) / (length - 1)));
  }
  return windowFor;
}

/** How much of weighted sound is one tone, from 0 to 1. A lone pure tone is 1; one of two equal tones is a half. */
function share(weighted, energy, weightSum, weightEnergy, rate, hz) {
  const turn = 2 * Math.cos((2 * Math.PI * hz) / rate);
  let before = 0;
  let last = 0;
  for (let n = 0; n < weighted.length; n++) {
    const now = weighted[n] + turn * last - before;
    before = last;
    last = now;
  }
  const power = last * last + before * before - turn * last * before;
  return (2 * power * weightEnergy) / (weightSum * weightSum * energy);
}

/**
 * Which step's signal a stretch of sound holds, if any. `formats` is Opry's list: each has an
 * `id` and its two `tones` in hertz. Returns `{ id, loud }`, where `id` is null when no step's
 * signal is there and `loud` is how loud the room is, from 0 to 1.
 */
export function stepIn(samples, rate, formats) {
  const weight = weights(samples.length);
  const weighted = new Float32Array(samples.length);
  let energy = 0;
  let weightSum = 0;
  let weightEnergy = 0;
  for (let n = 0; n < samples.length; n++) {
    weighted[n] = samples[n] * weight[n];
    energy += weighted[n] * weighted[n];
    weightSum += weight[n];
    weightEnergy += weight[n] * weight[n];
  }
  const loud = Math.sqrt(energy / weightEnergy);
  if (loud < FLOOR) return { id: null, loud };
  let best = null;
  for (const format of formats) {
    const [low, high] = format.tones.map((hz) => share(weighted, energy, weightSum, weightEnergy, rate, hz));
    if (low >= EACH && high >= EACH && low + high >= BOTH && (!best || low + high > best.share)) best = { id: format.id, share: low + high };
  }
  return { id: best ? best.id : null, loud };
}

/** Counts how often each step is found, and says so once a step has been found often enough. */
export class Tally {
  constructor() {
    this.found = []; // [step, when] for each look that found a step
  }

  /** Notes one look at `when` milliseconds. Returns the step that has now been heard, or null. */
  note(id, when) {
    this.found = this.found.filter(([, at]) => when - at <= WITHIN);
    if (!id) return null;
    this.found.push([id, when]);
    if (this.found.filter(([step]) => step === id).length < NEEDED) return null;
    this.found = [];
    return id;
  }
}

/** Why the microphone cannot be used here, in a parent's words, or an empty string when it can. */
export function cannotListen() {
  if (!window.isSecureContext) return "A phone's microphone works only on a page reached over HTTPS. Answer by hand instead.";
  if (!navigator.mediaDevices?.getUserMedia || !window.AudioContext) return "This browser cannot use the microphone here. Answer by hand instead.";
  return "";
}

/**
 * Starts listening. `heard(id)` is called each time a step's signal is heard, and `level(loud)`
 * on every look so the page can show the microphone is working. Returns a function that stops
 * listening and lets the microphone go. It must be called from a tap, which is what lets a
 * phone start listening at all.
 */
export async function listen(formats, heard, level) {
  // Started inside the tap, before anything is waited for: a phone lets sound start only then.
  const context = new AudioContext();
  const started = context.resume();
  let media;
  try {
    // A phone's own cleaning-up of speech would treat a steady tone as noise and take it out.
    media = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false }, video: false });
  } catch (error) {
    context.close().catch(err => console.warn("AudioContext close failed:", err?.message || err));
    throw error;
  }
  await started.catch(err => console.warn("AudioContext resume warning:", err?.message || err));
  const analyser = context.createAnalyser();
  analyser.fftSize = BLOCK;
  // The microphone feeds the measurement and nothing else: it is not recorded, and the one
  // path onward is turned down to nothing. Some browsers measure only what leads to an output.
  const mute = context.createGain();
  mute.gain.value = 0;
  context.createMediaStreamSource(media).connect(analyser);
  analyser.connect(mute);
  mute.connect(context.destination);
  const block = new Float32Array(BLOCK);
  const tally = new Tally();
  const timer = setInterval(() => {
    analyser.getFloatTimeDomainData(block);
    const found = stepIn(block, context.sampleRate, formats);
    level(found.loud);
    const step = tally.note(found.id, performance.now());
    if (step) heard(step);
  }, EVERY);
  return () => {
    clearInterval(timer);
    for (const track of media.getTracks()) track.stop();
    context.close().catch(err => console.warn("AudioContext close failed:", err?.message || err));
  };
}
