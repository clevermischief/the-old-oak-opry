"""Check the Back 30 control track using a generated audiobook and two home addresses."""
import array
import math
from contextlib import contextmanager
from pathlib import Path
import subprocess
import tempfile
import threading
import time
import urllib.request
from urllib.parse import urlsplit

import check
import check_collection as shelf
from check_book_jump import PAGE
from check_catalog import HOST, PRESET
from check_collection import sync
from check_remote import clip, empty, listen, other_player


@contextmanager
def speaker(path):
    # Keep reading exactly this response, including while the official player seeks.
    with listen(path) as stream:
        assert stream.status == 200 and stream.headers["Content-Type"] == "audio/mpeg"
        tail = bytearray()
        stopping = threading.Event()

        def read():
            while not stopping.is_set():
                block = stream.read(1024)
                if not block:
                    return
                tail.extend(block)
                del tail[:-22000]

        thread = threading.Thread(target=read, daemon=True)
        thread.start()
        try:
            yield tail
        finally:
            stopping.set()
            thread.join(2)


def audible(tail):
    # Decode only the disposable fixture. The book is a 440 or 660 Hz test tone.
    decoded = subprocess.check_output(["ffmpeg", "-v", "quiet", "-f", "mp3", "-i", "pipe:0",
                                       "-f", "s16le", "-ac", "1", "-ar", "8000", "pipe:1"], input=bytes(tail))
    samples = array.array("h", decoded)[-2400:]
    assert len(samples) == 2400
    def tone_strength(hz):
        step = math.tau * hz / 8000
        real = sum(v * math.cos(i * step) for i, v in enumerate(samples))
        imaginary = sum(v * math.sin(i * step) for i, v in enumerate(samples))
        return abs(real) + abs(imaginary)

    assert max(tone_strength(440), tone_strength(660)) > 120000, "The Back response did not carry the book tone"


def position(state):
    return state["timing"]["position_seconds"]


def playing_at(book, low, high):
    deadline = time.monotonic() + 20
    path = "/api/collection/" + book["id"] + "/player"
    while time.monotonic() < deadline:
        state = check.api(path)
        if state.get("playing") and low <= position(state) <= high:
            return position(state)
        time.sleep(0.16)
    raise AssertionError(f"Expected playback at {low}..{high}, saw {state.get('timing')}")


def after_leaving(book):
    check.await_root(lambda r: r["state"] == "paused", "Departure did not pause the recording")
    return position(shelf.paused_book(book))


def exercise(book, back, resume):
    title = urlsplit(book["address"]).path
    seek = "/api/collection/" + book["id"] + "/seek"
    req = urllib.request.Request(check.BASE + back, method="HEAD")
    with urllib.request.urlopen(req, timeout=3) as head:
        assert head.status == 200 and "Content-Length" not in head.headers
    empty(back)
    with speaker(title):
        playing_at(book, 85, 92)
    after_leaving(book)
    assert check.api(seek, {"book": 85})["confirmed"]
    with listen(back) as peek:
        assert peek.read(400) == clip("three")[:400]
    time.sleep(3.3)
    assert position(shelf.paused_book(book)) == 85
    other_player(back)

    with speaker(back) as audio, speaker(back):
        playing_at(book, 55, 58)
        time.sleep(1.8)
        audible(audio)
        playing_at(book, 56, 64)
    saved = after_leaving(book)
    with speaker(back):
        playing_at(book, saved, saved + 4)
    saved = after_leaving(book)
    with speaker(resume):
        playing_at(book, saved, saved + 4)
    saved = after_leaving(book)
    target = max(0, saved - 30)
    with speaker(back):
        playing_at(book, target, target + 3)
    after_leaving(book)

    with speaker(title):
        check.await_root(lambda r: r["state"] == "playing", "Direct title did not resume")
        assert check.api(seek, {"book": 7})["confirmed"]
        with speaker(back):
            playing_at(book, 0, 2)
    after_leaving(book)
    # A parent can replace the listening tab while the speaker remains inside its window.
    with speaker(title):
        check.await_root(lambda r: r["state"] == "playing", "Direct title did not rearm")
    after_leaving(book)
    # The title has its own tab. That tab leaves the listening page, so the next listener opens it anew.
    check.gesture("open", session=check.lane_of(book["id"]), address=HOST + "/cards")
    with speaker(back):
        playing_at(book, 55, 58)
    after_leaving(book)
    print("GET Back passed: short probe, two IPs, cross-chapter and cross-file rewind, same-response audio, overlapping retries, pause/resume, rearming, zero and reopening.")


def run():
    catalog = check.api("/api/collection")
    assert catalog.get("back_30_url"), "The Back 30 GET address is missing"
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shelf.setup(folder)
        shelf.inventory(folder, True, False)
        (folder / "audio.wav").rename(folder / "tone.wav")
        shelf.write(folder, "listen/North/780", PAGE)
        with check.local_page("opry-library-fixture", folder, clean_routes=True):
            routes = {**PRESET["catalog"], "checkout_includes_recording": True}
            check.api("/api/library", {**PRESET, "catalog": routes}, "PUT")
            check.await_root(lambda r: r["connected"] and r["enabled"], "Fixture browser did not connect")
            sync()
            exercise(shelf.book(), urlsplit(catalog["back_30_url"]).path, urlsplit(catalog["remote_url"]).path)


if __name__ == "__main__":
    run()
