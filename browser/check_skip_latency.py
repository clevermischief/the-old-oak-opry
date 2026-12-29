"""Time a Collection skip to the new tone rendered by a separate stock browser.

Run from the repository root with --help. Both browsers use the private HTTPS fixture.
Its same-origin relay forwards each read immediately unless the byte-boundary check
is holding the last byte of a block. The receiver measures its media element's output.

--receiver holdback finds how little sound the stock player can hold before it stalls. On one
WAV connection the relay swallows sound in steps, so the player holds that much less, and the
receiver times skips after each step, through six seconds of an uneven network and again later.
"""
import argparse
import array
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import wave
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

TITLE = Path("/tmp/skip-title")
RESULT = Path("/tmp/skip-result")
# Each gate ends one byte before, or exactly on, a Chromium media cache block.
GATES = {f"/gate/{cut}": (cut, threading.Event(), threading.Event())
         for block in (32768, 65536, 98304) for cut in (block - 1, block)}


# Sound the relay has been asked to swallow, and when it is to hold everything for a moment.
HELD_BACK = {"bytes": 0}
UNEVEN = {"hold": 0.0, "until": 0.0, "next": 0.0}
LOCK = threading.Lock()


class Fixture(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_chunk(self, data):
        self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
        self.wfile.flush()

    def relay(self, stream, gated):
        sent = 0
        if gated:
            for cut, ready, release in GATES.values():
                while sent < cut:
                    chunk = stream.read1(min(2048, cut - sent))
                    if not chunk:
                        raise EOFError("MP3 stream ended before the test boundary")
                    self.send_chunk(chunk)
                    sent += len(chunk)
                ready.set()
                if not release.wait(15):
                    raise TimeoutError("receiver did not release a test boundary")
        while chunk := stream.read1(2048):
            now = time.monotonic()
            if UNEVEN["until"] > now >= UNEVEN["next"]:
                time.sleep(UNEVEN["hold"])
                UNEVEN["next"] = now + 1.0
            with LOCK:
                cut = min(len(chunk), HELD_BACK["bytes"])
                HELD_BACK["bytes"] -= cut
            if chunk[cut:]:
                self.send_chunk(chunk[cut:])
        self.send_chunk(b"")

    def do_GET(self):
        if self.path in GATES:
            self.send_response(204 if GATES[self.path][1].is_set() else 202)
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
        elif self.path == "/ready":
            self.send_response(204 if TITLE.exists() else 202)
            self.end_headers()
        elif self.path == "/audio":
            title = json.loads(TITLE.read_text())
            request = Request("http://trunk:7460" + title["path"], headers={"User-Agent": "skip-check"})
            with urlopen(request, timeout=15) as stream:
                assert stream.headers["Content-Type"] == title["type"]
                self.protocol_version = "HTTP/1.1"
                self.send_response(200)
                self.send_header("Transfer-Encoding", "chunked")
                self.send_header("Content-Type", title["type"])
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                try:
                    self.relay(stream, title["receiver"] == "blocks")
                except (ConnectionResetError, BrokenPipeError):
                    pass
        else:
            super().do_GET()

    def do_POST(self):
        if self.path in GATES:
            GATES[self.path][2].set()
        elif self.path.startswith("/holdback/"):
            # Whole WAV sample frames, so what follows stays in step.
            with LOCK:
                HELD_BACK["bytes"] += int(self.path.rsplit("/", 1)[1]) * 176400 // 1000 // 4 * 4
        elif self.path.startswith("/uneven/"):
            hold, seconds = self.path.split("/")[2:4]
            UNEVEN.update(hold=int(hold) / 1000, until=time.monotonic() + int(seconds), next=0.0)
        elif self.path == "/result":
            result = self.rfile.read(int(self.headers["Content-Length"]))
            RESULT.with_suffix(".tmp").write_bytes(result)
            RESULT.with_suffix(".tmp").replace(RESULT)
        elif self.path in ("/next", "/previous"):
            title = json.loads(TITLE.read_text())
            request = Request("http://trunk:7460/api/collection/" + title["id"] + "/music-control",
                              json.dumps(self.path[1:]).encode(), {"Content-Type": "application/json"})
            with urlopen(request, timeout=10) as response:
                assert response.status == 200
        else:
            self.send_error(404)
            return
        self.send_response(204)
        self.end_headers()


def serve():
    import ssl

    os.chdir("/fixture/pages")
    Fixture.extensions_map[""] = "text/html"
    server = ThreadingHTTPServer(("0.0.0.0", 443), Fixture)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain("/fixture/cert.pem", "/fixture/key.pem")
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    server.serve_forever()


def listen():
    title = json.load(sys.stdin)
    trunk = "http://trunk:7460"
    if title["format"] != "mp3":
        # A caller is a speaker only once it has stayed. This one stays on the remote address with nothing selected, so no title plays.
        with urlopen(trunk + "/api/collection", timeout=5) as response:
            remote = urlsplit(json.load(response)["remote_url"]).path
        with urlopen(Request(trunk + remote, headers={"User-Agent": "skip-check"}), timeout=15) as stream:
            until = time.monotonic() + 4
            while time.monotonic() < until and stream.read1(2048):
                pass
        with urlopen(trunk + "/api/v1/speakers", timeout=5) as response:
            speaker = next(s for s in json.load(response)["speakers"] if "skip-check" in s["said"])
        fmt = json.dumps({"format": title["format"]}).encode()
        request = Request(trunk + "/api/v1/speakers/" + speaker["addr"], fmt, {"Content-Type": "application/json"}, method="PUT")
        with urlopen(request, timeout=5):
            pass
        if title["shorten"]:
            request = Request(trunk + "/api/v1/speakers/" + speaker["addr"] + "/browser-delay",
                              b'{"shorten":true}', {"Content-Type": "application/json"}, method="PUT")
            with urlopen(request, timeout=5) as response:
                assert next(s for s in json.load(response)["speakers"] if s["addr"] == speaker["addr"])["format"]["short_browser_delay"]
    TITLE.with_suffix(".tmp").write_text(json.dumps(title))
    TITLE.with_suffix(".tmp").replace(TITLE)
    deadline = time.monotonic() + (420 if title["receiver"] == "holdback" else 80)
    while time.monotonic() < deadline:
        if RESULT.exists():
            print(RESULT.read_text())
            return
        time.sleep(.2)
    raise TimeoutError("the desk speaker did not report a measurement")


def write_fixture(folder, args):
    from check_music import COLLECTION, SECOND
    from check_saved_books import ORIGIN
    from check_saved_stack import serve_fixture

    config = serve_fixture(folder)
    pages = folder / "pages"
    with wave.open(str(pages / "tracks.wav"), "wb") as out:
        out.setparams((1, 2, 8000, 0, "NONE", ""))
        for hz in (440, 660):
            note = array.array("h", (round(6000 * math.sin(2 * math.pi * hz * i / 8000)) for i in range(8000)))
            out.writeframes(note.tobytes() * 90)
    page = pages / "playlist" / COLLECTION
    fixture = page.read_text(encoding="utf8").replace('fetch("/tone.wav")', 'fetch("/tracks.wav")')
    page.write_text(fixture.replace("a.currentTime=0;", f'a.currentTime=id==="{SECOND}"?90:0;'), encoding="utf8")
    shutil.copyfile(__file__, folder / "skip.py")
    shutil.copyfile(Path(__file__).with_name("skip_listener.html"), pages / "listen.html")
    services = config["services"]
    services["server"]["command"] = ["python", "/fixture/skip.py", "--serve"]
    services["trunk"]["image"] = args.trunk
    services["browser"]["image"] = args.browser
    services["receiver"] = {
        "image": args.browser, "entrypoint": ["/test/chrome"], "depends_on": ["server"], "init": True,
        "command": ["--headless=new", "--disable-gpu", "--disable-background-networking", "--disable-component-update",
                    "--disable-background-timer-throttling", "--disable-renderer-backgrounding",
                    "--autoplay-policy=no-user-gesture-required", "--user-data-dir=/tmp/receiver", ORIGIN + "/listen.html?" + (args.receiver if args.receiver != "holdback" else "holdback=" + args.steps)],
        "user": "1002:100", "cap_drop": ["ALL"], "security_opt": ["no-new-privileges:true", "seccomp=./seccomp.json"],
        "read_only": True, "tmpfs": ["/tmp"], "shm_size": "128m", "volumes": services["browser"]["volumes"],
        "environment": {"HOME": "/tmp", "XDG_CONFIG_HOME": "/tmp/config", "XDG_CACHE_HOME": "/tmp/cache"},
    }
    return config


def measure(folder, args):
    import check
    from check_music import COLLECTION
    from check_saved_books import PATH, ORIGIN
    from check_tabs import lanes, until

    project = "opry-skip-" + uuid.uuid4().hex[:12]
    env = {**os.environ, "OPRY_BROWSER_PROFILE_VOLUME": project + "_profile", "OPRY_LOCAL_PORT": "0",
           "OPRY_LIBRARY_PRESET": "", "OPRY_BROWSER_DRIVER": "desk", "OPRY_BROWSER_STREAMS": "1"}
    override = folder / "compose.json"
    override.write_text(json.dumps(write_fixture(folder, args)), encoding="utf8")
    compose = ["docker", "compose", "-p", project, "-f", "browser/compose.yaml", "-f", "browser/catalog.yaml", "-f", str(override)]

    def docker(*words, **options):
        return subprocess.check_output([*compose, *words], env=env, text=True, **options)

    try:
        docker("up", "-d", "--wait", "--no-build", "--pull", "never")
        port = docker("port", "trunk", "7460").strip().rsplit(":", 1)[1]
        check.BASE = "http://127.0.0.1:" + port
        until(lanes, "browser did not connect")
        check.api(PATH, {})
        check.gesture("open", address=ORIGIN + "/")
        added = check.api(PATH + "/books/playlist:" + COLLECTION, {})
        title = next(t for t in check.api("/api/collection")["titles"] if t["id"] == added["id"])
        path = urlsplit(title["address"]).path
        target = {"path": path, "id": title["id"], "format": args.format, "shorten": args.shorten, "receiver": args.receiver,
                  "type": "audio/wav" if args.format == "wav" else "audio/mpeg"}
        result = json.loads(docker("exec", "-T", "server", "python", "/fixture/skip.py", "--listen", input=json.dumps(target)))
        if "error" in result:
            raise RuntimeError(result["error"])
        return result
    finally:
        docker("down", "--volumes")


if __name__ == "__main__" and sys.argv[1:] == ["--serve"]:
    serve()
elif __name__ == "__main__" and sys.argv[1:] == ["--listen"]:
    listen()
elif __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    tag = os.environ.get("OPRY_CATALOG_TAG", "catalog-local")
    parser.add_argument("--trunk", default="opry:" + tag)
    parser.add_argument("--browser", default="opry-browser:" + tag)
    parser.add_argument("--format", choices=["mp3", "mp3_high", "wav"], default="wav")
    parser.add_argument("--receiver", choices=["url", "incremental", "blocks", "holdback"], default="url",
                        help="use stock URL playback, append incoming MP3 with MediaSource, test the stock player's byte boundaries, "
                             "or hold WAV back in steps to find where the stock player stalls")
    parser.add_argument("--steps", default="0,600,300,200", help="milliseconds to hold back at each step of --receiver holdback, each added to the last")
    parser.add_argument("--shorten", action="store_true", help="enable the speaker's Shorter delay setting for WAV or 320 kbit/s MP3")
    parser.add_argument("--max-ms", type=int, help="fail if any skip exceeds this tap-to-render time")
    args = parser.parse_args()
    if args.shorten and args.format == "mp3":
        parser.error("--shorten requires --format wav or mp3_high")
    if args.receiver in ("incremental", "blocks") and args.format != "mp3":
        parser.error("the receiver diagnostics use --format mp3")
    if args.receiver == "holdback" and args.format != "wav":
        parser.error("the hold-back test swallows whole WAV sample frames: use --format wav")
    if args.receiver == "blocks" and args.max_ms is not None:
        parser.error("the block test measures decoder progress, not skip time")
    with tempfile.TemporaryDirectory() as tmp:
        result = measure(Path(tmp), args)
    if args.receiver == "holdback":
        for stage in result["stages"]:
            print(f"held back {stage['held_back_ms']} ms: skips {stage['skips_ms']} ms, later {stage['later_skips_ms']} ms, "
                  f"stalls {stage['stalls']}, gaps heard {stage['gaps']} ({stage['gap_ms']} ms)")
        sys.exit(0)
    if args.receiver == "blocks":
        print("MP3 bytes delivered, media time (s), readyState, decoded bytes:", result["boundaries"])
        sys.exit(0)
    times = result["elapsed_ms"]
    print(f"{args.format} {args.receiver} next/previous (ms): {times}, median {statistics.median(times):g}, "
          f"rebuffer events during introduction {result['startupStalls']}, during skips {result['stalls']}")
    if result["stalls"] or (args.max_ms is not None and max(times) > args.max_ms):
        sys.exit(1)
