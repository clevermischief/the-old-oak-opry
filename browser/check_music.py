"""Exercise a saved album and playlist in the isolated signed-in browser fixture."""
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import urlopen

import check
from check import api, await_root
from check_saved_books import ORIGIN, PATH, await_fixture

COLLECTION = "0123456789ABCDEFGHIJKP"
FIRST = "0123456789ABCDEFGHIJKA"
SECOND = "0123456789ABCDEFGHIJKB"
ARTIST = "0123456789ABCDEFGHIJKZ"


def write_music(folder):
    grid = []
    for kind in ("album", "playlist"):
        title = kind.title() + " Sunset"
        displayed_kind = "Single" if kind == "album" else "Playlist"
        label = f"{title} {displayed_kind} • Creator"
        grid.append(
            f'<div role="row" aria-label="{label}" style="height:144px;position:relative;padding-left:144px"><div role="gridcell">'
            f'<img src="/{kind}.svg" alt="Cover" style="position:absolute;left:8px;top:8px;width:128px;height:128px">'
            f'<button aria-label="{label}">{title}</button>'
            f'<div role="gridcell" id="card-subtitle-spotify:{kind}:{COLLECTION}">{displayed_kind} • Creator</div></div></div>'
        )
        color = "blue" if kind == "playlist" else "red"
        (folder / (kind + ".svg")).write_text(
            f'<svg xmlns="http://www.w3.org/2000/svg" width="176" height="176"><rect width="176" height="176" fill="{color}"/><circle cx="88" cy="88" r="50" fill="gold"/></svg>',
            encoding="utf8",
        )
        path = folder / kind
        path.mkdir()
        rows = []
        for index, (item, name) in enumerate([(FIRST, "Morning"), (SECOND, "Evening"), (FIRST, "Morning")], 1):
            rows.append(
                f'<div role="row" aria-label="{index} {name}"><div role="gridcell"><span>{index}</span><button data-item="{item}" data-title="{name}" onclick="start(\'{item}\',\'{name}\')">Play {name} by Creator</button></div>'
                f'<div role="gridcell"><a href="/track/{item}">{name}</a><a href="/artist/{ARTIST}">Creator</a></div>'
                '<div role="gridcell">1:00</div></div>'
            )
        heading = f"<h1>{title}</h1>"
        current_track = f'<a id="track" href="/track/{FIRST}">Morning</a>'
        if kind == "playlist":
            heading = f'<div role="button" tabindex="0">{heading}</div>'
            current_track = (f'<div id="announcement" role="region" aria-label="Now playing: Morning by Creator">'
                             f'<a id="track" href="/album/{COLLECTION}">Morning</a><a href="/artist/{ARTIST}">Creator</a></div>')
        (path / COLLECTION).write_text(
            f'''<!doctype html><meta charset="utf-8">
<main aria-label="Music"><header><img src="/{kind}.svg" alt="Cover for {title}" width="176" height="176">{heading}<p>{kind.title()}</p><p>3 songs</p><p>, about 4 min</p></header><div>
<button id="all">Play {title}</button><button>More options for {title}</button></div>
<div role="grid" aria-label="{title} " aria-rowcount="4"><div role="row"><div role="columnheader">Title</div></div>{''.join(rows)}</div></main>
<footer aria-label="Now playing bar">{current_track}<button id="global">Play</button>
<button id="prev">Previous</button><button id="next">Next</button>
<button id="shuffle">Enable Shuffle</button><button id="repeat">Enable repeat</button><button id="destination" hidden></button></footer><audio></audio>
<script>
const a=document.querySelector("audio"), all=document.querySelector("#all"), bar=document.querySelector("#global"), track=document.querySelector("#track"), announcement=document.querySelector("#announcement");
let current="{FIRST}";
const elsewhere=new URLSearchParams(location.search).get("output");
if(elsewhere){{
  const destination=document.querySelector("#destination");
  destination.textContent="Playing on Kitchen speaker";
  destination.hidden=false;
  if(elsewhere==="active")bar.textContent="Pause";
}}
const ready=fetch("/tone.wav").then(r=>r.blob()).then(blob=>new Promise(done=>{{a.onloadedmetadata=done;a.src=URL.createObjectURL(blob);}}));
async function start(id,title){{
  current=id;track.textContent=title;
  if(announcement)announcement.setAttribute("aria-label","Now playing: "+title+" by Creator");
  else track.href="/track/"+id;
  navigator.mediaSession.metadata=new MediaMetadata({{title,artist:"Creator"}});
  await ready;a.currentTime=0;await a.play();paused();
}}
function paused(){{
  bar.textContent=a.paused?"Play":"Pause";all.textContent=bar.textContent+" {title}";
  for(const row of document.querySelectorAll("button[data-item]")){{
    row.textContent=(row.dataset.item===current && !a.paused?"Pause ":"Play ")+row.dataset.title+" by Creator";
  }}
}}
all.onclick=()=>start("{FIRST}","Morning");
document.querySelector("#prev").onclick=()=>start("{FIRST}","Morning");
document.querySelector("#next").onclick=()=>start("{SECOND}","Evening");
function modes(id,labels,attribute){{
  const control=document.querySelector(id);
  let index=0;
  function update(){{
    if(attribute)control.setAttribute("aria-label",labels[index]);
    else control.textContent=labels[index];
  }}
  control.onclick=()=>{{index=(index+1)%labels.length;update();}};
  update();
}}
modes("#shuffle",["Enable Shuffle",announcement?"Enable Smart Shuffle":"Disable Shuffle","Disable Smart Shuffle"]
  .map(label=>announcement?label+" for {title}":label),Boolean(announcement));
modes("#repeat",["Enable repeat","Enable repeat one","Disable repeat"]);
a.onplay=a.onpause=paused;
navigator.mediaSession.setActionHandler("play",()=>a.play());
navigator.mediaSession.setActionHandler("pause",()=>a.pause());
</script>''',
            encoding="utf8",
        )
    index = folder / "index.html"
    page = index.read_text(encoding="utf8")
    index.write_text(page.replace("</div></div></div><script>", "</div></div>" + "".join(grid) + "</div><script>", 1), encoding="utf8")


