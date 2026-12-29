"""Exercise the two clocks and GET seek tracks against a generated multi-part book."""
from pathlib import Path
import tempfile
import time
import urllib.error
import urllib.request
from urllib.parse import urlsplit

import check
import check_collection as shelf
from check_back import after_leaving, audible, playing_at, speaker
from check_book_jump import PAGE
from check_catalog import HOST, PRESET
from check_collection import sync
from check_remote import clip, empty, listen, other_player


def exercise(book, remote):
    path = "/api/collection/" + book["id"]
    chapter_track = remote + "seek-chapter-2-13.mp3"
    book_track = remote + "seek-book-13.mp3"
    check.open_for(book["id"], HOST + "/listen/North/780")
    shelf.paused_book(book)
    for track in (chapter_track, book_track):
        with urllib.request.urlopen(urllib.request.Request(check.BASE + track, method="HEAD")) as response:
            assert response.status == 200 and "Content-Length" not in response.headers
    empty(chapter_track)
    result = check.api(path + "/seek", {"chapter": {"number": 3, "seconds": 0}})
    assert result["timing"]["position_seconds"] == 120 and result["chapter_duration_seconds"] == 60
    result = check.api(path + "/seek", {"chapter": {"number": 1, "seconds": 0}})
    assert result["timing"]["position_seconds"] == 0 and result["chapter_duration_seconds"] == 80
    result = check.api(path + "/seek", {"chapter": {"number": 2, "seconds": 13}})
    assert result["confirmed"] and result["timing"]["position_seconds"] == 93
    state = shelf.paused_book(book)
    assert (state["chapter_number"], state["chapter_position_seconds"], state["chapter_duration_seconds"]) == (2, 13, 40)
    assert state["timing"]["duration_seconds"] == 180
    for number, seconds in ((0, 0), (2, 40), (3, 60), (4, 0)):
        try:
            check.api(path + "/seek", {"chapter": {"number": number, "seconds": seconds}})
        except urllib.error.HTTPError as error:
            assert error.code == 400
        else:
            raise AssertionError("An out-of-chapter seek was accepted")
        assert shelf.paused_book(book)["timing"]["position_seconds"] == 93
    with speaker(urlsplit(book["address"]).path):
        playing_at(book, 93, 97)
    saved = after_leaving(book)
    with listen(book_track) as probe:
        assert probe.read(400) == clip("three")[:400]
    time.sleep(3.3)
    assert shelf.paused_book(book)["timing"]["position_seconds"] == saved
    other_player(chapter_track)
    with listen(remote + "seek-chapter-2-40.mp3") as invalid:
        cue = clip("three")
        assert invalid.read(len(cue)) == cue
        sample = bytearray()
        failure = clip("seek")[:4096]
        while failure not in sample and len(sample) < 320000:
            block = invalid.read(4096)
            assert block
            sample.extend(block)
        assert failure in sample
    assert shelf.paused_book(book)["timing"]["position_seconds"] == saved
    with speaker(book_track) as audio:
        playing_at(book, 13, 16)
        time.sleep(1.8)
        audible(audio)
    after_leaving(book)
    with speaker(chapter_track) as audio:
        playing_at(book, 93, 96)
        time.sleep(1.8)
        audible(audio)
    saved = after_leaving(book)
    with speaker(chapter_track):
        playing_at(book, saved, saved + 4)
    after_leaving(book)
    with speaker(book_track):
        playing_at(book, 13, 16)
    after_leaving(book)
    print("Verified book and chapter clocks, bounds, phone seeks, GET audio, short probes, caller isolation, retries and switching targets.")


def navigation(book, remote):
    catalog = check.api("/api/collection")
    tracks = {}
    for field, file in (("forward_30_url", "forward-30"), ("previous_chapter_url", "previous-chapter"), ("next_chapter_url", "next-chapter")):
        assert field in catalog, "Missing collection track: " + field
        track = urlsplit(catalog[field]).path
        assert track == remote + file + ".mp3"
        with urllib.request.urlopen(urllib.request.Request(check.BASE + track, method="HEAD")) as reply:
            assert reply.status == 200 and "Content-Length" not in reply.headers
        tracks[field] = track

    seek = "/api/collection/" + book["id"] + "/seek"
    check.open_for(book["id"], HOST + "/listen/North/780")
    shelf.paused_book(book)
    # An elapsed chapter second is measured from its contents entry, including in chapter one.
    for at, expected in ((96, 80), (95, 0), (80, 0), (16, 0), (15, 15)):
        assert check.api(seek, {"book": at})["confirmed"]
        reply = check.api(seek, "previous_chapter")
        assert reply["confirmed"] and reply["timing"]["position_seconds"] == expected, (at, expected, reply)
        assert shelf.paused_book(book)["timing"]["position_seconds"] == expected
    assert check.api(seek, {"book": 85})["confirmed"]
    with speaker(urlsplit(book["address"]).path) as audio:
        playing_at(book, 85, 90)
        time.sleep(1.8)
        audible(audio)
    after_leaving(book)
    assert check.api(seek, {"book": 65})["confirmed"]
    with listen(tracks["forward_30_url"]) as probe:
        assert probe.read(400) == clip("three")[:400]
    time.sleep(3.3)
    assert shelf.paused_book(book)["timing"]["position_seconds"] == 65
    other_player(tracks["next_chapter_url"])
    for field, target in (("forward_30_url", 95), ("next_chapter_url", 120), ("previous_chapter_url", 80)):
        with speaker(tracks[field]) as audio:
            playing_at(book, target, target + 3)
            time.sleep(1.8)
            audible(audio)
        saved = after_leaving(book)
        with speaker(tracks[field]):
            playing_at(book, saved, saved + 4)
        after_leaving(book)
    for at, field, boundary in ((126, "next_chapter_url", "last"), (13, "previous_chapter_url", "first")):
        assert check.api(seek, {"book": at})["confirmed"]
        state = check.api(seek, field.removesuffix("_url"))
        assert state["confirmed"] and state["boundary"] == boundary and state["timing"]["position_seconds"] == at
        with speaker(tracks[field]):
            playing_at(book, at, at + 4)
        after_leaving(book)
    with speaker(urlsplit(book["address"]).path) as audio:
        check.await_root(lambda root: root["state"] == "playing", "Title did not rearm Previous")
        time.sleep(1.8)
        audible(audio)
    after_leaving(book)
    assert check.api(seek, {"book": 96})["confirmed"]
    with speaker(tracks["previous_chapter_url"]):
        playing_at(book, 80, 83)
    after_leaving(book)
    print("Forward 30 and adjacent chapters passed, including retries, chapter boundaries and audio on each GET.")


