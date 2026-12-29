// Tries the sound check's listening code (web/hear.js) away from a phone: against the check's
// signal as a room might return it, and against sound that must not be taken for a signal.
// Run it after changing hear.js or the tones in src/soundcheck.rs:
//   node scripts/check_hearing.mjs [wanted=file ...]
// Each file is raw sound (16-bit, 44.1 kHz, stereo) and `wanted` is the one step it should be
// heard to hold, or nothing. The check's own excerpt is always tried, and must hold none.
import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import path from "node:path";

const repo = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const { stepIn, Tally, BLOCK, EVERY } = await import(pathToFileURL(path.join(repo, "web/hear.js")).href);

const FORMATS = [
  { id: "flac", tones: [1050, 1650] },
  { id: "wav", tones: [1200, 1800] },
  { id: "mp3_high", tones: [1350, 1950] },
  { id: "mp3", tones: [1500, 2250] },
];

let seed = 7;
const random = () => ((seed = (seed * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff) * 2 - 1;

/** The signal as src/soundcheck.rs makes it: three bursts of two tones, 240 ms on and 160 ms off. */
function signal(format, rate, level = 0.2, balance = 1) {
  const [low, high] = format.tones;
  const out = [];
  for (let burst = 0; burst < 3; burst++) {
    const on = Math.round(0.24 * rate);
    for (let n = 0; n < on; n++) {
      const at = n / rate;
      const edge = Math.min(at, 0.24 - at);
      const rise = edge < 0.01 ? 0.5 - 0.5 * Math.cos((Math.PI * edge) / 0.01) : 1;
      out.push(level * rise * (Math.sin(2 * Math.PI * low * at) + balance * Math.sin(2 * Math.PI * high * at)));
    }
    for (let n = 0; n < Math.round(0.16 * rate); n++) out.push(0);
  }
  return out;
}

/** A room: the sound comes back a few times, quieter each time, over steady noise. */
function room(sound, rate, noise) {
  const out = new Float32Array(sound.length + rate);
  for (const [delay, gain] of [[0, 1], [0.013, 0.5], [0.031, 0.35], [0.07, 0.2], [0.15, 0.1]]) {
    const shift = Math.round(delay * rate);
    for (let n = 0; n < sound.length; n++) out[n + shift] += gain * sound[n];
  }
  for (let n = 0; n < out.length; n++) out[n] += noise * random();
  return out;
}

/** Looks at sound as the page does, a block every 40 ms, and returns each step it says it heard. */
function listenTo(samples, rate) {
  const tally = new Tally();
  const heard = [];
  const step = Math.round((EVERY / 1000) * rate);
  for (let at = 0; at + BLOCK <= samples.length; at += step) {
    const found = stepIn(samples.subarray(at, at + BLOCK), rate, FORMATS);
    const id = tally.note(found.id, (at / rate) * 1000);
    if (id) heard.push(id);
  }
  return heard;
}

let failed = 0;
function expect(name, got, wanted) {
  const ok = JSON.stringify(got) === JSON.stringify(wanted);
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: heard ${JSON.stringify(got)}${ok ? "" : ", wanted " + JSON.stringify(wanted)}`);
}

for (const rate of [44100, 48000]) {
  for (const format of FORMATS) {
    const quiet = [...new Array(rate).fill(0), ...signal(format, rate), ...new Array(rate).fill(0)];
    expect(`${format.id} at ${rate} Hz, clean`, [...new Set(listenTo(Float32Array.from(quiet), rate))], [format.id]);
    // A small speaker across a room: the signal a tenth as loud, noise almost as loud as it,
    // and the higher tone four times weaker than the lower.
    const far = room(signal(format, rate, 0.02, 0.25), rate, 0.012);
    expect(`${format.id} at ${rate} Hz, far away in a noisy room`, [...new Set(listenTo(far, rate))], [format.id]);
  }
}

// Many rooms: echoes at random delays and strengths, the higher tone at a random weakness, and
// noise from a quarter to nearly all of the signal's loudness.
function manyRooms(rate, tries) {
  let heard = 0, wrong = 0;
  for (let n = 0; n < tries; n++) {
    const format = FORMATS[n % FORMATS.length];
    const balance = 0.25 + 0.75 * Math.abs(random());
    const dry = signal(format, rate, 0.02, balance);
    const out = new Float32Array(dry.length + rate);
    const echoes = [[0, 1], ...Array.from({ length: 5 }, () => [0.003 + 0.2 * Math.abs(random()), 0.6 * Math.abs(random())])];
    for (const [delay, gain] of echoes) {
      const shift = Math.round(delay * rate);
      for (let i = 0; i < dry.length; i++) out[i + shift] += gain * dry[i];
    }
    const noise = 0.004 + 0.012 * Math.abs(random());
    for (let i = 0; i < out.length; i++) out[i] += noise * random();
    const got = [...new Set(listenTo(out, rate))];
    if (got.length === 1 && got[0] === format.id) heard++;
    else if (got.length) wrong++;
  }
  return { heard, wrong };
}
for (const rate of [44100, 48000]) {
  const { heard, wrong } = manyRooms(rate, 400);
  console.log(`${wrong === 0 && heard >= 380 ? "ok  " : "FAIL"} 400 random rooms at ${rate} Hz: the right step heard in ${heard}, a wrong step in ${wrong}`);
  if (wrong || heard < 380) failed++;
}

// What must not be taken for a signal: silence, noise, one tone alone, and a steady hum of both
// tones is the one thing that would be, so it is not tried here.
const rate = 48000;
expect("silence", listenTo(new Float32Array(rate * 3), rate), []);
expect("noise", listenTo(Float32Array.from({ length: rate * 5 }, () => 0.3 * random()), rate), []);
expect("one tone of a pair", listenTo(Float32Array.from({ length: rate * 3 }, (_, n) => 0.2 * Math.sin((2 * Math.PI * 1050 * n) / rate)), rate), []);
expect("the tones of two different steps", listenTo(Float32Array.from({ length: rate * 3 }, (_, n) => 0.2 * (Math.sin((2 * Math.PI * 1050 * n) / rate) + Math.sin((2 * Math.PI * 1800 * n) / rate))), rate), []);

// Raw files: the check's own excerpt must hold no signal, and a whole check stream holds
// exactly its step's. Each is named `<what it should hear>=<path>`; an empty name means nothing.
for (const entry of ["=" + path.join(repo, "sound/check.pcm"), ...process.argv.slice(2)]) {
  const [wanted, file] = entry.split("=");
  const raw = readFileSync(file);
  const samples = new Float32Array(Math.floor(raw.length / 4));
  for (let n = 0; n < samples.length; n++) samples[n] = (raw.readInt16LE(n * 4) + raw.readInt16LE(n * 4 + 2)) / 65536;
  const heard = listenTo(samples, 44100);
  expect(`${path.basename(file)} (${(samples.length / 44100).toFixed(1)} s)`, [...new Set(heard)], wanted ? [wanted] : []);
  if (wanted) console.log(`     the signal was heard ${heard.length} times in that stream`);
}
process.exit(failed ? 1 : 0);
