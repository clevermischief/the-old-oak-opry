"""Copy titles' files and report listening against a disposable Audiobookshelf and Navidrome.

Run after cargo build, with Docker and FFmpeg. Every sound is generated; both servers and the
trunk bind to loopback and are thrown away. Never point this at the household's servers.

Checks: the grants and the files flag in the catalog; a title's originals listed
with their sizes, starts and chapters; each passed on byte for byte, whole and in ranges; a
range the file cannot meet refused; a listener the library server does not let download
refused; no session opened by a copy; reports written as the library server's own listening
sessions, progress moved only forward and when newer, a finished book marked finished; a
finished song scrobbled.
"""

import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path
from urllib import error, request

from check_direct import ROOT, port
from check_music import library as navidrome, make_music, provision, rest

SHELF = "ghcr.io/advplyr/audiobookshelf:2.38.0"
OPENER = request.build_opener(request.ProxyHandler({}))


def http(url, body=None, method=None, headers=None, raw=False):
    data = None if body is None else json.dumps(body).encode()
    req = request.Request(url, data, method=method, headers={"Content-Type": "application/json", **(headers or {})})
    with OPENER.open(req, timeout=60) as res:
        payload = res.read()
        if raw:
            return res.status, res.headers, payload
        return res.status, json.loads(payload) if payload[:1] in (b"{", b"[") else payload


def status_of(url, headers=None):
    try:
        return http(url, headers=headers)[0]
    except error.HTTPError as ex:
        return ex.code


def wait(read, seconds=60):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        try:
            value = read()
            if value:
                return value
        except (OSError, ValueError):
            pass
        time.sleep(0.25)
    raise AssertionError("timed out")


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-v", "error", "-y", *args], check=True)