def standalone(folder, remote):
    # Give the chapterless recording its own identity and a visible whole-recording clock.
    loans = folder / "shelf/loans"
    loans.write_text(loans.read_text(encoding="utf-8").replace("780", "781").replace("Amber", "Solo"), encoding="utf-8")
    page = """<title>Player - Open: Solo</title><p>You are in navigating mode. Solo, A. Reed .</p>
    <button id="transport" onclick="a.paused?a.play():a.pause()">Play</button>
    <p id="elapsed"></p><p id="remaining"></p><audio id="a"></audio><script>
    function clock(){
      const t=Math.floor(a.currentTime);
      elapsed.textContent=t+" seconds elapsed";remaining.textContent=(60-t)+" seconds remaining";
    }
    a.onplay=()=>transport.textContent="Pause";a.onpause=()=>transport.textContent="Play";
    a.ontimeupdate=clock;a.onseeked=clock;a.onloadedmetadata=()=>{a.currentTime=20;clock();};
    fetch("/tone.wav").then(r=>r.blob()).then(b=>{a.src=URL.createObjectURL(b);});
    </script>"""
    shelf.write(folder, "listen/North/781", page)
    sync()
    book = next(b for b in check.api("/api/collection")["titles"] if b["title"] == "Solo")
    with speaker(urlsplit(book["address"]).path) as audio:
        playing_at(book, 20, 24)
        time.sleep(1.8)
        audible(audio)
    after_leaving(book)
    seek = "/api/collection/" + book["id"] + "/seek"
    for at, expected in ((15, 15), (16, 0)):
        assert check.api(seek, {"book": at})["confirmed"]
        state = shelf.paused_book(book)
        assert "previous_start_seconds" in state and state["previous_start_seconds"] == (None if at == 15 else 0)
        assert check.api(seek, "previous_chapter")["timing"]["position_seconds"] == expected
    assert check.api(seek, {"book": 22})["confirmed"]
    with speaker(remote + "previous-chapter.mp3"):
        playing_at(book, 0, 3)
    after_leaving(book)
    # The same file can also be a segment of a longer book. A missing chapter label on
    # that page must not turn Previous into a jump to the start of the entire recording.
    shelf.write(folder, "listen/North/781", page.replace('elapsed.textContent=t+', 'elapsed.textContent=(60+t)+'))
    # The title has its own tab. That tab leaves the listening page, so the next listener opens it anew.
    check.gesture("open", session=check.lane_of(book["id"]), address=HOST + "/cards")
    with speaker(urlsplit(book["address"]).path):
        playing_at(book, 80, 84)
    saved = after_leaving(book)
    assert "previous_start_seconds" not in shelf.paused_book(book)
    try:
        check.api(seek, "previous_chapter")
    except urllib.error.HTTPError as error:
        assert error.code == 409
    else:
        raise AssertionError("A media segment was treated as a standalone track")
    assert shelf.paused_book(book)["timing"]["position_seconds"] == saved
    print("Verified standalone restart, the exact threshold, GET playback, and refusal on an unidentified segment.")


def run(checks=(exercise, navigation), check_standalone=True):
    remote = urlsplit(check.api("/api/collection")["remote_url"]).path.rsplit("/", 1)[0] + "/"
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shelf.setup(folder)
        shelf.inventory(folder, True, False)
        (folder / "audio.wav").rename(folder / "tone.wav")
        shelf.write(folder, "listen/North/780", PAGE.replace("selectStart(1)", "selectStart(120)").replace("Broken entry", "Ending"))
        with check.local_page("opry-library-fixture", folder, clean_routes=True):
            routes = {**PRESET["catalog"], "checkout_includes_recording": True}
            check.api("/api/library", {**PRESET, "catalog": routes}, "PUT")
            check.await_root(lambda r: r["connected"] and r["enabled"], "Browser did not connect")
            sync()
            for trial in checks:
                trial(shelf.book(), remote)
            if check_standalone:
                standalone(folder, remote)


if __name__ == "__main__":
    run()
