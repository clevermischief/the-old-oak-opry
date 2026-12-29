"""Render Opry's own prompts offline. Text enters on stdin and is never logged."""
import io
import json
import math
import os
import subprocess
import sys
import wave
from array import array
from pathlib import Path

# Piper imports ONNX Runtime, which can initialize a telemetry ID during import.
os.environ["ORT_DISABLE_TELEMETRY"] = "1"

from piper import PiperVoice
from piper.config import PiperConfig
from piper.voice import ESPEAK_DATA_DIR
from onnxruntime import SessionOptions, InferenceSession

MODEL = "/opt/opry/voice/voice.onnx"
options = SessionOptions()
options.intra_op_num_threads = 2
options.inter_op_num_threads = 1
voice = PiperVoice(config=PiperConfig.from_dict(json.loads(Path(MODEL + ".json").read_text())),
                   session=InferenceSession(MODEL, sess_options=options, providers=["CPUExecutionProvider"]),
                   espeak_data_dir=Path(ESPEAK_DATA_DIR), download_dir=Path("/tmp"))
rate = voice.config.sample_rate


def speech(text):
    out = io.BytesIO()
    with wave.open(out, "wb") as wav:
        voice.synthesize_wav(text, wav)
    with wave.open(io.BytesIO(out.getvalue()), "rb") as wav:
        return wav.readframes(wav.getnframes())


def encode(raw):
    cmd = ["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "s16le", "-ar", str(rate),
           "-ac", "1", "-i", "pipe:0", "-ar", "44100", "-ac", "2", "-codec:a", "libmp3lame",
           "-b:a", "128k", "-reservoir", "0", "-write_xing", "0", "-id3v2_version", "0", "-f", "mp3", "pipe:1"]
    return subprocess.run(cmd, input=raw, stdout=subprocess.PIPE, check=True).stdout


def countdown(words):
    parts = []
    for word in words:
        samples = array("h", speech(word))
        voiced = [i for i, v in enumerate(samples) if abs(v) > 50]
        raw = samples[max(0, voiced[0] - rate // 100):voiced[-1] + rate // 40].tobytes()
        if len(raw) > rate * 2:
            args = ["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "s16le", "-ar", str(rate),
                    "-ac", "1", "-i", "pipe:0", "-af", f"atempo={len(raw)/(rate * 1.9):.4f}", "-f", "s16le", "pipe:1"]
            raw = subprocess.run(args, input=raw, stdout=subprocess.PIPE, check=True).stdout
        parts.append(raw[:rate * 2].ljust(rate * 2, b"\0"))
    return b"".join(parts)


def waiting_chime():
    """Gentle warm two-note chime followed by quiet pause, used if a browser takes > 4 s to start."""
    samples = array("h")
    notes = [(523.25, 0.18, 0.04), (659.25, 0.30, 0.0)]  # soft C5 -> E5 interval
    level = 0.12 * 32767
    for freq, dur, gap in notes:
        n = int(rate * dur)
        attack = max(1, int(rate * 0.015))
        for i in range(n):
            t = i / rate
            env = (0.5 - 0.5 * math.cos(math.pi * i / attack)) if i < attack else math.exp(-5.5 * (t - 0.015))
            # Fundamental + gentle 2nd harmonic for a warm marimba/bell timbre.
            val = math.sin(2 * math.pi * freq * t) * 0.85 + math.sin(4 * math.pi * freq * t) * 0.15
            samples.append(int(max(-32767, min(32767, level * env * val))))
        samples.extend([0] * int(rate * gap))
    # Pad with 3.0 s of silence so repeated chimes feel calm and unhurried (~3.5 s total).
    samples.extend([0] * int(rate * 3.0))
    return samples.tobytes()


if len(sys.argv) == 2:
    out = Path(sys.argv[1])
    out.mkdir(exist_ok=True, parents=True)
    for name, message in {
        "empty": "No title is selected. Please select something to listen to.",
        "busy": "This title is unavailable right now. Please choose something to listen to.",
        "seek": "The player could not jump to that time. Select the title to keep listening.",
        "rewind": "The player couldn't confirm the rewind. Select the title to continue listening.",
        "opening": "Opening your book.",
        "opening_music": "Opening your music.",
        "opening_stream": "Starting your stream.",
    }.items():
        (out / (name + ".mp3")).write_bytes(encode(speech(message)))
    words = "Ten Nine Eight Seven Six Five Four Three Two One".split()
    for name, raw in [
        ("ten", countdown(words)),
        ("three", countdown(["Starting in three", "Two", "One"])),
        ("quiet", bytes(rate * 2)),
        ("waiting", waiting_chime()),
    ]:
        (out / (name + ".mp3")).write_bytes(encode(raw))
else:
    text = sys.stdin.buffer.read(8192).decode("utf-8").strip()
    if text:
        sys.stdout.buffer.write(encode(speech(text)))
