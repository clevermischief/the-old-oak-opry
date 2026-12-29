"""Check browser-free pull, account isolation and native 24-bit delivery on a disposable trunk."""
import array
import concurrent.futures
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
import urllib.request
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[1]
DURATION = 7
RATE = 48000


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def fixture():
    # The low eight bits vary, so truncating to 16 bits will fail the comparison.
    def sample(i):
        # Each second has a distinct pitch so a decoded MP3 identifies where that account resumed.
        pitch = 200 + 100 * (i // RATE)
        value = (3000000 if (i * 2 * pitch // RATE) % 2 else -3000000) + i % 251
        return value.to_bytes(3, "little", signed=True) * 2
    raw = b"".join(sample(i) for i in range(DURATION * RATE))
    file = io.BytesIO()
    with wave.open(file, "wb") as w:
        w.setparams((2, 3, RATE, 0, "NONE", "NONE"))
        w.writeframes(raw)
    return raw, file.getvalue()


class Server(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def user(self):
        key = self.headers["Authorization"].removeprefix("Bearer ")
        return "reader-a" if key == "replacement-a" else key

    def do_GET(self):
        who = self.user()
        if who not in ("reader-a", "reader-b"):
            self.send_error(403)
        elif self.path == "/books/api/me":
            self.reply({"id": who, "username": who})
        elif self.path == "/books/api/me/progress/item":
            self.reply({"currentTime": self.server.positions[who]})
        elif self.path in ("/books/api/items/item", "/books/api/items/item?expanded=1"):
            # A plain read gives the book's files: Opry plays from it and opens a session only for a listener who stays.
            self.reply({"media": {"duration": DURATION, "chapters": [{"title":"First chapter","start":0}],
                                  "tracks": [{"index": 1, "contentUrl": "/books/s/media", "startOffset": 0, "duration": DURATION}]}})
        elif self.path == "/books/api/libraries":
            self.reply({"libraries": [{"id": "lib", "mediaType": "book"}]})
        elif self.path.startswith("/books/api/libraries/lib/items?"):
            rows = [] if who in self.server.restricted else [{"id":"item","media":{"metadata":{"title":"Test recording"},"duration":DURATION}}]
            self.reply({"total":len(rows),"results":rows})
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
        who = self.user()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.events.append((who, self.path, body))
        if self.path.endswith("/item/play"):
            self.reply({"id": who, "duration": DURATION, "currentTime": self.server.positions[who],
                        "audioTracks": [{"contentUrl": "/books/s/media", "startOffset": 0, "duration": DURATION}]})
        else:
            if "currentTime" in body:
                self.server.positions[who] = body["currentTime"]
            self.reply({})


def run(work, server, raw):
    front = f"http://127.0.0.1:{port()}"
    env = dict(os.environ, OPRY_DATA_DIR=work, OPRY_FRONT_ADDR=front[7:], OPRY_API_ADDR=f"127.0.0.1:{port()}",
               OPRY_ROOTS_ADDR=f"127.0.0.1:{port()}", OPRY_PUBLIC_URL=front, OPRY_LOG_LEVEL="debug")
    exe = ROOT / "target/debug" / ("opry.exe" if os.name == "nt" else "opry")
    log = tempfile.TemporaryFile()
    proc = subprocess.Popen([exe, "trunk"], env=env, stdout=subprocess.DEVNULL, stderr=log)

    def request(path, data=None, method=None, speaker="desk-a"):
        url = path if path.startswith("http:") else front + path
        return urllib.request.urlopen(urllib.request.Request(url, method=method, data=json.dumps(data).encode() if data is not None else None,
                                      headers={"Content-Type": "application/json", "User-Agent": speaker}), timeout=30)

    def call(*args):
        with request(*args) as reply:
            return json.load(reply)

    def listen(url, speaker):
        with request(url, speaker=speaker) as reply:
            return reply.headers["Content-Type"], reply.read()

    try:
        for _ in range(100):
            try:
                call("/api/direct")
                break
            except OSError:
                time.sleep(.1)
        links, accounts = [], []
        for who in ("reader-a", "reader-b"):
            data = {"key": who, "server": f"http://127.0.0.1:{server.server_port}/books"}
            data.update(call("/api/direct/verify", data))
            account = call("/api/direct/accounts", data)["id"]
            accounts.append(account)
            call("/api/direct/accounts/"+account+"/sync", {})
            book, = call("/api/collection")["titles"]
            links.append(call("/api/direct/books/"+book["id"]+"/address", {"account": account})["address"])
        assert links[0] != links[1]
        every = call("/api/direct/sync", {})
        assert every == {"synced": 2, "failed": [], "books": 1}, every
        saved = book["address"]
        rotated = {"server":f"http://127.0.0.1:{server.server_port}/books","key":"replacement-a","label":"Reader A"}
        identity = call("/api/direct/verify",rotated)
        rotated["user"] = identity["user"]
        assert call("/api/direct/accounts",rotated)["id"] == accounts[0]
        proc.terminate()
        proc.wait(timeout=10)
        proc = subprocess.Popen([exe,"trunk"], env=env, stdout=subprocess.DEVNULL, stderr=log)
        for _ in range(100):
            try:
                assert call("/api/collection")["titles"][0]["address"] == saved
                break
            except OSError:
                time.sleep(.1)
        assert call("/api/direct/books/"+book["id"]+"/address", {"account":accounts[0]})["address"] == links[0]
        # A caller is a speaker a parent can name only once it has stayed: this one stays for the explanation.
        listen(saved, "desk-a")
        assert call("/api/v1/activity")["requests"] and not server.events
        with request(links[0], method="HEAD") as reply:
            assert reply.headers["Content-Type"] == "audio/mpeg" and "Content-Length" not in reply.headers
        with request(links[0]+"/1.mp3", method="HEAD") as reply:
            assert reply.headers["Content-Type"] == "audio/mpeg" and "Content-Length" not in reply.headers
        with request(links[0]):
            pass
        time.sleep(3.2)
        assert not server.events, "a probe opened an upstream session"
        call("/api/v1/speakers/127.0.0.1", {"name":"Desk","format":"flac"}, "PUT")
        call("/api/direct/profile", {"speaker":"127.0.0.1","rate":48000,"bits":24})
        call("/api/direct/assign", {"account":accounts[0], "speaker":"127.0.0.1"})
        call("/api/direct/assign", {"account":accounts[1]})
        with concurrent.futures.ThreadPoolExecutor(3) as pool:
            a = pool.submit(listen, saved, "desk-a")
            b = pool.submit(listen, saved, "desk-b")
            also_b = pool.submit(listen, links[1], "desk-c")
            kind, audio = a.result()
            mp3, other = b.result()
            assert also_b.result()[0] == "audio/mpeg"
        assert kind == "audio/flac" and mp3 == "audio/mpeg" and len(other)>30000, (kind, mp3, len(other))
        out = subprocess.run(["ffmpeg","-v","error","-i","pipe:0","-f","s24le","pipe:1"],input=audio,capture_output=True,check=True)
        assert out.stdout.endswith(raw[RATE*6:]), "the checked speaker lost native samples"
        decoded = subprocess.run(["ffmpeg","-v","error","-i","pipe:0","-ar",str(RATE),"-ac","1","-f","s16le","pipe:1"],
                                 input=other,capture_output=True,check=True)
        waveforms = array.array("h")
        waveforms.frombytes(decoded.stdout)
        for before_end, pitch in [(3.5,500),(.5,800)]:
            at = len(waveforms) - int(before_end*RATE)
            block = waveforms[at:at+RATE//5]
            crossings = sum(a<0<=b for a,b in zip(block,block[1:]))
            assert abs(crossings*5-pitch)<15, "the MP3 carried the wrong part of the recording"
        for who, start in [("reader-a",1),("reader-b",3)]:
            events = [(path, body) for user,path,body in server.events if user == who]
            assert sum(p.endswith("/play") for p,_ in events) == 1
            close, = [v for p,v in events if p.endswith("/close")]
            assert abs(close["currentTime"] - DURATION)<.01 and abs(close["timeListened"]-(DURATION-start))<.03, close
        # A concurrent phone seek must survive the final close, even for a backwards seek.
        server.positions["reader-b"] = 1
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            pull = pool.submit(listen, links[1], "desk-a")
            for _ in range(180):
                sessions = call("/api/direct/sessions")
                if sessions and sessions[0]["position"] > 1.4:
                    break
                time.sleep(.08)
            session, = sessions
            assert session["account"] == "reader-b"
            control = "/api/direct/sessions/" + session["id"]
            call(control, "pause")
            position = call("/api/direct/sessions")[0]["position"]
            time.sleep(.25)
            assert call("/api/direct/sessions")[0]["position"] == position
            call(control, {"seek":4})
            call(control, {"speed":1.5})
            assert call("/api/direct/sessions")[0]["paused"]
            server.positions["reader-b"] = .5
            call(control, "play")
            pull.result()
        assert server.positions["reader-b"] == .5
        remote = call("/api/collection")["remote_url"].rsplit("/",1)[0]
        before = len(server.events)
        listen(remote+"/seek-book-2.mp3", "desk-a")
        visits = server.events[before:]
        assert all(who=="reader-b" for who,_,_ in visits)
        close, = [v for _,path,v in visits if path.endswith("/close")]
        assert abs(close["timeListened"]-(DURATION-2))<.03
        server.positions["reader-b"] = 1
        before = len(server.events)
        with request(links[1],speaker="desk-b") as connection:
            while connection.read1(8192):
                live = call("/api/direct/sessions")
                if live and live[0]["position"] > 1.4:
                    break
        time.sleep(.6)
        listen(links[1],"desk-b")
        opens = [path for _,path,_ in server.events[before:] if path.endswith("/play")]
        assert len(opens) == 1, "a reconnect opened another upstream playhead"
        server.restricted.add("reader-b")
        call("/api/direct/accounts/"+accounts[1]+"/sync",{})
        before = len(server.events)
        listen(links[1],"desk-a")
        assert len(server.events)==before, "a restricted address played through a different account"
        assert len(call("/api/collection")["titles"][0]["accounts"])==1
        call("/api/direct/accounts/"+accounts[0]+"/remove", {})
        try:
            request(links[0],method="HEAD").close()
            raise AssertionError("a removed listener retained a personal address")
        except urllib.error.HTTPError as error:
            assert error.code == 404
        assert call("/api/collection")["titles"][0]["address"] == saved
        log.seek(0)
        lines = log.read().decode()
        assert "a caller checked an address" in lines
        for private in ["reader-a", "reader-b", "Reader A", "replacement-a", "desk-a", "Test recording", "/books/api", "/s/", *links]:
            assert private not in lines, "private data reached the log"
        print("Passed: restart, short fetch, anonymous and assigned pulls, shared playhead, independent accounts, exact 24-bit FLAC, MP3, phone transport, external bookmark, account removal and private logs.")
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        log.close()


if __name__ == "__main__":
    raw, audio = fixture()
    with ThreadingHTTPServer(("127.0.0.1", 0), Server) as server, tempfile.TemporaryDirectory() as work:
        server.events, server.media = [], audio
        server.positions = {"reader-a": 1, "reader-b": 3}
        server.restricted = set()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run(work, server, raw)
        finally:
            server.shutdown()
