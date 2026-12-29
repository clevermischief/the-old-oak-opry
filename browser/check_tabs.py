"""Several titles at once in one browser: each in its own tab, with its own sound, controls and address."""
import array
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
import math
import os
import threading
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen
import wave

import check
from check import api, roots
from check_music import COLLECTION, FIRST, SECOND
from check_saved_books import FULL, ORIGIN, PATH, await_fixture

TONES = {"playlist": check.CATALOG_NOTES[0], "album": check.CATALOG_NOTES[1]}
# The stack is started with two lanes and this idle period, so the limit and the closing of silent tabs can be seen.
LANES = 2
IDLE_SECONDS = 25


def write_fixture(folder):
    for kind, frequency in TONES.items():
        with wave.open(str(folder / f"tone-{frequency}.wav"), "wb") as out:
            out.setparams((1, 2, 8000, 0, "NONE", ""))
            note = array.array("h", (int(5500 * math.sin(2 * math.pi * frequency * i / 8000)) for i in range(8000)))
            out.writeframes(note.tobytes() * 60)
        page = folder / kind / COLLECTION
        page.write_text(page.read_text(encoding="utf8").replace('fetch("/tone.wav")', f'fetch("/tone-{frequency}.wav")'), encoding="utf8")


def until(predicate, label, seconds=20, every=.2):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := predicate():
            return result
        time.sleep(every)
    raise AssertionError(label)


def view(action, **fields):
    # The browser answers "busy" while it is reading a title's page. A parent's tap then waits a moment.
    for _ in range(40):
        try:
            return check.gesture(action, **fields)
        except HTTPError as error:
            if error.code != 409:
                raise
            time.sleep(.2)
    raise AssertionError(f"The browser stayed busy for {action}")


def lanes(state=None):
    return [r for r in roots() if r["kind"] == "browser" and r["connected"] and state in (None, r["state"])]


def lane_state(title, state):
    lane = check.lane_of(title["id"])
    return any(r["id"] == lane and r["state"] == state for r in roots())


def stream(branch, legacy=False):
    return urlsplit(branch["address"]).path + ("/1.mp3" if legacy else "")


def attach(branch, legacy=False):
    return urlopen(check.BASE + stream(branch, legacy), timeout=20)


@contextmanager
def held(branch, legacy=False):
    stop = threading.Event()
    with attach(branch, legacy) as listener:
        def drain():
            try:
                while not stop.is_set() and listener.read(2048):
                    pass
            except (OSError, ValueError):
                pass
        consumer = threading.Thread(target=drain, daemon=True)
        consumer.start()
        try:
            yield
        finally:
            stop.set()
            consumer.join(timeout=1)


def refused(branch):
    try:
        attach(branch).close()
    except HTTPError as error:
        return error.code == 503
    return False


def verify_audio(first, second):
    with ThreadPoolExecutor(max_workers=2) as readers:
        one = readers.submit(check.catalog_audio, stream(first), 8)
        other = readers.submit(check.catalog_audio, stream(second, True), 8)
        heard = (one.result()[0], other.result()[0])
        assert heard == ({TONES["playlist"]}, {TONES["album"]}), ("each address must carry only its own title", heard, api("/api/browser/tabs")["tabs"], lanes())


def verify_tabs(first, second):
    # A tab's sound can leave its output for a moment while the browser's own controls are pressed on it.
    def settled():
        tabs = [tab for tab in api("/api/browser/tabs")["tabs"] if tab.get("title_id")]
        return len(tabs) == 2 and all(tab["audible"] and tab["placed"] for tab in tabs)
    until(settled, "Both titles' sound did not stay on their own outputs", 15)
    view = api("/api/browser/tabs")
    assert view["streams"] == {"limit": LANES, "most": LANES, "in_use": 2}, view["streams"]
    mine = {tab["title_id"]: tab for tab in view["tabs"] if tab.get("title_id")}
    assert set(mine) == {first["id"], second["id"]}, view["tabs"]
    assert all(tab["audible"] and tab["placed"] for tab in mine.values()), view["tabs"]
    assert mine[first["id"]]["lane"] != mine[second["id"]]["lane"]
    assert view["memory"]["used_mb"] > 50, view["memory"]
    assert {s["title_id"] for s in api("/api/browser/sessions")} == set(mine)


def verify_transport(first, second):
    uri = lambda title: f"/api/collection/{title['id']}/player"
    for title in (first, second):
        until(lambda: api(uri(title)).get("item") == FIRST, "A title did not start at its first track")
    assert api(f"/api/collection/{second['id']}/music-control", "next")["item"] == SECOND
    assert api(uri(first))["item"] == FIRST and api(uri(second))["item"] == SECOND
    api(uri(second), {"cmd": "pause"})
    until(lambda: lane_state(second, "paused"), "The second title did not pause")
    assert lane_state(first, "playing"), "Pausing one title paused the other"
    assert check.catalog_audio(stream(first), 4)[0] == {TONES["playlist"]}
    api(uri(second), {"cmd": "play"})
    until(lambda: lane_state(second, "playing"), "The second title did not resume")