def make_books(folder):
    two = folder / "Author A" / "Two Files"
    one = folder / "Author B" / "One Book"
    for path in (two, one):
        path.mkdir(parents=True)
    for i in (1, 2):
        ffmpeg("-f", "lavfi", "-i", f"sine=frequency={300 * i}:duration=20", "-metadata", f"title=Part {i}", "-metadata", "album=Two Files", "-b:a", "128k", str(two / f"0{i}.mp3"))
    meta = folder / "chapters.txt"
    meta.write_text(";FFMETADATA1\ntitle=One Book\n" + "".join(
        f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={a}\nEND={b}\ntitle=Chapter {n}\n" for n, (a, b) in enumerate([(0, 10000), (10000, 25000), (25000, 40000)], 1)))
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:duration=40", "-i", str(meta), "-map_metadata", "1", "-map_chapters", "1", "-c:a", "aac", "-b:a", "64k", str(one / "book.m4b"))
    meta.unlink()
    return {"two": [two / "01.mp3", two / "02.mp3"], "one": one / "book.m4b"}


def ranged(url, rng):
    req = request.Request(url, headers={**APP, "Range": rng})
    try:
        with OPENER.open(req, timeout=60) as res:
            return res.status, res.headers, res.read()
    except error.HTTPError as ex:
        return ex.code, ex.headers, ex.read()


def check_original(door, title, listing, number, path, listener=None):
    entry = listing["files"][number - 1]
    original = path.read_bytes()
    assert entry["size_bytes"] == len(original), (entry, len(original))
    url = door + f"/items/{title}/files/{entry['id']}" + (f"?listener={listener}" if listener else "")
    _, headers, body = http(url, headers=APP, raw=True)
    assert body == original, "the original was changed on the way"
    assert headers["Content-Length"] == str(len(original)) and headers["ETag"] == entry["etag"] and headers["Accept-Ranges"] == "bytes"
    status, headers, body = ranged(url, "bytes=1000-1999")
    assert status == 206 and body == original[1000:2000] and headers["Content-Range"] == f"bytes 1000-1999/{len(original)}"
    status, headers, body = ranged(url, "bytes=-300")
    assert status == 206 and body == original[-300:]
    status, headers, _ = ranged(url, f"bytes={len(original)}-")
    assert status == 416 and headers["Content-Range"] == f"bytes */{len(original)}"


def shelf(folder):
    # Served under a base path, as at home, and connected without it, as the household has it.
    run = ["docker", "run", "-d", "--rm", "-p", "127.0.0.1::80", "-e", "ROUTER_BASE_PATH=/audiobookshelf"]
    cid = subprocess.check_output(run + ["--mount", f"type=bind,source={folder},target=/audiobooks,readonly", SHELF], text=True).strip()
    base = "http://" + subprocess.check_output(["docker", "port", cid, "80/tcp"], text=True).strip().splitlines()[0]
    wait(lambda: status_of(base + "/status") == 200)
    http(base + "/init", {"newRoot": {"username": "root", "password": "rootpw"}})
    token = http(base + "/login", {"username": "root", "password": "rootpw"})[1]["user"]["accessToken"]
    auth = {"Authorization": "Bearer " + token}
    lib = http(base + "/api/libraries", {"name": "Books", "folders": [{"fullPath": "/audiobooks"}], "mediaType": "book"}, headers=auth)[1]
    http(base + f"/api/libraries/{lib['id']}/scan", {}, headers=auth)
    wait(lambda: http(base + f"/api/libraries/{lib['id']}/items?limit=10", headers=auth)[1]["total"] >= 2)
    no = {"download": False, "update": False, "delete": False, "upload": False, "accessAllLibraries": True, "accessAllTags": True, "accessExplicitContent": True}
    kid = http(base + "/api/users", {"username": "kid", "password": "kidpw", "type": "user", "isActive": True, "permissions": no}, headers=auth)[1]["user"]
    may = dict(no, download=True)
    william = http(base + "/api/users", {"username": "william", "password": "wpw", "type": "user", "isActive": True, "permissions": may}, headers=auth)[1]["user"]
    keys = {}
    for name, user in (("root", None), ("kid", kid["id"]), ("william", william["id"])):
        uid = user or http(base + "/api/me", headers=auth)[1]["id"]
        made = http(base + "/api/api-keys", {"name": "opry-" + name, "userId": uid, "isActive": True}, headers=auth)[1]
        keys[name] = made["apiKey"]["apiKey"]
    return cid, base, keys


def trunk(work):
    front, private = f"http://127.0.0.1:{port()}", f"http://127.0.0.1:{port()}"
    env = dict(os.environ, OPRY_DATA_DIR=str(work), OPRY_FRONT_ADDR=front[7:], OPRY_API_ADDR=private[7:], OPRY_ROOTS_ADDR=f"127.0.0.1:{port()}", OPRY_PUBLIC_URL=front, OPRY_LOG_LEVEL="debug")
    binary = "opry.exe" if os.name == "nt" else "opry"
    exe = shutil.copy2(os.environ.get("OPRY_CHECK_EXE") or ROOT / "target/debug" / binary, work / binary)
    log = open(work / "trunk.log", "wb")
    proc = subprocess.Popen([exe, "trunk"], env=env, stdout=subprocess.DEVNULL, stderr=log)
    wait(lambda: http(front + "/api/direct")[0] == 200)
    return proc, front, private


def connect(front, server, key, protocol="books"):
    form = {"server": server, "key": key, "protocol": protocol}
    who = http(front + "/api/direct/verify", form)[1]
    account = http(front + "/api/direct/accounts", {**form, "user": who["user"]})[1]["id"]
    http(front + f"/api/direct/accounts/{account}/sync", {})
    return account


def check_books(front, door, shelf_base, keys, books):
    root, kid = connect(front, shelf_base, keys["root"]), connect(front, shelf_base, keys["kid"])
    william = connect(front, shelf_base, keys["william"])
    # The M4B changes after the server's scan: the size it lists is out of date.
    with open(books["one"], "ab") as grown:
        grown.write(bytes(1000))
    items = {i["title"]: i for i in http(door + "/items", headers=APP)[1]["items"]}
    assert len(items) == 2 and all(i.get("files") is True for i in items.values()), items
    two, one = items["Two Files"]["id"], items["One Book"]["id"]

    listing = http(door + f"/items/{two}/files?listener={root}", headers=APP)[1]
    assert [round(f["start_seconds"]) for f in listing["files"]] == [0, 20], listing
    for number, path in enumerate(books["two"], 1):
        check_original(door, two, listing, number, path)
    listing = http(door + f"/items/{one}/files?listener={william}", headers=APP)[1]
    assert [f["content_type"] for f in listing["files"]] == ["audio/mp4"], "an M4B is passed on as it is"
    assert [(c["title"], round(c["start_seconds"]), round(c["duration_seconds"])) for c in listing["chapters"]] == [("Chapter 1", 0, 10), ("Chapter 2", 10, 15), ("Chapter 3", 25, 15)]
    check_original(door, one, listing, 1, books["one"], william)
    assert status_of(door + f"/items/{two}/files?listener={kid}", APP) == 409
    assert status_of(door + f"/items/{two}/files/f1?listener={kid}", APP) == 409
    sessions = http(shelf_base + "/api/me/listening-sessions", headers={"Authorization": "Bearer " + keys["root"]})[1]
    assert sessions["total"] == 0, "a copy opened a session at the library server"
    return two, root, one, william


def progress(shelf_base, key, item):
    return http(shelf_base + f"/api/me/progress/{item}", headers={"Authorization": "Bearer " + key})[1]


def utc(seconds_ago):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - seconds_ago))


