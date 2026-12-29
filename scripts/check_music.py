"""Exercise direct music playback with pinned Navidrome, two non-admin users and generated FLAC.

Run after cargo build with Docker and FFmpeg available. Both services bind to loopback.
"""

import concurrent.futures
import contextlib
import json
import os
import secrets
import shutil
import string
import subprocess
import tempfile
import time
from pathlib import Path
from urllib import error, parse, request

from check_direct import ROOT, port

IMAGE = "navidrome/navidrome:0.65.0"
PREFIX = "/fixture-music"
OPENER = request.build_opener(request.ProxyHandler({}))


def http(url, body=None, method=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    req = request.Request(url, data, method=method, headers={"Content-Type": "application/json", **(headers or {})})
    return OPENER.open(req, timeout=30)


def api(*args, **kwargs):
    with http(*args, **kwargs) as result:
        return json.load(result)


def wait(read):
    until = time.monotonic() + 30
    while time.monotonic() < until:
        try:
            value = read()
            if value:
                return value
        except (OSError, ValueError):
            pass
        time.sleep(0.15)
    raise AssertionError("Fixture readiness timed out")


def refused(read, expected):
    try:
        read()
    except error.HTTPError as ex:
        assert ex.code == expected, ex.code
        return
    raise AssertionError("Expected refusal")


def native(base, jwt, path, body=None, method=None):
    return api(base + "/api/" + path, body, method, {"X-ND-Authorization": "Bearer " + jwt})


def player(base, jwt):
    key = "nds_" + "".join(secrets.choice(string.ascii_letters + string.digits) for _ in range(22))
    obj = native(base, jwt, "player", {"name": "Fixture", "apiKey": key})
    return obj["id"], key


def rest(base, key, method, params=()):
    query = parse.urlencode([("c", "Fixture"), ("v", "1.13.0"), ("f", "json"), ("apiKey", key), *params])
    result = api(base + "/rest/" + method + ".view?" + query)["subsonic-response"]
    assert result["status"] == "ok", (method, result.get("error", {}).get("code"))
    return result


@contextlib.contextmanager
def library(folder):
    cmd = [
        "docker",
        "run",
        "--rm",
        "-d",
        "--log-driver",
        "none",
        "-p",
        "127.0.0.1::4533",
        "--mount",
        f"type=bind,source={folder},target=/music,readonly",
        "--tmpfs",
        "/data:mode=1777",
        "-e",
        "ND_BASEURL=" + PREFIX,
        "-e",
        "ND_ENABLEINSIGHTSCOLLECTOR=false",
        "-e",
        "ND_ENABLEEXTERNALSERVICES=false",
        IMAGE,
    ]
    cid = subprocess.check_output(cmd, text=True).strip()
    try:
        base = "http://" + subprocess.check_output(["docker", "port", cid, "4533/tcp"], text=True).strip() + PREFIX

        def ready():
            with http(base + "/ping") as res:
                return res.status == 200

        wait(ready)
        yield base
    finally:
        subprocess.run(["docker", "stop", "-t", "2", cid], check=True, stdout=subprocess.DEVNULL)


def make_music(folder):
    subprocess.run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=olive:s=64x64",
            "-frames:v",
            "1",
            str(folder / "cover.jpg"),
        ],
        check=True,
    )
    samples = []
    for track in (1, 2):
        output = folder / f"{track}.flac"
        subprocess.run(
            [
                "ffmpeg",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                f"sine=frequency={330 * track}:sample_rate=44100:duration=2.375",
                "-ac",
                "2",
                "-metadata",
                "artist=Fixture artist",
                "-metadata",
                "album=Fixture album",
                "-metadata",
                f"track={track}",
                "-metadata",
                f"title=Fixture track {track}",
                str(output),
            ],
            check=True,
        )
        samples.append(subprocess.check_output(["ffmpeg", "-v", "error", "-i", str(output), "-f", "s16le", "pipe:1"]))
    return samples


