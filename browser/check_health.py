"""Run against a disposable display stack with OPRY_BROWSER_IDLE_SECONDS=9."""
import tempfile
import time
import urllib.request
from pathlib import Path
from urllib.parse import urlsplit

import check
import check_collection as shelf
from check_catalog import PRESET, sync


def status():
    return check.api("/api/browser/status")


def wait_window(expected):
    deadline = time.monotonic() + 25
    while time.monotonic() < deadline:
        if status() == {"service": "healthy", "browser": expected}:
            return
        time.sleep(0.4)
    raise AssertionError(f"Expected a healthy service and a {expected} browser, got {status()}")


def run():
    wait_window("closed")
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shelf.setup(folder)
        shelf.inventory(folder, True, False)
        with check.local_page("opry-library-fixture", folder, clean_routes=True):
            setup = {**PRESET, "catalog": {**PRESET["catalog"], "checkout_includes_recording": True}}
            check.api("/api/library", setup, "PUT")
            check.await_root(lambda r: r["connected"], "Sleeping browser root did not connect")
            sync()
            wait_window("open")
            book = shelf.book()
            path = urlsplit(book["address"]).path
            assert path.startswith("/s/") and not urlsplit(book["address"]).netloc
            wait_window("closed")
            player = "/api/collection/" + book["id"] + "/player"
            assert not check.api(player)["matched"]
            with urllib.request.urlopen(urllib.request.Request(check.BASE + path, method="HEAD")) as head:
                assert head.status == 200 and "Content-Length" not in head.headers
            with urllib.request.urlopen(check.BASE + path) as short:
                assert short.read(100)
            time.sleep(3.5)
            assert status()["browser"] == "closed", "A passive request woke the browser"
            with urllib.request.urlopen(check.BASE + path) as stream:
                assert stream.read(100)
                check.await_root(lambda r: r["state"] == "playing", "Title did not wake the sleeping browser")
                time.sleep(10)
                assert status()["browser"] == "open" and check.api(player)["playing"]
            check.await_root(lambda r: r["state"] == "paused", "Listener departure did not pause the title")
            bookmark = shelf.paused_book(book)["timing"]["position_seconds"]
            wait_window("closed")
            with urllib.request.urlopen(check.BASE + path) as stream:
                assert stream.read(100)
                check.await_root(lambda r: r["state"] == "playing", "Returning listener did not wake the browser")
                assert bookmark <= check.api(player)["timing"]["position_seconds"] <= bookmark + 4
    print("Healthy while closed, passive checks, manual sync, title wake, idle close and saved position passed.")


if __name__ == "__main__":
    run()