def verify_view(first, second):
    # A parent can look at either title's tab. Looking changes nothing that is heard.
    for title, kind in ((first, "playlist"), (second, "album")):
        page = view("outline", session=check.lane_of(title["id"]))
        assert page["address"].startswith(f"{ORIGIN}/{kind}/{COLLECTION}"), page["address"]
    numbers = [tab["id"] for tab in api("/api/browser/tabs")["tabs"]]
    for number in numbers:
        view("show_tab", tab=number)
        assert next(tab for tab in api("/api/browser/tabs")["tabs"] if tab["id"] == number)["showing"]


def verify_limit(first, second):
    # Closing the readers can return before the trunk sees both disconnects.
    until(lambda: api("/api/v1/streams")["in_use"] == 0, "The browser kept a stream after both readers left", seconds=5)
    assert api("/api/v1/streams", {"limit": 1}, method="PUT") == {"limit": 1, "most": LANES, "in_use": 0}
    with held(first):
        until(lambda: lane_state(first, "playing"), "One title did not play under a limit of one", 40)
        assert refused(second), "A second title played past the limit a parent set"
    assert api("/api/v1/streams", {"limit": LANES}, method="PUT")["limit"] == LANES
    try:
        api("/api/v1/streams", {"limit": LANES + 1}, method="PUT")
    except HTTPError as error:
        assert error.code == 400
    else:
        raise AssertionError("A limit above the installation's was accepted")


def verify_idle_close(first, second):
    # A parent stays on the first lane's page. The other title's tab makes no sound and is closed.
    until(lambda: not lanes("playing"), "The titles did not pause")
    first = first if check.lane_of(first["id"]) != check.ROOT else second
    view("open", address=ORIGIN + "/")
    lane = check.lane_of(first["id"])
    assert lane != check.ROOT

    def closed():
        view("view_present")
        return all(tab.get("lane") != lane for tab in api("/api/browser/tabs")["tabs"])
    # A phone keeps its view alive every few seconds. Asking much oftener meets the limit on writes.
    until(closed, "A silent tab was not closed", IDLE_SECONDS + 30, every=2)
    assert api("/api/browser/tabs")["tabs"], "The browser closed with a parent on its page"
    with held(first):
        until(lambda: lane_state(first, "playing"), "A title did not play again after its tab was closed", 40)


def run(base):
    assert urlsplit(base).hostname == "127.0.0.1"
    check.BASE = base
    until(lambda: len(lanes()) == LANES, "Every lane of the browser must connect")
    api(PATH, {})
    check.gesture("open", address=ORIGIN + "/")
    await_fixture()
    added = {kind: api(f"{PATH}/books/{kind}:{COLLECTION}", {}) for kind in TONES}
    third = api(PATH + "/books/" + FULL, {})
    titles = {title["id"]: title for title in api("/api/collection")["titles"]}
    first, second, third = titles[added["playlist"]["id"]], titles[added["album"]["id"]], titles[third["id"]]
    assert len({first["address"], second["address"], third["address"]}) == 3
    for title in (first, second):
        for legacy in (False, True):
            with urlopen(Request(base + stream(title, legacy), method="HEAD")) as response:
                assert response.status == 200 and "Content-Length" not in response.headers
    attach(first).close()
    time.sleep(3.2)
    assert not lanes("playing"), "A short fetch started a title"
    with ExitStack() as playing:
        playing.enter_context(held(first))
        playing.enter_context(held(second, True))
        began = time.monotonic()
        until(lambda: len(lanes("playing")) == 2, "Two titles did not play at once", 60)
        print(f"Both titles were heard {time.monotonic() - began:.1f} s after their listeners arrived together.")
        verify_tabs(first, second)
        assert refused(third), "A third title played past the installation's limit"
        rounds = int(os.environ.get("OPRY_CHECK_TAB_ROUNDS", "1"))
        if not 1 <= rounds <= 4:
            raise ValueError("Choose 1 to 4 eight-second audio checks")
        for _ in range(rounds):
            verify_audio(first, second)
            verify_tabs(first, second)
        verify_transport(first, second)
        verify_view(first, second)
        verify_audio(first, second)
    verify_limit(first, second)
    verify_idle_close(first, second)
    print("Two titles in one browser passed isolation, independent controls, tab listing, capacity and silent tab closure.")
