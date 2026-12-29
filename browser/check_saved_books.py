"""Generated-audio acceptance check for an isolated Compose browser with the fixture HTTPS origin."""
import array
import math
from pathlib import Path
import sys
import time
from urllib.parse import urlsplit
import urllib.error
import urllib.request
import wave

import check
from check import CATALOG_NOTES, api, await_root, catalog_audio

ORIGIN = "https://open.spotify.com"
PATH = "/api/integrations/spotify"
FULL = "0123456789ABCDEFGHIJKL"
LOCKED = "0123456789ABCDEFGHIJKM"
CHAPTER = "0123456789ABCDEFGHIJKN"


def write_fixture(folder):
    def row(item, title, kind, expanded):
        label = f"{title} {kind} • Author"
        size = 128 if expanded else 48
        image = f'<img src="/cover.svg" alt="Cover" style="position:absolute;left:8px;top:8px;width:{size}px;height:{size}px">'
        subtitle = f'<div role="gridcell" id="card-subtitle-spotify:show:{item}">{kind} • Author</div>' if expanded else f'<p id="listrow-subtitle-spotify:show:{item}">{kind} • Author</p>'
        return (f'<div role="row" aria-label="{label}" style="height:{size+16}px;position:relative;padding-left:{size+16}px"><div role="gridcell">'
                f'{image}<button aria-label="{label}">{title}</button>{subtitle}</div></div>')

    rows = [(FULL, "Amber", "Audiobook"), (LOCKED, "Locked", "Audiobook"), (CHAPTER, "Episode", "Podcast")]
    grid = ('<div role="treegrid" aria-label="Your Library" style="display:grid;grid-template-columns:1fr 1fr">'
            + ''.join(row(*item, True) for item in rows) + '</div>')
    (folder / "index.html").write_text('<meta charset="utf-8"><h1>Opry saved book fixture</h1>' + grid +
        '<script>if(location.search === "?reset") localStorage.removeItem("bookmark");'
        'localStorage.setItem("layout",location.search);document.querySelector("h1").textContent+=location.search;</script>', encoding="utf8")
    (folder / "cover.svg").write_text('<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><rect width="100" height="100" fill="green"/><circle cx="50" cy="50" r="30" fill="orange"/></svg>', encoding="utf8")
    book_grid = '<div role="grid" aria-label="Your Library">' + ''.join(row(*item, False) for item in rows) + '</div>'
    (folder / "show").mkdir(exist_ok=True)
    for item, title in [(FULL, "Amber"), (LOCKED, "Locked")]:
        page = f'''<!doctype html><meta charset="utf-8">{book_grid}
<footer aria-label="Now playing bar"><a id="chapter" href="/episode/{CHAPTER}">Other chapter</a>
<a id="album" href="/show/{LOCKED}">Other book</a><button id="global">Play</button>
<button id="speed">Speed 1×</button><button id="back">Skip back 15 seconds</button><button id="ahead">Skip forward 15 seconds</button>
<button id="previous">Previous</button><button id="next">Next</button></footer>
<div id="rates" role="menu" aria-label="Speed 1×" hidden><button role="menuitemradio" aria-checked="true">Speed 1×</button><button role="menuitemradio" aria-checked="false">Speed 1.5×</button></div>
<main aria-label="Book"><section><div role="group"><button aria-label="View audiobook cover"><img src="/cover.svg" width="100" height="100" alt="Cover"></button>
<span>Audiobook</span><h1>{title}</h1><a href="/author/A">First Author</a> and <a href="/author/B">Second Author</a>
</div>
<div role="group"><p>1 hr 10 min</p><div><button id="full">Play</button><button>More options for {title}</button></div></div>
<p>{"Included in Premium" if item == FULL else "Unlock this audiobook"}</p>
<p>Narrated By First Reader, Second Reader</p>
<div id="synopsis">A woodland journey.<br><br>It begins</div><button id="expand">… Show more</button>
<div><button id="sample">Play</button><span>Sample</span></div>
<ul><li><div role="group" aria-label="Chapter 1"><p>Finished</p><button>More options for Chapter 1</button>
<button>Play Chapter 1 by {title}</button></div></li>
<button id="more" role="checkbox" aria-checked="false">Load more chapters</button></ul>
<aside><a href="/author/C">Unrelated author</a><p>Narrated By Unrelated Reader</p><p>Unrelated recommendation</p><button>… Show more</button></aside>
</section></main><audio id="sound"></audio>
<script>
const audio = document.querySelector("audio"), full = document.querySelector("#full"), bar = document.querySelector("#global");
const sample = document.querySelector("#sample"), chapter = document.querySelector("#chapter"), album = document.querySelector("#album");
const speed = document.querySelector("#speed"), rates = document.querySelector("#rates");
speed.onclick = () => {{ rates.hidden = !rates.hidden; rates.setAttribute("aria-label",speed.textContent); }};
for(const choice of rates.querySelectorAll("button")) choice.onclick = () => {{
  audio.playbackRate = Number(choice.textContent.slice(6,-1));
  speed.textContent = choice.textContent;
  rates.hidden = true;
}};
function move(label) {{
  chapter.textContent = label;
  navigator.mediaSession.metadata = new MediaMetadata({{title:label,album:"{title}",artist:"Author"}});
  audio.currentTime = 0;
}}
document.querySelector("#back").onclick = () => audio.currentTime = Math.max(0,audio.currentTime-15);
document.querySelector("#ahead").onclick = () => audio.currentTime = Math.min(audio.duration,audio.currentTime+15);
document.querySelector("#previous").onclick = () => move("Chapter 1");
document.querySelector("#next").onclick = () => move("Chapter 2");
const synopsis = document.querySelector("#synopsis"), expand = document.querySelector("#expand");
expand.onclick = () => {{
  expand.textContent = "Show less";
  synopsis.insertAdjacentHTML("beforebegin","<p>A woodland journey.</p><p>It begins at the river and ends at home.</p>");
  synopsis.remove();
}};
if (localStorage.getItem("layout") === "?changed") {{
  expand.textContent = "Different synopsis control";
  document.querySelector("#more").textContent = "Different pagination control";
}}
if (localStorage.getItem("layout") === "?unrecognized") document.querySelector("main h1").textContent = "Different book page";
const ready = fetch("/tone.wav").then(r => r.blob()).then(blob => new Promise(resolve => {{
  audio.onloadedmetadata = resolve;
  audio.src = URL.createObjectURL(blob);
}}));
function tick() {{
  if (!audio.paused) localStorage.setItem("bookmark", String(audio.currentTime));
  bar.textContent = full.textContent = audio.paused ? "Play" : "Pause";
}}
async function start() {{
  if (!audio.paused) {{ audio.pause(); return; }}
  chapter.textContent = "Chapter 1"; album.textContent = "{title}"; album.href = "/show/{item}";
  navigator.mediaSession.metadata = new MediaMetadata({{title:"Chapter 1", album:"{title}",artist:"Author"}});
  await ready;
  audio.currentTime = Number(localStorage.getItem("bookmark") || 0);
  await audio.play();
}}
audio.onplay = audio.onpause = audio.ontimeupdate = tick;
navigator.mediaSession.setActionHandler("play", () => audio.play());
navigator.mediaSession.setActionHandler("pause", () => audio.pause());
document.querySelector("#more").onclick = function() {{
  const li = document.createElement("li");
  li.innerHTML = '<div role="group" aria-label="Chapter 2"><p>9 min 15 sec</p><p>5 min left</p><button>More options for Chapter 2</button><button id="pick">Play Chapter 2 by {title}</button></div>';
  this.replaceWith(li);
  li.querySelector("#pick").onclick = () => {{
    chapter.textContent = "Chapter 2";
    navigator.mediaSession.metadata = new MediaMetadata({{title:"Chapter 2",album:"{title}",artist:"Author"}});
    audio.currentTime = 0;
  }};
}};
full.onclick = start;
bar.onclick = sample.onclick = () => {{ document.title = "Wrong transport"; location.hash = "wrong-transport"; }};
</script>'''
        (folder / "show" / item).write_text(page, encoding="utf8")
    with wave.open(str(folder / "tone.wav"), "wb") as out:
        out.setparams((1, 2, 8000, 0, "NONE", ""))
        def note(hz):
            return array.array("h", (int(5500 * math.sin(2 * math.pi * hz * i / 8000)) for i in range(8000))).tobytes()
        out.writeframes(note(CATALOG_NOTES[0]) * 4 + note(CATALOG_NOTES[1]) * 56)