def check_report_pair(door, shelf_base, keys, title, listener):
    """As at home: credits, then into the next chapter, reported about 15 s apart. The first
    write stamps the server's own last update later than the second report's end."""
    def report(rid, started, ended, start, end):
        body = {"id": rid, "listener": listener, "started_at": utc(started), "ended_at": utc(ended), "from_seconds": start, "to_seconds": end,
                "heard_seconds": end - start, "finished_parts": [], "finished": False, "inferred": False}
        return http(door + f"/items/{title}/listening", body, headers=APP)[0]

    assert report("pair-1", 60, 44, 0, 16) == 202
    first = wait(lambda: (lambda p: p if p["currentTime"] == 16 else None)(abs_progress(shelf_base, keys["william"])))
    time.sleep(2)
    assert report("pair-2", 40, 20, 16, 35) == 202
    second = wait(lambda: (lambda p: p if p["currentTime"] == 35 else None)(abs_progress(shelf_base, keys["william"])), 20)
    assert second["lastUpdate"] > first["lastUpdate"], (first, second)
    return second


def abs_progress(shelf_base, key):
    rows = http(shelf_base + "/api/me", headers={"Authorization": "Bearer " + key})[1]["mediaProgress"]
    return rows[0] if rows else {"currentTime": None}


def check_reports(door, shelf_base, keys, title, root):
    upstream = http(door + f"/items/{title}", headers=APP)[1]
    abs_item = None

    def report(rid, started, ended, start, end, finished=False):
        body = {"id": rid, "listener": root, "started_at": started, "ended_at": ended, "from_seconds": start, "to_seconds": end,
                "heard_seconds": end - start, "finished_parts": [], "finished": finished, "inferred": False}
        return http(door + f"/items/{title}/listening", body, headers=APP)[0]

    auth = {"Authorization": "Bearer " + keys["root"]}
    for row in http(shelf_base + "/api/libraries", headers=auth)[1]["libraries"]:
        for item in http(shelf_base + f"/api/libraries/{row['id']}/items?limit=10", headers=auth)[1]["results"]:
            if item["media"]["metadata"]["title"] == upstream["title"]:
                abs_item = item["id"]
    assert report("r1", "2026-12-05T18:00:00Z", "2026-12-05T18:00:15Z", 5, 20) == 202
    assert report("r1", "2026-12-05T18:00:00Z", "2026-12-05T18:00:15Z", 5, 20) == 200
    wait(lambda: progress(shelf_base, keys["root"], abs_item)["currentTime"] == 20)
    stats = wait(lambda: http(shelf_base + "/api/me/listening-stats", headers=auth)[1]["totalTime"] >= 15)
    assert report("r0", "2026-12-05T17:00:00Z", "2026-12-05T17:00:30Z", 0, 30) == 202
    wait(lambda: http(shelf_base + "/api/me/listening-sessions", headers=auth)[1]["total"] == 2)
    assert progress(shelf_base, keys["root"], abs_item)["currentTime"] == 20, "an older report moved the place"
    assert report("r3", "2026-12-05T19:00:00Z", "2026-12-05T19:00:20Z", 20, 40, True) == 202
    done = wait(lambda: (lambda p: p if p["isFinished"] else None)(progress(shelf_base, keys["root"], abs_item)))
    assert done["currentTime"] == 40, done
    return stats


