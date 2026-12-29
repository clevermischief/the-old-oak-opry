"""Read-only observation checks against a synthetic library on the disposable display-driver stack."""
import array
import json
import math
from pathlib import Path
import tempfile
import time
import urllib.error
import wave
from check import api, gesture, local_page, roots


def library_page(loans):
    links = "".join(f'<a href="/listen/{checkout}/{book}">Listen to recording {book}</a>' for checkout, book in loans)
    return ('<!doctype html><title>Loans</title><h1>Audiobooks</h1><h2>Loans</h2>' + links +
            '<a href="/return/private">Due in 12 days</a><a href="https://other.invalid/listen/copy/title">Other site</a>'
            '<input value="private input"><input type="password" value="private password">')


def wait_for_check():
    for _ in range(30):
        try:
            report = api("/api/library/action", "inspect")
            if report.get("on_site"):
                return report
        except urllib.error.HTTPError as error:
            if error.code != 409:
                raise
        time.sleep(.15)
    raise AssertionError("local fixture not visible to the display driver")


def make_player(folder):
    with wave.open(str(folder / "sample.wav"), "wb") as sound:
        sound.setparams((1, 2, 8000, 0, "NONE", ""))
        # A tone, not silence: Opry knows a tab is playing by the sound it makes.
        sound.writeframes(array.array("h", (int(4000 * math.sin(2 * math.pi * 440 * i / 8000)) for i in range(8000 * 15))).tobytes())
    (folder / "player.html").write_text(
        '<title>Local player</title><h1>Chapter one</h1><button onclick="audio.play()">Play</button>'
        '<audio id="audio" src="/sample.wav" loop></audio><script>'
        'history.replaceState(null,"","/listen/copy/recording");'
        'navigator.mediaSession.setActionHandler("pause",()=>audio.pause());'
        '</script>', encoding="utf-8")


def run():
    host = "http://opry-library-fixture:8080"
    setup = {"name":"Household library", "welcome":host + "/all.html", "libraries":host + "/cards.html#add", "loan_path":"/listen/"}
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        first = [("north1","shared"),("north2","trees"),("north3","birds")]
        second = [("south1","shared"),("south2","rivers")]
        for name, loans in [("all",first+second), ("north",first), ("south",second)]:
            (folder / (name+".html")).write_text(library_page(loans), encoding="utf-8")
        (folder/"cards.html").write_text('<h1>Libraries</h1><a href="/north.html">North</a><a href="/south.html">South</a>', encoding="utf-8")
        (folder/"part.html").write_text('<h1>Contents</h1><button>Chapter one</button><button>More chapters</button>', encoding="utf-8")
        make_player(folder)
        with local_page("opry-library-fixture", folder):
            api("/api/library", setup, "PUT")
            installed = api("/api/library")
            assert all(installed[key] == value for key, value in setup.items())
            for _ in range(40):
                if any(r["id"] == "browser-trial" and r["connected"] for r in roots()):
                    break
                time.sleep(.2)
            api("/api/library/action", "welcome")
            for name, loans, recordings in [("all",5,4),("north",3,3),("south",2,2)]:
                if name != "all":
                    gesture("open", address=f"{host}/{name}.html")
                report = wait_for_check()
                assert (report["loans"], report["recordings"]) == (loans, recordings), report
                assert report["labels"] == ["audiobooks","loans"] and not report["limited"], report
                assert "private" not in json.dumps(report) and "shared" not in json.dumps(report)
            api("/api/library/action", "libraries")
            assert "libraries" in wait_for_check()["labels"]
            gesture("open", address=host + "/part.html")
            report = wait_for_check()
            assert "contents" in report["labels"] and report["player"] is None
            gesture("fixture")
            assert api("/api/library/action", "inspect") == {"ok":True, "on_site":False}
            gesture("open", address=host + "/player.html")
            gesture("key", key="Tab")
            gesture("key", key="Enter")
            for _ in range(25):
                if any(r["id"] == "browser-trial" and r["state"] == "playing" for r in roots()):
                    break
                time.sleep(.2)
            else:
                raise AssertionError("local audiobook fixture did not play")
            first = wait_for_check()
            assert first["player"] and first["player"]["duration_seconds"] == 15, first
            time.sleep(1.2)
            second = wait_for_check()
            assert second["player"]["position_seconds"] != first["player"]["position_seconds"] and second["player"]["state"] == "Playing", second
            try:
                api("/api/library/action", "libraries")
            except urllib.error.HTTPError as error:
                assert error.code == 409
            else:
                raise AssertionError("library setup interrupted an active player")
            assert any(r["state"] == "playing" for r in roots() if r["id"] == "browser-trial")
            api("/api/library", dict(setup, catalog={"cards":"/cards", "loans":"/shelf/loans", "journey_path":"/shelf/journey/"}), "PUT")
            # A sync no longer waits for listening: it reads in a tab of its own. This check serves no
            # Cards page, so the read stops there, and the title in the first tab plays on.
            try:
                api("/api/library/loans", {})
            except urllib.error.HTTPError as error:
                refusal = json.loads(error.read())["error"]
                assert error.code == 409 and "Cards" in refusal, refusal
            else:
                raise AssertionError("a sync read a Cards page this check does not serve")
            assert wait_for_check()["player"]["state"] == "Playing"
            api("/api/v1/roots/browser-trial/command", {"cmd":"pause"})


if __name__ == "__main__":
    run()
    print("Library setup, link counts, incomplete contents, site boundary, and playback guard passed.")