def await_fixture():
    for _ in range(15):
        try:
            page = api("/api/browser", {"action": "outline"})
        except urllib.error.HTTPError as error:
            # Navigation can still hold the browser when the first outline is requested.
            if error.code != 409:
                raise
            error.close()
        else:
            if any(n["name"] == "Opry saved book fixture" for n in page["nodes"]):
                return
        time.sleep(.25)
    raise AssertionError("This check needs its isolated HTTPS fixture.")


def run():
    assert urlsplit(check.BASE).hostname in ("127.0.0.1", "localhost")
    api(PATH, {})
    await_root(lambda root: root["connected"], "Browser source did not connect")
    api(PATH + "/open", {})
    await_fixture()
    check.gesture("open", address=ORIGIN + "/?reset")
    rows = api(PATH + "/books", {})["books"]
    assert {(b["item"], b["title"]) for b in rows} == {(FULL, "Amber"), (LOCKED, "Locked")}
    saved = api(PATH + "/books/" + FULL, {})
    assert api(PATH + "/books/" + FULL, {}) == saved
    locked = api(PATH + "/books/" + LOCKED, {})
    titles = {book["id"]: book for book in api("/api/collection")["titles"]}
    book = titles[saved["id"]]
    details = book["editions"][0]["details"]
    assert details["authors"] == ["First Author", "Second Author"] and details["narrators"] == ["First Reader", "Second Reader"]
    assert details.get("description_complete") is True
    assert details.get("description") == "A woodland journey.\n\nIt begins at the river and ends at home."
    assert details["cover"].startswith("/9j/") and details["seconds"] == 4200 and details["approximate"]
    expected = [{"label":"Chapter 1","finished":True},{"label":"Chapter 2","duration_seconds":555}]
    endpoint = "/api/collection/" + saved["id"]
    assert details["chapter_list"] == expected and api(endpoint + "/contents") == expected
    assert api(endpoint + "/contents", {}) == expected
    def edition():
        return next(b for b in api("/api/collection")["titles"] if b["id"]==saved["id"])["editions"][0]
    verified = edition()["page_check"]["last_verified"]
    assert verified
    def show_heading(address, title):
        check.gesture("open", address=address)
        for _ in range(24):
            if any(n["role"] == 83 and n["name"] == title for n in check.gesture("outline")["nodes"]):
                return
            time.sleep(.15)
        raise AssertionError("The test layout did not load")
    def layout(name):
        show_heading(ORIGIN + "/?" + name, "Opry saved book fixture?" + name)
    layout("changed")
    api(endpoint+"/details", {"open":True})
    check_result = edition()["page_check"]
    assert set(check_result["missing"]) == {"description","chapters"} and check_result["last_verified"] == verified, (check_result,verified)
    assert edition()["details"]["description"] == details["description"] and api(endpoint+"/contents") == expected
    assert any(i["id"] == saved["id"] for i in api("/api/integrations")["book_page_issues"])
    # Leave another edition's warning outstanding through a trunk restart.
    show_heading(ORIGIN + "/show/" + LOCKED, "Locked")
    api("/api/collection/"+locked["id"]+"/details", {"open":True})
    layout("unrecognized")
    try:
        api(endpoint+"/details", {"open":True})
    except urllib.error.HTTPError as exc:
        assert exc.code == 409
    else:
        raise AssertionError("A changed book heading was accepted")
    assert edition()["page_check"]["page_unverified"] and edition()["details"]["description"] == details["description"]
    layout("restored")
    api(endpoint+"/details", {"open":True})
    assert not edition()["page_check"]["missing"] and not edition()["page_check"]["page_unverified"]
    assert all(i["id"] != saved["id"] for i in api("/api/integrations")["book_page_issues"])
    assert book["editions"][0]["copies"] == [{"saved": True, "source": "Spotify"}]
    try:
        api(PATH + "/books/" + CHAPTER, {})
    except urllib.error.HTTPError as exc:
        assert exc.code == 409
    else:
        raise AssertionError("A podcast was added as a book")
    path = urlsplit(book["address"]).path
    for suffix in ("", "/1.mp3"):
        with urllib.request.urlopen(urllib.request.Request(check.BASE + path + suffix, method="HEAD")) as head:
            assert head.status == 200 and "Content-Length" not in head.headers
    state_path = "/api/collection/" + saved["id"] + "/player"
    first, quiet = catalog_audio(path, 12)
    assert first == set(CATALOG_NOTES) and quiet, ("cold start", first, quiet)
    await_root(lambda root: root["state"] == "paused", "Last listener did not pause the book")
    paused = api(state_path)
    assert paused["chapter"] == "Chapter 1" and paused["timing"]["scope"] == "media"
    position = paused["timing"]["position_seconds"]
    time.sleep(.8)
    assert api(state_path)["timing"]["position_seconds"] == position and position >= 4
    api(PATH + "/open", {})
    second, _ = catalog_audio(path, 10)
    assert second == {CATALOG_NOTES[1]}, ("reopened from the wrong bookmark", second)
    await_root(lambda root: root["state"] == "paused", "Reopened book did not pause")
    assert api(state_path)["timing"]["position_seconds"] > position
    assert api(state_path)["chapter_controls"] == dict(back=True,forward=True,previous=True,next=True)
    seek=endpoint+"/seek"
    at=api(state_path)["timing"]["position_seconds"]
    assert abs(api(seek,{"relative":15})["timing"]["position_seconds"]-at-15)<=2
    assert abs(api(seek,{"relative":-15})["timing"]["position_seconds"]-at)<=2
    assert api(seek,"next_chapter")["chapter"]=="Chapter 2"
    assert api(seek,"previous_chapter")["chapter"]=="Chapter 1"
    assert not api(state_path)["playing"]
    assert api(endpoint+"/speed",{})["choices"]==[100,150]
    assert api(endpoint+"/speed",{"percent":150})["percent"]==150
    assert api(state_path)["speed_percent"]==150
    assert api(endpoint+"/speed",{"percent":100})["percent"]==100
    with urllib.request.urlopen(check.BASE + path, timeout=15) as listener:
        assert listener.read(1)
        await_root(lambda root: root["state"] == "playing", "The saved title did not resume")
        assert api(state_path)["playing"]
        try:
            api(endpoint + "/chapter", {"number":2,"label":"Stale label"})
        except urllib.error.HTTPError as exc:
            assert exc.code == 409
        else:
            raise AssertionError("A changed chapter label was accepted")
        api(endpoint + "/chapter", {"number":2,"label":"Chapter 2"})
        assert api(state_path)["chapter"] == "Chapter 2"
    await_root(lambda root: root["state"] == "paused", "The selected chapter did not pause")
    blocked, _ = catalog_audio(urlsplit(titles[locked["id"]]["address"]).path, 9)
    assert not blocked, blocked
    for _ in range(30):
        try:
            view = check.gesture("outline", session=check.lane_of(locked["id"]))
            break
        except urllib.error.HTTPError as exc:
            if exc.code != 409:
                raise
            time.sleep(.25)
    else:
        raise AssertionError("The browser stayed busy after refusing the sample-only book")
    assert view["address"] == ORIGIN + "/show/" + LOCKED
    assert api("/api/collection/" + locked["id"] + "/player").get("access_unconfirmed")
    print("Stable title address, cold start, local audio, last-listener pause, chapter resume, and sample-only refusal passed.")


if __name__ == "__main__":
    if len(sys.argv) == 2:
        write_fixture(Path(sys.argv[1]))
    else:
        run()