def provision(base):
    admin = api(base + "/auth/createAdmin", {"username": "setup", "password": secrets.token_hex(18)})["token"]
    users = []
    for name in ("listener-a", "listener-b"):
        password = secrets.token_hex(18)
        native(base, admin, "user", {"userName": name, "name": name, "password": password, "isAdmin": False})
        jwt = api(base + "/auth/login", {"username": name, "password": password})["token"]
        pid, key = player(base, jwt)
        users.append((name, jwt, pid, key))
    key = users[0][3]
    albums = wait(lambda: rest(base, key, "getAlbumList2", [("type", "alphabeticalByName")])["albumList2"].get("album"))
    album = rest(base, key, "getAlbum", [("id", albums[0]["id"])])["album"]
    tracks = [song["id"] for song in album["song"]]
    playlist = rest(
        base, key, "createPlaylist", [("name", "Fixture playlist")] + [("songId", tracks[i]) for i in [1, 0, 1]]
    )["playlist"]
    return users, playlist["id"]


@contextlib.contextmanager
def trunk(exe, env, log):
    proc = subprocess.Popen([exe, "trunk"], env=env, stdout=subprocess.DEVNULL, stderr=log)
    try:
        wait(lambda: api(env["OPRY_PUBLIC_URL"] + "/api/direct"))
        yield
    finally:
        proc.terminate()
        proc.wait(timeout=10)


def connect(front, base, user, key):
    form = {"server": base, "key": key, "protocol": "music"}
    identity = api(front + "/api/direct/verify", form)
    assert identity["user"] == user
    return api(front + "/api/direct/accounts", {**form, "user": user})["id"]


def listen(url, speaker):
    with http(url, headers={"User-Agent": speaker}) as res:
        return res.headers["Content-Type"], res.read()


def check_pull(front, item, expected):
    url = item["address"]
    for path in [url, url + "/1.mp3"]:
        with http(path, method="HEAD", headers={"User-Agent": "lossless"}) as res:
            assert res.headers["Content-Type"] == "audio/mpeg" and "Content-Length" not in res.headers
    with http(url, headers={"User-Agent": "lossless"}):
        pass
    time.sleep(3.2)
    assert not api(front + "/api/direct/sessions")
    api(front + "/api/v1/speakers/127.0.0.1", {"name": "Fixture speaker", "format": "flac"}, "PUT")
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        lossless = pool.submit(listen, url, "lossless")
        wait(lambda: api(front + "/api/direct/sessions"))
        default = pool.submit(listen, url + "/1.mp3", "default")
        flac_type, flac = lossless.result()
        mp3_type, mp3 = default.result()
    assert flac_type == "audio/flac" and mp3_type == "audio/mpeg" and len(mp3) > 30000
    decoded = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", "pipe:0", "-f", "s16le", "pipe:1"], input=flac, capture_output=True, check=True
    )
    assert decoded.stdout.endswith(expected), "Wrong track order, clipped boundary or altered samples"


def check_app(front, private, item):
    apps = front + "/api/v1/apps"
    base = private + "/apps/v1"

    def headers(source):
        key = api(apps, {"label": "Fixture caller", "sources": [source]})["key"]
        return {"Authorization": "Bearer " + key}

    yes, no = headers("subsonic"), headers("audiobookshelf")
    detail = api(base + "/items/" + item["id"], headers=yes)
    assert detail["kind"] == "music" and detail["source"] == "subsonic" and len(detail["parts"]) == 3
    assert [p["title"] for p in detail["parts"]] == ["Fixture track 2", "Fixture track 1", "Fixture track 2"]
    assert api(base + "/items/" + item["id"] + "/streams", {}, headers=yes)["streams"][0]["url"] == item["address"]
    refused(lambda: api(base + "/items/" + item["id"], headers=no), 404)


def check_live_grant(front, private, session):
    apps = front + "/api/v1/apps"
    fields = {"label": "Playback fixture", "sources": ["subsonic"], "sessions": True}
    added = api(apps, fields)
    grant = apps + "/" + added["app"]["id"]
    headers = {"Authorization": "Bearer " + added["key"]}
    sessions = private + "/apps/v1/sessions"
    active = api(sessions, headers=headers)["sessions"]
    assert len(active) == 1 and active[0]["state"] == "paused"
    control = sessions + "/" + active[0]["id"]
    refused(lambda: api(control + "/play", {}, headers=headers), 403)
    api(grant, {**fields, "controls": True}, "PUT")
    assert api(control + "/play", {}, headers=headers)["done"]
    wait(lambda: not session()["paused"])
    assert api(control + "/pause", {}, headers=headers)["done"]
    wait(lambda: session()["paused"])
    api(grant, {**fields, "controls": False}, "PUT")
    refused(lambda: api(control + "/play", {}, headers=headers), 403)
    assert session()["paused"] and api(sessions, headers=headers)["sessions"][0]["state"] == "paused"


