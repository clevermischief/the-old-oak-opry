"""Puts a software speaker through the sound check and a speaker's own stream, against a
real trunk and the real encoder. No household sound is involved: only the check's own excerpt
and the built-in tone.

    python scripts/check_formats.py
        starts target/debug/opry on this machine (run `cargo build` first)
    python scripts/check_formats.py http://127.0.0.1:17560 opry-formats-check
        uses a trunk that is already running, such as a container made from the image, and reads
        that container's log

It needs `ffmpeg` and `node` on the path. It takes about five minutes: every step plays in real
time. Use it only on a trunk with nothing a household keeps: it adds a tone source and gives the
calling machine a format of its own.
"""
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CONTAINER = sys.argv[2] if len(sys.argv) > 2 else None
FRONT, SAID = (sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:17460"), "desk-speaker/1"
WORK = tempfile.mkdtemp(prefix="opry-formats-")
MUSIC = open(os.path.join(REPO, "sound", "check.pcm"), "rb").read()
PER_SECOND = 176_400  # bytes of raw sound
PLAY = 38  # seconds a speaker stays on one step: the excerpt, both signals and both sentences
failures = []


def note(ok, words):
    print(("ok   " if ok else "FAIL ") + words, flush=True)
    if not ok:
        failures.append(words)


def call(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(FRONT + path, data=data, method=method, headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            raw = response.read()
            return response.status, (json.loads(raw) if raw else None)
    except urllib.error.HTTPError as error:
        return error.code, None


def head(path, said=SAID):
    request = urllib.request.Request(FRONT + path, method="HEAD", headers={"User-Agent": said})
    with urllib.request.urlopen(request, timeout=10) as response:
        return response.headers.get("Content-Type"), response.headers.get("Content-Length")


def listen(path, seconds, said=SAID, during=None):
    """Plays an address as a speaker would for `seconds`, and returns its type and its bytes."""
    request = urllib.request.Request(FRONT + path, headers={"User-Agent": said})
    got, started, done = bytearray(), time.time(), False
    with urllib.request.urlopen(request, timeout=15) as response:
        kind = response.headers.get("Content-Type")
        while time.time() - started < seconds:
            got += response.read1(65536)
            if during and not done and time.time() - started > 4:
                during()
                done = True
    return kind, bytes(got)


def decoded(stream, name):
    """Turns a stream back into raw sound with the encoder program, as a speaker's decoder would."""
    path = os.path.join(WORK, name)
    with open(path, "wb") as file:
        file.write(stream)
    command = ["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-i", path, "-f", "s16le", "-ar", "44100", "-ac", "2", "pipe:1"]
    raw = subprocess.run(command, capture_output=True, check=False).stdout
    with open(path + ".pcm", "wb") as file:
        file.write(raw)
    return raw, path + ".pcm"


def heard_by_phone(pcm_path, wanted):
    """Asks the page's listening code which step it hears in a stretch of raw sound."""
    command = ["node", os.path.join(REPO, "scripts", "check_hearing.mjs"), f"{wanted}={pcm_path}"]
    ran = subprocess.run(command, capture_output=True, text=True, check=False)
    last = [line for line in ran.stdout.splitlines() if os.path.basename(pcm_path) in line]
    return ran.returncode == 0, (last[0].strip() if last else ran.stdout[-300:] + ran.stderr[-300:])


def loudest(raw, start, end):
    """The largest sample between two times, in seconds."""
    part = raw[int(start * PER_SECOND) // 4 * 4 : int(end * PER_SECOND) // 4 * 4]
    return max((abs(int.from_bytes(part[i : i + 2], "little", signed=True)) for i in range(0, len(part), 2)), default=0)


def start_trunk():
    env = dict(os.environ, OPRY_DATA_DIR=os.path.join(WORK, "data"), OPRY_FRONT_ADDR="127.0.0.1:17460", OPRY_API_ADDR="127.0.0.1:17461")
    env.update(OPRY_ROOTS_ADDR="127.0.0.1:17462", OPRY_PUBLIC_URL=FRONT, OPRY_ACTIVITY_DAYS="0")
    log = open(os.path.join(WORK, "trunk.log"), "w", encoding="utf-8")
    return subprocess.Popen([os.path.join(REPO, "target", "debug", "opry"), "trunk"], env=env, stderr=log)


def the_check():
    """Every step of the check in turn. Returns the address Opry knows this machine by."""
    status, view = call("GET", "/api/v1/soundcheck")
    check = view["address"][len(FRONT) :]
    listed = [f["id"] for f in view["formats"]] == ["flac", "wav", "mp3_high", "mp3"]
    note(status == 200 and check.endswith("/check.mp3") and listed, "the page's call lists the four formats and the check address")
    steps = [("flac", "audio/flac", b"fLaC"), ("wav", "audio/wav", b"RIFF"), ("mp3_high", "audio/mpeg", b"\xff\xfb\xe0"), ("mp3", "audio/mpeg", b"\xff\xfb\x90")]
    me = None
    for number, (step, kind, magic) in enumerate(steps):
        lossless, last, name = step in ("flac", "wav"), number == len(steps) - 1, f"step {number + 1}"
        looked = head(check)
        note(looked == (kind, None), f"{name}: HEAD says {looked[0]} and gives no length")
        tell = None
        if last:
            tell = lambda: note(call("POST", "/api/v1/soundcheck/heard", {"format": step})[0] == 200, "the phone's report of the last step is taken while it plays")
        got_kind, stream = listen(check, PLAY, during=tell)
        starts = stream[:4] == magic if lossless else stream[:2] == magic[:2] and stream[2] & 0xF0 == magic[2]
        note(got_kind == kind and starts, f"{name}: GET sends {got_kind}, starting {stream[:4].hex()} ({len(stream) * 8 // (PLAY * 1000)} kbit/s)")
        raw, pcm_path = decoded(stream, f"step-{step}.{'mp3' if step.startswith('mp3') else step}")
        if lossless:
            at = raw.find(MUSIC[:400_000])
            whole = at >= 0 and raw[at : at + len(MUSIC)] == MUSIC
            note(whole, f"{name}: the excerpt comes out sample for sample" + (f" ({at / PER_SECOND:.2f} s in)" if at >= 0 else ""))
            if at >= 0:
                began, ended = at / PER_SECOND, (at + len(MUSIC)) / PER_SECOND
                before = "yes" if began > 2.5 and loudest(raw, 1.9, began - 0.1) > 500 else "no"
                after = "yes" if loudest(raw, ended + 1.4, ended + 6) > 500 else "no"
                print(f"     a sentence before the music: {before}; a sentence after the second signal: {after}")
        ok, line = heard_by_phone(pcm_path, step)
        note(ok, f"{name}: the listening code hears this step's signal and no other: {line}")
        status, view = call("GET", "/api/v1/soundcheck")
        me, stage = view["checks"][0]["addr"], view["checks"][0]["stage"]
        if last:
            kept = view["speakers"]
            note(stage == "passed" and kept and kept[0]["format"] == "mp3" and kept[0]["proof"] == "heard", f"the last step was kept as heard: {kept}")
        else:
            note(stage == "unanswered", f"{name}: after the whole excerpt the check waits for an answer ({stage})")
            status, view = call("POST", f"/api/v1/soundcheck/speakers/{me}/answer", {"heard": False})
            note(status == 200 and view["checks"][0]["format"] == steps[number + 1][0], f"'I heard nothing' moves on to {steps[number + 1][0]}")
    return me


def its_own_stream(me):
    """A speaker with a format of its own, on an ordinary address: the built-in tone."""
    _, root = call("POST", "/api/v1/roots", {"name": "Test tone", "kind": "tone"})
    _, branch = call("POST", f"/api/v1/roots/{root['id']}/branches", {"label": "desk"})
    address = branch["address"][len(FRONT) :]
    for chosen, kind, magic in [("flac", "audio/flac", b"fLaC"), ("wav", "audio/wav", b"RIFF"), ("mp3_high", "audio/mpeg", b"\xff\xfb")]:
        status, _ = call("PUT", f"/api/v1/speakers/{me}", {"format": chosen})
        note(status == 200 and head(address) == (kind, None), f"chosen by hand: HEAD on an address now says {kind}")
        note(head(address, "another-device/2")[0] == "audio/mpeg", "a caller that names itself otherwise still gets audio/mpeg")
        got_kind, stream = listen(address, 8)
        raw, _ = decoded(stream, f"tone-{chosen}.bin")
        seconds = len(raw) / PER_SECOND
        loud = loudest(raw, seconds / 2, seconds)
        carried = got_kind == kind and stream.startswith(magic) and loud > 1000
        note(carried, f"its own {chosen} stream carries the tone once it has stayed three seconds (peak {loud}, {len(stream) * 8 // 8000} kbit/s)")
    got_kind, stream = listen(address, 5, said="another-device/2")
    note(got_kind == "audio/mpeg" and stream[:2] == b"\xff\xfb" and stream[2] & 0xF0 == 0x90, "the shared stream is still MP3 at 128 kbit/s")


def run():
    trunk = None if len(sys.argv) > 1 else start_trunk()
    try:
        for _ in range(50):
            try:
                if call("GET", "/api/v1/info")[0] == 200:
                    break
            except OSError:
                time.sleep(0.2)
        its_own_stream(the_check())
    finally:
        if trunk:
            trunk.kill()
            trunk.wait()
    if CONTAINER:
        logged = subprocess.run(["docker", "logs", CONTAINER], capture_output=True, text=True, check=False)
        log = logged.stdout + logged.stderr
    elif trunk:
        with open(os.path.join(WORK, "trunk.log"), encoding="utf-8") as file:
            log = file.read()
    else:
        log = ""
    if log:
        note("check.mp3" not in log and "desk-speaker" not in log, "the log holds no stream path and nothing a speaker called itself")
        note("Error muxing a packet" not in log, "closing a speaker stream causes no FFmpeg muxer error")
        print("the log's lines about the check and the encoder:")
        print("\n".join(line for line in log.splitlines() if "sound check" in line or "format" in line or "encoder" in line)[:2500])
    print(f"what the speaker was sent is in {WORK}")
    print("ALL OK" if not failures else f"{len(failures)} FAILED")
    sys.exit(1 if failures else 0)


run()