def check_music(front, door, folder):
    with navidrome(str(folder)) as base:
        users, _ = provision(base)
        name, _, _, key = users[0]
        account = connect(front, base, key, "music")
        album = rest(base, key, "getAlbumList2", [("type", "alphabeticalByName")])["albumList2"]["album"][0]
        http(front + f"/api/direct/accounts/{account}/select", {"item": "album:" + album["id"]})
        item = next(i for i in http(door + "/items?kind=music", headers=APP)[1]["items"] if i["source"] == "subsonic")
        assert item.get("files") is True, item
        listing = http(door + f"/items/{item['id']}/files", headers=APP)[1]
        assert [f["content_type"] for f in listing["files"]] == ["audio/flac", "audio/flac"], listing
        for number in (1, 2):
            check_original(door, item["id"], listing, number, folder / f"{number}.flac")
        body = {"id": "m1", "listener": account, "started_at": "2026-12-05T18:00:00Z", "ended_at": "2026-12-05T18:00:05Z",
                "from_seconds": 0, "to_seconds": 2, "heard_seconds": 2, "finished_parts": [1], "finished": False, "inferred": True}
        assert http(door + f"/items/{item['id']}/listening", body, headers=APP)[0] == 202
        song = rest(base, key, "getAlbum", [("id", album["id"])])["album"]["song"][0]["id"]
        wait(lambda: rest(base, key, "getSong", [("id", song)])["song"].get("playCount", 0) >= 1)


APP = {}


def main():
    with tempfile.TemporaryDirectory(prefix="opry-files-") as temp:
        work = Path(temp)
        (work / "books").mkdir()
        (work / "music").mkdir()
        books = make_books(work / "books")
        make_music(work / "music")
        cid, shelf_base, keys = shelf(str(work / "books"))
        proc, front, private = trunk(work)
        try:
            added = http(front + "/api/v1/apps", {"label": "Fixture caller", "files": True, "listening": True})[1]
            APP["Authorization"] = "Bearer " + added["key"]
            door = private + "/apps/v1"
            connection = http(door + "/connection", headers=APP)[1]
            assert connection["grants"] == ["catalog", "files", "listening"], connection
            title, root, one, william = check_books(front, door, shelf_base, keys, books)
            check_report_pair(door, shelf_base, keys, one, william)
            check_reports(door, shelf_base, keys, title, root)
            check_music(front, door, work / "music")
            print("files and listening reports: all checks passed")
        except Exception:
            print((work / "trunk.log").read_bytes().decode(errors="replace")[-3000:])
            raise
        finally:
            proc.terminate()
            proc.wait(timeout=10)
            subprocess.run(["docker", "stop", "-t", "2", cid], stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