def read_controls(path):
    # A redraw may briefly leave no matched player. Only retry the read, never the command.
    deadline = time.monotonic() + 4
    while True:
        report = api(path + "/player")
        if "controls" in report:
            return report
        if time.monotonic() >= deadline:
            raise AssertionError("Music controls did not return after the player changed")
        time.sleep(.2)


def exercise_music():
    assert urlsplit(check.BASE).hostname in ("127.0.0.1", "localhost")
    api(PATH, {})
    await_root(lambda root: root["connected"], "Browser source did not connect")
    check.gesture("open", address=ORIGIN + "/")
    await_fixture()
    albums = api(PATH + "/books", {})["music"]
    first_album = next(row for row in albums if row["item"].startswith("album:"))
    early = api(PATH + "/books/" + first_album["item"], {})
    before = {item["id"]: item for item in api("/api/collection")["titles"]}
    assert before[early["id"]]["editions"][0]["details"]["cover"] is None
    # A browser elsewhere must find the signed-in landing page on its own.
    check.gesture("fixture")
    check.gesture("picture", width=1280, height=900, live=False)
    synced = check.sync(PATH)
    assert synced["music"] == 2 and synced["audiobooks"] == 2
    inventory = api("/api/collection")["titles"]
    imported = {b["title"]: b for b in inventory if b["editions"][0].get("music")}
    assert len(imported) == 2 and synced["added"] >= 1
    for item in inventory:
        old = before.get(item["id"])
        cover = item["editions"][0]["details"]["cover"]
        assert cover and cover.startswith("/9j/"), item["title"]
        assert item["editions"][0]["details"]["cover_source"] in ("library", "page")
        if old:
            assert item["address"] == old["address"]
            if old["editions"][0]["details"]["cover"]:
                assert cover == old["editions"][0]["details"]["cover"]
    assert len({b["editions"][0]["details"]["cover"] for b in imported.values()}) == 2
    assert all(api("/api/collection/" + b["id"] + "/contents") == [] for b in imported.values())
    assert check.sync(PATH)["added"] == 0
    check.gesture("open", address=ORIGIN + "/")
    await_fixture()
    rows = api(PATH + "/books", {})["music"]
    assert {r["item"] for r in rows} == {f"album:{COLLECTION}", f"playlist:{COLLECTION}"}
    for row in rows:
        saved = api(PATH + "/books/" + row["item"], {})
        assert saved["id"] == imported[row["title"]]["id"]
        path = "/api/collection/" + saved["id"]
        assert api(path + "/contents") == []
        assert api(PATH + "/books/" + row["item"], {})["id"] == saved["id"]
        api(path + "/details", {"open": True})
        details = next(b for b in api("/api/collection")["titles"] if b["id"] == saved["id"])["editions"][0]["details"]
        assert details["cover_source"] == "page" and details["cover"] != imported[row["title"]]["editions"][0]["details"]["cover"]
        try:
            tracks = api(path + "/contents", {})
        except HTTPError as error:
            detail = error.read().decode()
            outline = check.gesture("outline")
            evidence = [(n["role"], n["name"]) for n in outline["nodes"] if n["role"] in (55, 65, 83, 90)]
            raise AssertionError((detail, evidence)) from error
        assert [t["item"] for t in tracks] == [FIRST, SECOND, FIRST], tracks
        assert all(t["artists"] == ["Creator"] and t["seconds"] == 60 and t["playable"] for t in tracks)
        book = next(b for b in api("/api/collection")["titles"] if b["id"] == saved["id"])
        assert book["address"] == imported[row["title"]]["address"]
        assert book["editions"][0]["music"]
        assert book["editions"][0]["details"]["seconds"] == 180
        assert book["editions"][0]["details"]["approximate"] is False
        stream = urlsplit(book["address"]).path
        with urlopen(check.BASE + stream, timeout=15) as listener:
            assert listener.read(1)
            await_root(lambda root: root["state"] == "playing", "Music did not start")
            reported = read_controls(path)
            assert reported.get("item") == FIRST, reported
            assert reported["controls"]["shuffle"] == "off", reported
            if row["item"].startswith("playlist:"):
                hits, _ = check.catalog_audio(stream, 3)
                assert hits, "The playlist played in the browser but its decoded stream carried no test tone"
            for mode in ("on", "smart", "off"):
                assert api(path + "/music-control", "shuffle")["controls"]["shuffle"] == mode
                assert read_controls(path)["controls"]["shuffle"] == mode
            for mode in ("collection", "track", "off"):
                assert api(path + "/music-control", "repeat")["controls"]["repeat"] == mode
            assert api(path + "/music-control", "next")["item"] == SECOND
            assert api(path + "/music-control", "previous")["item"] == FIRST
            try:
                api(path + "/track", {"number": 2, "item": FIRST})
            except HTTPError as error:
                assert error.code == 409
            else:
                raise AssertionError("Stale track choice succeeded")
            api(path + "/track", {"number": 2, "item": SECOND})
            assert api(path + "/player")["item"] == SECOND
        await_root(lambda root: root["state"] == "paused", "Music did not pause after its last listener")
        check.gesture("open", address=ORIGIN + "/")
        time.sleep(.5)
    check_output_device(imported["Playlist Sunset"]["id"])
    print("Album and playlist discovery, lazy tracks, duplicates, stable addresses, listening and track selection passed.")


def check_output_device(playlist):
    # The player announces another device on the page that is open. Each title has its own tab,
    # so the page is opened in the tab of the title that is asked about.
    origin = f"{ORIGIN}/playlist/{COLLECTION}"
    lane = check.lane_of(playlist)
    check.gesture("open", session=lane, address=origin + "?output=active")
    end = time.monotonic() + 4
    while time.monotonic() < end:
        state = api(f"/api/collection/{playlist}/player")
        if state.get("output_device"):
            break
        time.sleep(.2)
    assert state.get("output_device") == "Kitchen speaker" and state["away"] and not state["matched"], state
    audiobook = next(b for b in api("/api/collection")["titles"] if b["title"] == "Amber")
    # The sync read in the first tab, so the audiobook that had it holds none now and is looked for there.
    check.gesture("open", session=check.ROOT, address=origin + "?output=active")
    time.sleep(.6)
    assert api(f"/api/collection/{audiobook['id']}/player")["output_device"] == "Kitchen speaker"
    check.gesture("open", session=lane, address=origin + "?output=paused")
    time.sleep(.6)
    assert "output_device" not in api(f"/api/collection/{playlist}/player")
    check.gesture("open", address=ORIGIN + "/")
