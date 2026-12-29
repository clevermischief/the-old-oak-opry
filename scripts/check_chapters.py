"""Check directly played books on a disposable trunk and a stand-in library server.

A connected app asks for a book's chapter addresses and reads what is playing. Software
speakers play the addresses:

- a title's own sound starts at once, with no words from Opry and no wait;
- a caller that leaves before it has stayed leaves nothing: no session at the library
  server, no moved bookmark, no listening session;
- a chapter address starts its chapter, and asking again carries on;
- the book plays on through a chapter's end, and the report shows the sound in a later
  chapter than the address it is heard on;
- a speaker moved to the next chapter's address carries on at once, a little way back.

Needs `cargo build` and `ffmpeg`. About a minute, in real time.
"""
import array
import contextlib
import io
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[1]
RATE = 44100
CHAPTER = 8  # seconds
TITLES = ["Opening", "The Quarry", "The Palace"]
DURATION = CHAPTER * len(TITLES)
CHAPTERS = [{"id": i, "title": t, "start": i * CHAPTER, "end": (i + 1) * CHAPTER} for i, t in enumerate(TITLES)]
STEP_BACK = 2.0  # src/direct/session.rs


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def recording():
    """Each chapter a tone of its own pitch: 300 Hz, 600 Hz, 900 Hz."""
    frames = bytearray()
    for i in range(DURATION * RATE):
        pitch = 300 * (1 + i // (CHAPTER * RATE))
        frames += (6000 if (i * 2 * pitch // RATE) % 2 else -6000).to_bytes(2, "little", signed=True)
    file = io.BytesIO()
    with wave.open(file, "wb") as w:
        w.setparams((1, 2, RATE, 0, "NONE", "NONE"))
        w.writeframes(bytes(frames))
    return file.getvalue()


def chapter_heard(mp3):
    """Which chapter's tone a piece of the stream holds, from the pitch of its last half second."""
    out = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-ar", str(RATE), "-ac", "1", "-f", "s16le", "pipe:1"],
                         input=mp3, capture_output=True, check=True)
    samples = array.array("h")
    samples.frombytes(out.stdout[:len(out.stdout) // 2 * 2])
    block = samples[-RATE // 2:]
    crossings = sum(a < 0 <= b for a, b in zip(block, block[1:]))
    return round(crossings * 2 / 300)


class Library(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        media = {"duration": DURATION, "chapters": CHAPTERS, "metadata": {"description": "A test."},
                 "tracks": [{"index": 1, "startOffset": 0, "duration": DURATION, "contentUrl": "/books/s/media", "mimeType": "audio/wav"}]}
        if self.headers["Authorization"] != "Bearer reader":
            self.send_error(403)
        elif self.path == "/books/api/me":
            self.reply({"id": "reader", "username": "reader"})
        elif self.path == "/books/api/me/progress/item":
            self.reply({"currentTime": self.server.position, "isFinished": False})
        elif self.path in ("/books/api/items/item", "/books/api/items/item?expanded=1"):
            self.reply({"media": media})
        elif self.path == "/books/api/libraries":
            self.reply({"libraries": [{"id": "lib", "mediaType": "book"}]})
        elif self.path.startswith("/books/api/libraries/lib/items?"):
            self.reply({"total": 1, "results": [{"id": "item", "media": {"metadata": {"title": "Test book"}, "duration": DURATION}}]})
        elif self.path == "/books/s/media":
            media = self.server.media
            start = int(self.headers.get("Range", "bytes=0-").split("=")[1].split("-")[0])
            self.send_response(206 if "Range" in self.headers else 200)
            self.send_header("Content-Length", str(len(media) - start))
            self.send_header("Accept-Ranges", "bytes")
            if "Range" in self.headers:
                self.send_header("Content-Range", f"bytes {start}-{len(media)-1}/{len(media)}")
            self.end_headers()
            with contextlib.suppress(ConnectionError):
                self.wfile.write(media[start:])
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.events.append((self.path, body))
        if self.path.endswith("/item/play"):
            self.reply({"id": "sess", "duration": DURATION, "currentTime": self.server.position, "chapters": CHAPTERS,
                        "audioTracks": [{"contentUrl": "/books/s/media", "startOffset": 0, "duration": DURATION}]})
        else:
            if "currentTime" in body:
                self.server.position = body["currentTime"]
            self.reply({})


class Speaker:
    """A software speaker reading an address until told to hang up."""

    def __init__(self, open_url, url, name):
        self.asked = time.monotonic()
        self.connection = open_url(url, name)
        self.stop = threading.Event()
        self.data = bytearray()
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()

    def read(self):
        with contextlib.suppress(OSError):
            while not self.stop.is_set():
                piece = self.connection.read1(4096)
                if not piece:
                    return
                self.data += piece

    def got(self, size, seconds):
        """Waits for that much of the stream and says how long it took from asking."""
        until = self.asked + seconds
        while len(self.data) < size:
            assert time.monotonic() < until, f"only {len(self.data)} bytes of sound in {seconds} s"
            time.sleep(.02)
        return time.monotonic() - self.asked

    def hang_up(self):
        self.stop.set()
        self.thread.join(timeout=5)
        self.connection.close()


def run(work, library):
    front = f"http://127.0.0.1:{port()}"
    private = f"http://127.0.0.1:{port()}"
    env = dict(os.environ, OPRY_DATA_DIR=work, OPRY_FRONT_ADDR=front[7:], OPRY_API_ADDR=private[7:],
               OPRY_ROOTS_ADDR=f"127.0.0.1:{port()}", OPRY_PUBLIC_URL=front, OPRY_LOG_LEVEL="debug")
    exe = ROOT / "target/debug" / ("opry.exe" if os.name == "nt" else "opry")
    log = tempfile.TemporaryFile()
    proc = subprocess.Popen([exe, "trunk"], env=env, stdout=subprocess.DEVNULL, stderr=log)
    app_key = ""

    def call(path, data=None, method=None, base=front):
        headers = {"Content-Type": "application/json"}
        if base == private:
            headers["Authorization"] = "Bearer " + app_key
        req = urllib.request.Request(base + path, method=method, data=json.dumps(data).encode() if data is not None else None, headers=headers)
        with urllib.request.urlopen(req, timeout=30) as reply:
            return json.load(reply)

    def open_url(url, name, method=None):
        return urllib.request.urlopen(urllib.request.Request(url, method=method, headers={"User-Agent": name}), timeout=30)

    def session():
        live = call("/api/direct/sessions")
        return live[0] if live else None

    def wait(test, seconds, why):
        until = time.monotonic() + seconds
        while time.monotonic() < until:
            now = session()
            if now and test(now["position"]):
                return now["position"]
            time.sleep(.05)
        raise AssertionError(why)

    def quiet(seconds, why):
        """Waits for the listener's session to close, as it does a moment after the last speaker leaves."""
        until = time.monotonic() + seconds
        while session():
            assert time.monotonic() < until, why
            time.sleep(.1)

    def playing():
        return call("/apps/v1/sessions", base=private)["sessions"]

    try:
        for _ in range(100):
            with contextlib.suppress(OSError):
                call("/api/direct")
                break
            time.sleep(.1)
        data = {"key": "reader", "server": f"http://127.0.0.1:{library.server_port}/books"}
        data.update(call("/api/direct/verify", data))
        account = call("/api/direct/accounts", data)["id"]
        call(f"/api/direct/accounts/{account}/sync", {})
        added = call("/api/v1/apps", {"label": "Preset manager"}, "POST")
        app_key, app = added["key"], added["app"]["id"]

        # The catalog: the layout is offered, and one address for each chapter is given and kept.
        assert "per-part" in call("/apps/v1/connection", base=private)["profiles"][0]["features"]
        item, = call("/apps/v1/items", base=private)["items"]
        assert item["layouts"] == ["single", "per_part"], item["layouts"]
        streams = call(f"/apps/v1/items/{item['id']}/streams", {"listener": account, "layout": "per_part"}, "POST", private)["streams"]
        assert [(s["part"]["number"], s["part"]["title"]) for s in streams] == list(enumerate(TITLES, 1)), streams
        assert all(s["url"].endswith(f"/chapter-{s['part']['number']}.mp3") and s["listener"]["id"] == account for s in streams)
        again = call(f"/apps/v1/items/{item['id']}/streams", {"listener": account, "layout": "per_part"}, "POST", private)["streams"]
        assert [s["url"] for s in again] == [s["url"] for s in streams], "asking again gave other addresses"
        listed = [s["url"] for s in call("/apps/v1/streams", base=private)["streams"]]
        assert all(s["url"] in listed for s in streams), "the chapter addresses were not listed"
        url = {s["part"]["number"]: s["url"] for s in streams}
        stream_id = {s["part"]["number"]: s["id"] for s in streams}
        whole = url[1].rsplit("/", 1)[0]
        for wrong in ["chapter-0.mp3", "chapter-01.mp3", "chapter-x.mp3"]:
            with contextlib.suppress(urllib.error.HTTPError):
                open_url(f"{whole}/{wrong}", "desk-a", "HEAD").close()
                raise AssertionError(f"{wrong} answered")
        with open_url(url[2], "desk-a", "HEAD") as reply:
            assert reply.headers["Content-Type"] == "audio/mpeg" and "Content-Length" not in reply.headers

        # What is playing is a grant of its own: refused until a parent turns it on.
        with contextlib.suppress(urllib.error.HTTPError):
            playing()
            raise AssertionError("sessions were read without the grant")
        assert call("/apps/v1/connection", base=private)["grants"] == ["catalog"]
        call(f"/api/v1/apps/{app}", {"label": "Preset manager", "sessions": True}, "PUT")
        connection = call("/apps/v1/connection", base=private)
        assert connection["grants"] == ["catalog", "sessions"] and connection["profiles"][1]["id"] == "playback-sessions", connection
        assert playing() == []

        # A check: every chapter address is fetched for a moment. Each gets the title's sound at
        # once, and nothing is left behind: the bookmark is where it was and no session was opened.
        library.position = 1
        waits = []
        for number in url:
            check = Speaker(open_url, url[number], "checker")
            waits.append(check.got(4096, 3))
            check.hang_up()
        assert max(waits) < 2.5, f"a check waited {max(waits):.1f} s for sound"
        time.sleep(.5)
        assert not library.events, f"a check reached the library server: {library.events}"
        assert library.position == 1 and session() is None and playing() == [], "a check left something behind"
        assert "checker" not in json.dumps(call("/api/v1/speakers")), "a check was listed as a speaker"

        # Chapter 2's address plays chapter 2 from its first moment: no spoken count, no wait.
        a = Speaker(open_url, url[2], "desk-a")
        took = a.got(24000, 4)
        assert took < 3, f"the first second and a half of sound took {took:.1f} s"
        assert chapter_heard(bytes(a.data)) == 2, "the first sound was not chapter 2"
        assert not library.events and session() is None, "a caller that has not stayed was kept"
        # Staying three seconds makes it a listener: a session opens at the library server.
        start = wait(lambda p: p >= CHAPTER, 5, "a listener's session did not appear")
        assert CHAPTER + 2.5 < start < CHAPTER + 5, start
        time.sleep(.5)
        assert [path for path, _ in library.events if path.endswith("/play")] == ["/books/api/items/item/play"], library.events
        now, = playing()
        assert now["stream_ids"] == [stream_id[2]] and now["part"] == {"number": 2, "title": TITLES[1]} and now["listener"]["id"] == account, now
        assert now["state"] == "playing" and [c["scope"] for c in now["clocks"]] == ["part", "item"] and now["clocks"][1]["duration_ms"] == DURATION * 1000, now
        a.hang_up()

        # The same address again carries on from where it was, with no jump back.
        held = session()["position"]
        a = Speaker(open_url, url[2], "desk-a")
        a.got(8000, 2)
        assert session()["position"] >= held - .2, "asking for the same chapter again went back"
        a.hang_up()

        # The same speaker moved on to chapter 3, a few seconds later, after the session has
        # closed: it is still a listener at once, with no three seconds on trial.
        quiet(8, "the session did not close after its speaker left")
        a = Speaker(open_url, url[3], "desk-a")
        wait(lambda p: p >= 2 * CHAPTER, 2.5, "a speaker moving within its book was not a listener at once")
        assert a.got(12000, 2.5) < 2.5 and chapter_heard(bytes(a.data)) == 3
        wait(lambda p: p >= 2 * CHAPTER + 1.5, 4, "chapter 3 did not play on")
        a.hang_up()

        # Another speaker arriving inside chapter 3 joins it: the book is never sent back to
        # the chapter's start, when it arrives or when it has stayed.
        held = session()["position"]
        b = Speaker(open_url, url[3], "desk-b")
        lowest, until = held, time.monotonic() + 4.5
        while time.monotonic() < until:
            lowest = min(lowest, (session() or {"position": held})["position"])
            time.sleep(.05)
        assert lowest > held - .2, f"a speaker inside its chapter was sent back from {held:.1f} s to {lowest:.1f} s"
        assert session()["position"] > held + .5, "a speaker inside its chapter did not play on"
        b.hang_up()
        quiet(8, "the session did not close after its last speaker left")
        assert library.position > 2 * CHAPTER, "the listener's place was not saved"

        # Chapter 1 plays on through its end into chapter 2 on the same address, and the
        # report says so: the sound is in part 2, heard on part 1's address.
        c = Speaker(open_url, url[1], "desk-c")
        c.got(8000, 3)
        assert chapter_heard(bytes(c.data)) == 1
        wait(lambda p: p >= CHAPTER + 1, CHAPTER + 4, "chapter 1 did not play on into chapter 2")
        now, = playing()
        assert now["part"]["number"] == 2 and now["stream_ids"] == [stream_id[1]], now
        assert now["clocks"][0]["position_ms"] < 4000 and now["clocks"][0]["duration_ms"] == CHAPTER * 1000, now
        # The caller moves the speaker to chapter 2's address: the book carries on at once, a
        # little way back, so what the speaker had not yet played is heard.
        c.hang_up()
        held = session()["position"]
        c = Speaker(open_url, url[2], "desk-c")
        c.got(4000, 2)
        back = session()["position"]
        assert held - STEP_BACK - .3 < back < held - STEP_BACK + 1, f"the book was at {held:.1f} s and carried on from about {back:.1f} s"
        wait(lambda p: p >= held, 4, "chapter 2 did not carry on")
        now, = playing()
        assert now["stream_ids"] == [stream_id[2]] and now["part"]["number"] == 2, now

        # A short check by another device moves nothing, and is not among the addresses heard.
        check = Speaker(open_url, url[1], "checker")
        check.got(2048, 2)
        check.hang_up()
        time.sleep(3.5)
        assert session()["position"] > CHAPTER, "a short check moved the book"
        assert playing()[0]["stream_ids"] == [stream_id[2]]
        c.hang_up()

        log.seek(0)
        lines = log.read().decode()
        for private_text in ["reader", "Test book", "Preset manager", "/s/", app_key, *TITLES, *url.values()]:
            assert private_text not in lines, f"private data reached the log: {private_text}"
        print(f"First sound after {min(waits):.2f} to {max(waits):.2f} s.")
        print("Passed: sound at once, a check that leaves nothing, a stay that opens the library session, chapter start, the same"
              " address carrying on, moving at once, the report's part and addresses, play-through, the step back, and private logs.")
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        log.close()


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Library) as server, tempfile.TemporaryDirectory() as work:
        server.events, server.media, server.position = [], recording(), 0
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run(work, server)
        finally:
            server.shutdown()
