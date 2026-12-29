"""Exercise the disposable local Compose stack with its generated signal only."""
import array
from contextlib import contextmanager
import json
import math
import os
import shutil
import subprocess
import threading
import time
import urllib.error
import urllib.request

BASE = os.environ.get("OPRY_CHECK_BASE", "http://127.0.0.1:57460")
ROOT = "browser-trial"
# The display-driven agent shows what is on its screen: no whole-page still, and a page no narrower than a real window.
DESK = os.environ.get("OPRY_CHECK_DRIVER", "desk") == "desk"


@contextmanager
def local_page(name, folder, clean_routes=False):
    network = os.environ.get("OPRY_CHECK_NETWORK", "opry-browser-check_default")
    server = ["python", "-m", "http.server", "8080"]
    if clean_routes:
        server = ["python", "-c", "from http.server import SimpleHTTPRequestHandler, test\n"
                  "class H(SimpleHTTPRequestHandler):\n"
                  " def end_headers(self):\n"
                  "  self.send_header('Cache-Control','no-store')\n"
                  "  super().end_headers()\n"
                  "H.extensions_map[''] = 'text/html'\ntest(HandlerClass=H,port=8080)"]
    # Checks on stacks of their own can run side by side: the site keeps its name inside its own network.
    container = name + os.environ.get("OPRY_CHECK_SUFFIX", "")
    subprocess.run(["docker", "run", "--rm", "-d", "--name", container, "--network", network, "--network-alias", name,
                    "--mount", f"type=bind,source={folder},target=/fixture,readonly", "-w", "/fixture",
                    "python:3.13-slim", *server], check=True, stdout=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            check = subprocess.run(["docker", "exec", container, "python", "-c",
                                    "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8080/',timeout=1).close()"],
                                   capture_output=True)
            if check.returncode == 0:
                break
            time.sleep(.15)
        else:
            raise RuntimeError("local fixture did not start")
        yield
    finally:
        subprocess.run(["docker", "stop", container], check=True, stdout=subprocess.DEVNULL)


def api(path, body=None, method=None, patience=40):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(BASE + path, data, {"Content-Type": "application/json"}, method=method)
    with urllib.request.urlopen(req, timeout=patience) as response:
        return json.loads(response.read() or b"null")


def sync(source, patience=240, watch=lambda: None):
    """Start reading a library and follow it to its end, as the phone does. `watch` is called at each look."""
    state = api(source + "/sync", {})
    until = time.monotonic() + patience
    while state["running"]:
        assert time.monotonic() < until, state
        watch()
        time.sleep(1)
        state = api(source + "/sync")
    return state


def roots():
    return api("/api/v1/roots")["roots"]


_lane = None


def source():
    # A title plays in whichever lane of the browser it was given. Watch the lane that
    # played last, so that "playing" means the title just asked for and "paused" the one just left.
    global _lane
    browsers = [r for r in roots() if r["kind"] == "browser"]
    playing = [r for r in browsers if r["state"] == "playing"]
    if playing:
        _lane = playing[0]["id"]
    return next(r for r in browsers if r["id"] == (_lane or ROOT))


def await_root(predicate, label):
    until = time.monotonic() + 12
    while time.monotonic() < until:
        if predicate(source()):
            return
        time.sleep(.15)
    raise RuntimeError(label)


def gesture(action, session=None, **args):
    return api("/api/browser" + ("?session=" + session if session else ""), {"action": action, **args})


def open_for(title_id, address):
    # Open a page where a title plays: in the tab it holds, or in the first tab while it holds none.
    lane = next((s["id"] for s in api("/api/browser/sessions") if s["title_id"] == title_id), ROOT)
    gesture("open", session=lane, address=address)
    return lane


def lane_of(title_id):
    # The lane of the browser whose tab a title has.
    return next(s["id"] for s in api("/api/browser/sessions") if s["title_id"] == title_id)


# Stay clear of the waiting chime (523 and 659 Hz) and the spoken opening cues.
CATALOG_NOTES = (1280, 1460)


def catalog_tones(samples):
    # Project onto both notes. A mixed output fails even when one tone dominates.
    def amplitude(hz):
        period = 2 * math.pi * hz / 8000
        real = sum(v * math.cos(period * i) for i, v in enumerate(samples))
        imag = sum(v * math.sin(period * i) for i, v in enumerate(samples))
        return 2 * math.hypot(real, imag) / len(samples)
    return {hz for hz in CATALOG_NOTES if amplitude(hz) > 350}


def catalog_audio(path, seconds):
    return frequencies(path, seconds, catalog_tones)


def frequencies(path, seconds=6, measure=None):
    # One reader feeds the decoder. Only a quarter-second of decoded samples is examined at a time.
    with urllib.request.urlopen(BASE + path, timeout=10) as stream:
        decoder = subprocess.Popen(
            ["ffmpeg", "-v", "error", "-probesize", "4096", "-analyzeduration", "0", "-f", "mp3", "-i", "pipe:0",
             "-t", str(seconds), "-ar", "8000", "-ac", "1", "-f", "s16le", "pipe:1"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)

        def feed():
            try:
                while chunk := stream.read(2048):
                    decoder.stdin.write(chunk)
                    decoder.stdin.flush()
            except (OSError, ValueError):
                pass
            finally:
                try:
                    decoder.stdin.close()
                except OSError:
                    pass

        thread = threading.Thread(target=feed, daemon=True)
        thread.start()
        found = set()
        quiet = 0
        blocks = 0
        try:
            while block := decoder.stdout.read(4000):
                blocks += 1
                samples = array.array("h", block)
                if max(samples) < 100:
                    quiet += 1
                    continue
                if measure is not None:
                    found.update(measure(samples))
                    continue
                # A block can start partway through silence. Count cycles over its audible span.
                first = next(i for i, v in enumerate(samples) if abs(v) >= 100)
                last = len(samples) - next(i for i, v in enumerate(reversed(samples)) if abs(v) >= 100)
                if last-first < 500:
                    continue
                tone = samples[first:last]
                hz = 8000 * sum(a <= 0 < b for a, b in zip(tone, tone[1:])) / len(tone)
                found.update(note for note in (440, 660) if abs(hz - note) < 12)
            if decoder.wait(timeout=5):
                raise RuntimeError("MP3 decoding failed")
        finally:
            if decoder.poll() is None:
                decoder.kill()
            decoder.wait()
            decoder.stdout.close()
            thread.join(timeout=2)
        assert blocks >= seconds * 4 - 1, f"branch ended early: {blocks/4} of {seconds} s"
        return found, quiet


def check_fields():
    def picture():
        return gesture("picture", width=390, height=550, live=True)

    def focus(shot, password):
        field = next(f for f in shot["fields"] if f["password"] == password)
        result = gesture("focus", frame=shot["frame"], field=field["id"],
                         x=field["x"] + field["width"]/2, y=field["y"] + field["height"]/2)
        assert result["password"] == password
        return result["edit"]

    first = focus(picture(), False)
    gesture("text", text="trial", edit=first)
    second = focus(picture(), True)
    for _ in range(3):
        picture()
        gesture("text", text="x", edit=second)
    gesture("key", key="Backspace", edit=second)
    for stale in (first, second):
        if stale == second:
            gesture("fixture")
        try:
            gesture("text", text="discard", edit=stale)
        except urllib.error.HTTPError as error:
            assert error.code == 409
        else:
            raise AssertionError("stale typing reached the browser")


def run():
    if not shutil.which("ffmpeg"):
        raise RuntimeError("FFmpeg is required for the browser check")
    if not any(r["id"] == ROOT for r in roots()):
        api("/api/v1/roots", {"id": ROOT, "name": "Browser trial", "kind": "browser"})
    await_root(lambda r: r["connected"], "browser did not connect")
    branch = api(f"/api/v1/roots/{ROOT}/branches", {"label": "Local sound check"})
    path = branch["address"]
    assert path.startswith("/s/"), "only run this against the disposable local stack"
    try:
        for address in (path, path + "/1.mp3"):
            with urllib.request.urlopen(urllib.request.Request(BASE + address, method="HEAD")) as response:
                assert response.status == 200 and "Content-Length" not in response.headers
        gesture("fixture")
        time.sleep(.25)
        still = gesture("picture", width=390, height=550, live=False)
        assert (DESK or still["height"] > 550) and still["image"].startswith("/9j/")
        live = gesture("picture", width=390, height=550, live=True)
        assert live["image"].startswith("/9j/")
        if DESK:
            assert live["width"] >= 500 and abs(live["height"] / live["width"] - 550 / 390) < 0.02, live["width"]
        else:
            assert live["height"] == 550
        check_fields()
        gesture("fixture")
        time.sleep(.25)
        gesture("key", key="Tab")
        gesture("key", key="Enter")
        await_root(lambda r: r["state"] == "playing", "fixture failed to play")
        api(f"/api/v1/roots/{ROOT}/command", {"cmd": "pause"})
        await_root(lambda r: r["state"] == "paused", "media pause failed")
        notes, quiet = frequencies(path)
        assert notes == {440, 660} and quiet >= 4, (notes, quiet)
        await_root(lambda r: r["state"] == "paused", "last listener leaving did not pause the browser")
        print("Passed: HEAD on both addresses, whole-page still, live viewport, media state, silence, both notes, listener-driven resume and pause.")
    finally:
        api("/api/v1/branches/" + branch["id"], method="DELETE")


if __name__ == "__main__":
    run()
