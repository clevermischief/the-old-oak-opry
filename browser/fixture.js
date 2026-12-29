// Generate a short stereo WAV entirely inside the test page.
const rate = 44100, frames = 2 * rate;
const wav = new ArrayBuffer(44 + 4 * frames);
const data = new DataView(wav);
function label(at, text) {
  for (let i = 0; i < text.length; i++) data.setUint8(at + i, text.charCodeAt(i));
}
label(0, "RIFF"); data.setUint32(4, wav.byteLength - 8, true); label(8, "WAVE"); label(12, "fmt ");
data.setUint32(16, 16, true); data.setUint16(20, 1, true); data.setUint16(22, 2, true);
data.setUint32(24, rate, true); data.setUint32(28, rate * 4, true);
data.setUint16(32, 4, true); data.setUint16(34, 16, true); label(36, "data"); data.setUint32(40, frames * 4, true);
for (let i = 0; i < frames; i++) {
  const sample = Math.round(3800 * Math.sin(2 * Math.PI * (i < rate ? 440 : 660) * i / rate));
  data.setInt16(44 + 4*i, sample, true); data.setInt16(46 + 4*i, sample, true);
}
// The player is made when the notes are first asked for. A page that only loads a recording already
// opens a stream of silence, and the browser's own first page must make none: Opry tells tabs apart
// by their streams.
let player = null;
const button = document.getElementById("sound");
function update() {
  const paused = !player || player.paused;
  button.textContent = paused ? "Play notes" : "Pause notes";
  navigator.mediaSession.playbackState = paused ? "paused" : "playing";
}
function notes() {
  if (!player) {
    player = new Audio(URL.createObjectURL(new Blob([wav], { type:"audio/wav" })));
    player.loop = true;
    player.onplay = update;
    player.onpause = update;
  }
  return player;
}
button.onclick = () => notes().paused ? notes().play() : notes().pause();
navigator.mediaSession.setActionHandler("play", () => notes().play());
navigator.mediaSession.setActionHandler("pause", () => notes().pause());
document.getElementById("bottom").onclick = () => { document.getElementById("result").textContent = "Tap received"; };
