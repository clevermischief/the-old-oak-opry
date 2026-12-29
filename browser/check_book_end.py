"""A book that ends must end its stream, even when its player goes on to another book, and start at its beginning next time."""
from pathlib import Path
import tempfile
import time
import urllib.request
from urllib.parse import urlsplit

import check
import check_collection as shelf
from check_book_jump import PAGE, monitor
from check_catalog import HOST, PRESET
from check_collection import sync

# What a library's own player may do after the last second: stop there, or open another book and play it.
STOP = 'a.onended=()=>{if(part<120)loadPart(part+60,true);};'
GO_ON = ('a.onended=()=>{if(part<120){loadPart(part+60,true);return;}'
         'document.title="Player - Open: Birch";document.querySelector("p").textContent="You are in navigating mode. Birch, B. Reed .";'
         'loadPart(0,true);};')


def page(ending):
    body = PAGE.replace('selectStart(1)">Broken entry', 'selectStart(120)">Finale').replace("Broken entry", "Finale")
    assert STOP in body
    return body.replace(STOP, ending)


def play_to_end(b, lane):
    """Seek close to the end with a speaker attached, then read its stream until Opry ends it."""
    path = "/api/collection/" + b["id"]
    with urllib.request.urlopen(check.BASE + urlsplit(b["address"]).path, timeout=15) as stream:
        assert stream.read(1)
        check.await_root(lambda r: r["state"] == "playing", "The speaker did not start")
        assert check.api(path + "/seek", {"book": 173})["confirmed"]
        begun = time.monotonic()
        while stream.read(4096):
            assert time.monotonic() - begun < 25, "The stream went on after the book ended"
        took = time.monotonic() - begun
    assert took > 4, f"The end of the book was cut off after {took:.1f}s"
    check.await_root(lambda r: r["state"] == "paused", "The browser still plays after the book ended")
    until = time.monotonic() + 30
    while True:
        state = check.api(path + "/player")
        if state.get("matched") and state["playing"] is False and (state.get("timing") or {}).get("position_seconds") == 0:
            break
        assert time.monotonic() < until, ("The book was not set back to its beginning", state)
        time.sleep(0.3)
    with monitor(lane) as sound:
        time.sleep(1)
        assert sound["peak"] < 16, "Something still plays after the rewind"


def run():
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shelf.setup(folder)
        shelf.inventory(folder, True, False)
        (folder / "audio.wav").rename(folder / "tone.wav")
        shelf.write(folder, "listen/North/780", page(STOP))
        with check.local_page("opry-library-fixture", folder, clean_routes=True):
            check.api("/api/library", {**PRESET, "catalog": {**PRESET["catalog"], "checkout_includes_recording": True}}, "PUT")
            check.await_root(lambda r: r["connected"], "Browser source did not connect")
            sync()
            b = shelf.book()
            for name, ending in [("stops", STOP), ("goes on to another book", GO_ON)]:
                shelf.write(folder, "listen/North/780", page(ending))
                lane = check.open_for(b["id"], HOST + "/listen/North/780") or check.lane_of(b["id"])
                shelf.paused_book(b)
                play_to_end(b, lane)
                print(f"A player that {name} at the end: stream ended, book back at its beginning.")
            # The last book was set back, so a new speaker starts there.
            path = "/api/collection/" + b["id"]
            with urllib.request.urlopen(check.BASE + urlsplit(b["address"]).path, timeout=15) as stream:
                assert stream.read(1)
                check.await_root(lambda r: r["state"] == "playing", "The finished book did not start again")
                at = check.api(path + "/player")["timing"]["position_seconds"]
                assert at <= 5, f"A finished book started at {at}s"
            check.await_root(lambda r: r["state"] == "paused", "Departure did not pause the book")
            # Left at its end by some other device, a book also starts at its beginning.
            assert check.api(path + "/seek", {"book": 179})["confirmed"]
            with urllib.request.urlopen(check.BASE + urlsplit(b["address"]).path, timeout=15) as stream:
                assert stream.read(1)
                check.await_root(lambda r: r["state"] == "playing", "The book left at its end did not start")
                at = check.api(path + "/player")["timing"]["position_seconds"]
                assert at <= 5, f"A book left at its end started at {at}s"
            print("A finished book, and one left at its end elsewhere, start at the beginning.")


if __name__ == "__main__":
    run()
