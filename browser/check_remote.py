"""Exercise the spoken remote on the disposable display stack with a generated book."""
from pathlib import Path
from urllib.parse import urlsplit
import hashlib
import os
import subprocess
import tempfile
import time
import urllib.request

import check
import check_collection as shelf
from check_catalog import PRESET
from check_collection import sync


def clip(name):
    return (Path(__file__).resolve().parents[1] / "voice" / "clips" / (name + ".mp3")).read_bytes()


def listen(path):
    return urllib.request.urlopen(check.BASE + path, timeout=25)


def empty(path):
    with listen(path) as stream:
        sample = clip("empty")
        assert stream.read(len(sample)) == sample, "Expected the spoken no-selection message"


def other_player(path):
    # The fixture server has a different home address from the host listener.
    code = ("import sys,urllib.request,hashlib;"
            "s=urllib.request.urlopen('http://trunk:7460'+sys.stdin.readline().strip(),timeout=15);"
            "print(hashlib.sha256(s.read(int(sys.stdin.readline()))).hexdigest())")
    expected = clip("empty")
    result = subprocess.check_output(["docker", "exec", "-i", "opry-library-fixture" + os.environ.get("OPRY_CHECK_SUFFIX", ""), "python", "-c", code],
                                     input=path + "\n" + str(len(expected)) + "\n", text=True)
    assert result.strip() == hashlib.sha256(expected).hexdigest(), "Another IP received this player's selection"


def check_countdown(remote, book):
    path = "/api/collection/" + book["id"] + "/player"
    bookmark = shelf.paused_book(book)["timing"]["position_seconds"]
    ten = clip("ten")
    with listen(remote) as stream:
        audio = bytearray()
        while ten[:4096] not in audio and len(audio) < 550000:
            audio.extend(stream.read(4096))
        assert ten[:4096] in audio and len(audio) > 16000, "The title announcement or countdown was missing"
        assert check.api(path)["playing"] is False
    # A disconnected countdown must never fire later.
    time.sleep(11)
    assert shelf.paused_book(book)["timing"]["position_seconds"] == bookmark
    with listen(remote) as stream:
        # A second short fetch from this IP must not cancel the first countdown.
        with listen(remote) as probe:
            assert probe.read(512)
        heard = bytearray()
        while ten not in heard and len(heard) < 740000:
            heard.extend(stream.read(4096))
        assert ten in heard, "The continuous stream did not carry the whole countdown"
        check.await_root(lambda r: r["state"] == "playing", "A completed countdown did not resume the book")
        assert stream.read(16000)
        time.sleep(1.2)
        assert check.api(path)["timing"]["position_seconds"] > bookmark, "The book clock did not advance"
    check.await_root(lambda r: r["state"] == "paused", "Last listener did not pause")
    return shelf.paused_book(book)["timing"]["position_seconds"]


def run():
    catalog = check.api("/api/collection")
    assert catalog.get("remote_url"), "The household Remote Control URL is missing"
    remote = urlsplit(catalog["remote_url"]).path
    request = urllib.request.Request(check.BASE + remote, method="HEAD")
    with urllib.request.urlopen(request, timeout=3) as head:
        assert head.status == 200 and "Content-Length" not in head.headers
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shelf.setup(folder)
        shelf.inventory(folder, True, False)
        with check.local_page("opry-library-fixture", folder, clean_routes=True):
            check.api("/api/library", {**PRESET, "catalog": {**PRESET["catalog"], "checkout_includes_recording": True}}, "PUT")
            check.await_root(lambda r: r["connected"] and r["enabled"], "The fixture browser did not connect")
            sync()
            book = shelf.book()
            title = urlsplit(book["address"]).path
            empty(remote)
            with listen(title) as probe:
                assert probe.read(400) == clip("three")[:400]
            empty(remote)
            with listen(title) as stream:
                assert stream.read(400) == clip("three")[:400]
                check.await_root(lambda r: r["state"] == "playing", "A sustained title request did not start")
                other_player(remote)
            check.await_root(lambda r: r["state"] == "paused", "The book did not pause")
            bookmark = check_countdown(remote, book)
            print("Spoken startup, IP isolation, cancellation and same-stream resume passed. Waiting for idle tab closure.", flush=True)
            deadline = time.monotonic() + 325
            player = "/api/collection/" + book["id"] + "/player"
            while check.api(player)["matched"]:
                assert time.monotonic() < deadline, "The idle book tab stayed open"
                time.sleep(2)
            empty(remote)
            empty(urlsplit(catalog["back_30_url"]).path)
            with listen(title) as stream:
                assert stream.read(400) == clip("three")[:400]
                check.await_root(lambda r: r["state"] == "playing", "The title URL did not reopen the book")
                at = check.api(player)["timing"]["position_seconds"]
                assert bookmark <= at <= bookmark + 4, "Reopening lost the bookmark"
            print("Expired remote, idle tab closure and reopening at the saved position passed.", flush=True)


if __name__ == "__main__":
    run()