def check_controls(front, private, personal, edit_playlist):
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        playing = pool.submit(listen, personal, "default")

        def session():
            rows = api(front + "/api/direct/sessions")
            return rows and rows[0].get("music") and rows[0]

        live = wait(session)
        endpoint = front + "/api/direct/sessions/" + live["id"]
        try:
            api(endpoint, "pause")
            check_live_grant(front, private, session)
            edit_playlist()
            assert len(session()["music"]["tracks"]) == 3
            api(endpoint, {"track": 2})
            assert session()["music"]["index"] == 2
            api(endpoint, "previous")
            assert session()["music"]["index"] == 1
            api(endpoint, "next")
            api(endpoint, {"shuffle": True})
            api(endpoint, {"repeat": "track"})
            assert session()["music"]["repeat"] == "track" and session()["music"]["shuffle"]
            api(endpoint, "play")
        finally:
            api(endpoint, "stop")
        playing.result()


def check_album(front, accounts):
    endpoints = [front + "/api/direct/accounts/" + a for a in accounts]
    selected = api(endpoints[0] + "/browse", {"kind": "album", "offset": 0})["items"][0]
    assert api(endpoints[0] + "/browse", {"kind": "album", "offset": 50})["items"] == []
    for endpoint in endpoints:
        api(endpoint + "/select", {"item": selected["id"]})
    (album,) = [t for t in api(front + "/api/collection")["titles"] if t["title"] == "Fixture album"]
    assert len(album["accounts"]) == 2 and album["editions"][0]["details"]["approximate"]
    url = front + "/api/direct/books/" + album["id"]
    assert len(api(url + "/details")["tracks"]) == 2
    with http(url + "/cover") as art:
        assert art.headers["Content-Type"].startswith("image/") and art.read(1)
    links = [api(url + "/address", {"account": account})["address"] for account in accounts]
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        pulls = [pool.submit(listen, link, "album-" + str(i)) for i, link in enumerate(links)]

        def simultaneous():
            sessions = [s for s in api(front + "/api/direct/sessions") if s["book"] == album["id"] and s["music"]]
            return sessions if len(sessions) == 2 else None

        first, second = wait(simultaneous)
        assert first["account"] != second["account"]
        api(front + "/api/direct/sessions/" + first["id"], "stop")
        assert any(s["id"] == second["id"] for s in api(front + "/api/direct/sessions"))
        for pull in pulls:
            pull.result()
    for endpoint in endpoints:
        api(endpoint + "/select", {"item": selected["id"], "remove": True})
    (after,) = [t for t in api(front + "/api/collection")["titles"] if t["id"] == album["id"]]
    assert after["accounts"] == [] and after["address"] == album["address"]


def legacy_state(work, base, playlist):
    # A previous release, with the same server, username and upstream ID as the music account.
    item = "playlist:" + playlist
    book = {
        "server": base + "/",
        "item": item,
        "title": "Older book",
        "details": {"authors": [], "narrators": []},
        "key": "OldTitleKey",
        "personal": {"old": "OldPersonalKey"},
    }
    accounts = {
        "old": {
            "server": base + "/",
            "user": "listener-a",
            "label": "Original listener",
            "key": "old-library-key",
            "items": [item],
        }
    }
    direct = {
        "accounts": accounts,
        "books": {"dold": book},
        "default_account": "old",
        "speakers": {"127.0.0.1": "old"},
        "profiles": {"127.0.0.1": {"format": "flac", "rate": 44100, "bits": 16}},
    }
    directory = work / "state"
    directory.mkdir()
    (directory / "state.json").write_text(
        json.dumps({"version": 2, "api_key": "old-private-key", "roots_key": "old-root-key", "direct": direct})
    )


def music_title(front):
    (title,) = [t for t in api(front + "/api/collection")["titles"] if t["editions"][0]["music"]]
    return title


def run(work, base, samples, users, playlist):
    front = "http://127.0.0.1:" + str(port())
    private = "http://127.0.0.1:" + str(port())
    env = dict(
        os.environ,
        OPRY_FRONT_ADDR=front[7:],
        OPRY_PUBLIC_URL=front,
        OPRY_API_ADDR=private[7:],
        OPRY_ROOTS_ADDR="127.0.0.1:" + str(port()),
        OPRY_DATA_DIR=str(work / "state"),
        OPRY_LOG_LEVEL="debug",
    )
    binary = "opry.exe" if os.name == "nt" else "opry"
    exe = shutil.copy2(ROOT / "target/debug" / binary, work / binary)
    legacy_state(work, base, playlist)
    with tempfile.TemporaryFile() as log:
        with trunk(exe, env, log):
            accounts = [connect(front, base, u, k) for u, _, _, k in users]
            one, two = [front + "/api/direct/accounts/" + a for a in accounts]
            (old,) = api(front + "/api/collection")["titles"]
            assert old["address"].endswith("/OldTitleKey") and old["accounts"][0]["id"] == "old"
            browse = {"kind": "playlist", "offset": 0}
            rows = api(one + "/browse", browse)["items"]
            selection = "playlist:" + playlist
            assert any(row["id"] == selection for row in rows)
            assert all(row["id"] != selection for row in api(two + "/browse", browse)["items"])
            api(one + "/select", {"item": selection})
            item = music_title(front)
            assert item["editions"][0]["music"] and len(item["accounts"]) == 1
            url = front + "/api/direct/books/" + item["id"] + "/address"
            personal = api(url, {"account": accounts[0]})["address"]
            refused(lambda: api(url, {"account": accounts[1]}), 409)
            # A caller is a speaker a parent can name only once it has stayed: this one stays for the explanation.
            listen(item["address"], "lossless")
            api(front + "/api/direct/assign", {"music_server": base + "/", "account": accounts[0]})
            refused(lambda: api(two + "/books/" + item["id"] + "/details"), 409)
            check_app(front, private, item)
            check_pull(front, item, samples[1] + samples[0] + samples[1])
            user, jwt, pid, oldkey = users[0]
            check_controls(
                front,
                private,
                personal,
                lambda: rest(base, oldkey, "updatePlaylist", [("playlistId", playlist), ("songIndexToRemove", "2")]),
            )
            assert len(api(front + "/api/direct/books/" + item["id"] + "/details")["tracks"]) == 2
            _, newkey = player(base, jwt)
            assert connect(front, base, user, newkey) == accounts[0]
            with http(base + "/api/player/" + pid, method="DELETE", headers={"X-ND-Authorization": "Bearer " + jwt}):
                pass
            assert api(one + "/sync", {})["books"] == 1
            refused(lambda: connect(front, base, user, oldkey), 409)
        with trunk(exe, env, log):
            after = music_title(front)
            settings = api(front + "/api/direct")
            assert settings["default"] == "old" and settings["speakers"]["127.0.0.1"] == "old"
            assert api(front + "/api/direct/books/dold/address", {"account": "old"})["address"].endswith(
                "/OldPersonalKey"
            )
            assert after["address"] == item["address"] and api(url, {"account": accounts[0]})["address"] == personal
            check_album(front, accounts)
            api(one + "/remove", {})
            refused(lambda: http(personal, method="HEAD"), 404)
        log.seek(0)
        lines = log.read().decode()
        for value in [
            PREFIX,
            oldkey,
            newkey,
            "Fixture track",
            "Fixture playlist",
            "Fixture speaker",
            personal,
            "listener-a",
            "/s/",
        ]:
            assert value not in lines, "Private value reached Opry log"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="opry-music-") as tmp:
        work = Path(tmp)
        media = work / "media"
        media.mkdir()
        samples = make_music(media)
        with library(media) as base:
            users, playlist = provision(base)
            run(work, base, samples, users, playlist)
        print(
            "Passed music playback, ordered duplicate tracks, listener isolation, catalog grants, transport, key rotation, restart and log privacy."
        )
