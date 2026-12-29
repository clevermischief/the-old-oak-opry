"""Exercise the purchased-book layout through a private HTTPS site and a software speaker."""
import base64
import json
import os
import subprocess
import time
from urllib.parse import urlsplit
from urllib.request import urlopen

import check
from check import CATALOG_NOTES, api, await_root, catalog_audio

ITEM = "9780000000001"
OTHER = "9780000000002"
# More books than one screen shows, so most covers have to be scrolled to, and more than two pages hold.
MORE = [f"9780000001{n:03}" for n in range(int(os.environ.get("OPRY_CHECK_BOOKS", "44")) - 2)]
ADDED = {ITEM: "2026-12-19T17:51:12Z", OTHER: "2024-08-27T08:15:00Z", **{item: f"2025-{n // 28 + 1:02}-{n % 28 + 1:02}T19:04:30Z" for n, item in enumerate(MORE)}}
PAGE = 20
_first, _rest = [ITEM, *MORE][:PAGE], [OTHER, *MORE[PAGE - 1:]]
PAGES = [_first, *(_rest[at:at + PAGE] for at in range(0, len(_rest), PAGE))]
SOURCE = "/api/integrations/librofm"

# The bar slides in once the page has moved, over whatever was scrolled to the top edge.
BAR = """<style>body{margin:0;font:16px sans-serif}header{height:210px}nav{position:fixed;top:0;left:0;right:0;height:61px;background:#fff;
transform:translateY(-110px);transition:transform .3s ease-in-out;z-index:9}nav.in{transform:none}</style>
<nav><a href="/menu">Menu</a></nav><script>addEventListener('scroll',()=>document.querySelector('nav').classList.toggle('in',scrollY>150))</script>"""


def colours(item):
    """Two bands that tell this book's cover from every other, and its top from its bottom."""
    n = [ITEM, OTHER, *MORE].index(item)
    steps = [(30, 80, 130, 180, 230)[n // 5 ** place % 5] for place in range(3)]
    return (steps[0], steps[1], 60), (steps[2], 60, 260 - steps[0])


def right_cover(encoded, item):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-vf", "scale=8:8:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"],
                         input=base64.b64decode(encoded), stdout=subprocess.PIPE, check=True).stdout
    seen = [tuple(raw[(row * 8 + 1) * 3:][:3]) for row in (2, 5)]
    return all(abs(a - b) <= 14 for found, meant in zip(seen, colours(item)) for a, b in zip(found, meant))


def write_fixture(pages):
    for directory in ("user", "audiobooks", "player", "covers"):
        (pages / directory).mkdir()
    for item in ADDED:
        top, bottom = colours(item)
        (pages / "covers" / (item + ".svg")).write_text(f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect width="100" height="50" fill="rgb{top}"/>
<rect y="50" width="100" height="50" fill="rgb{bottom}"/><circle cx="70" cy="50" r="18" fill="#fff"/></svg>""", encoding="utf8")
    shelf = """<!doctype html><meta charset="utf-8">BAR<style>section{display:flex;height:160px;border-bottom:1px solid #ccc}.files{position:relative;display:inline-block}
.files div{position:absolute;display:none;background:#fff;z-index:5}.files div.open{display:block}section>div{padding:8px}</style>
<header>Shop</header><h1>Library</h1><main></main>
<script>
const page=Number(new URLSearchParams(location.search).get('page')||1), added=ADDED, pages=PAGES, rows=pages[page-1];
const name=id=>rows.indexOf(id)||page>2?'Book '+page+'.'+rows.indexOf(id):'Amber';
// Like a page that arrives in pieces: half the rows, then the rest and the way to the next page.
const draw=rows=>document.querySelector('main').insertAdjacentHTML('beforeend',rows.map(id=>'<section><div><a href="/audiobooks/'+id+'-amber"><div><img width="100" height="100" src="/covers/'+id+'.svg" alt="'+name(id)+' by Author"></div></a></div>'
+'<div><h3>'+name(id)+'</h3><p>Added <time datetime="'+added[id]+'" data-local="time-ago" title="a day">2 hours ago</time><br><span>Audiobook</span></p>'
+'<div class="files"><a href="/listen">Listen on our app</a> <a href="#" id="menu-'+id+'" aria-haspopup="true" aria-expanded="false" data-files="'+id+'">Download files</a> <a target="_blank" href="/player/'+id+'">Play now</a>'
+'<div aria-hidden="true"></div></div></div></section>').join(''));
const formats=FORMATS;
const wire=()=>document.querySelectorAll('[data-files]:not([data-wired])').forEach(link=>{link.dataset.wired='';const pane=link.parentElement.querySelector('div'), id=link.dataset.files;
pane.innerHTML=(formats[id]||['zip']).map(type=>'<p><a href="/user/library/'+id+'/download?file='+id+'.'+type+'&amp;file_type='+type+'">Audio '+type+' (1 MB)</a></p>').join('');
link.onclick=e=>{e.preventDefault();const open=pane.classList.toggle('open');pane.setAttribute('aria-hidden',!open);link.setAttribute('aria-expanded',open)}});
const half=Math.ceil(rows.length/2);draw(rows.slice(0,half));wire();
setTimeout(()=>{draw(rows.slice(half));wire();
if(page<pages.length)document.querySelector('main').insertAdjacentHTML('beforeend','<a aria-label="Next page" href="/user/library?page='+(page+1)+'">'+(page+1)+'</a>')},600);
</script>"""
    shelf = (shelf.replace("BAR", BAR).replace("ADDED", json.dumps(ADDED)).replace("PAGES", json.dumps(PAGES))
             .replace("FORMATS", json.dumps({OTHER: ["zip", "m4b"], MORE[0]: ["m4b"]})))
    (pages / "user/library").write_text(shelf, encoding="utf8")
    for item in (ITEM, OTHER):
        (pages / "audiobooks" / item).write_text(f"""<!doctype html><meta charset="utf-8">{BAR}<header>Shop</header>
<div><img width="300" height="300" alt="View audiobook of Amber by Author" src="/covers/{item}.svg"></div><audio controls></audio><p><button>Send as gift</button></p><h1>Amber</h1>
<p>LENGTH</p><p>1 hour and 9 minutes</p><section role="tabpanel" aria-label="Summary"><p>A journey upriver.</p></section>
<p>Authors</p><p>:</p><a href="/author">Author One</a>, <a href="/coauthor">Author Three</a><p>Narrator</p><p>:</p><a href="/reader">Reader Two</a>
<p>ISBN</p><p>:</p><p>{item}</p><div style="height:2400px">More</div>""", encoding="utf8")
        (pages / "player" / item).write_text(PLAYER, encoding="utf8")


PLAYER = """<!doctype html><meta charset="utf-8"><title>Amber on Libro.fm</title>
<dialog id="consent">Cookies</dialog><div role="img" aria-label="Audiobook cover: Amber"><img src="/cover.svg" width="100" alt="Audiobook cover: Amber"></div><p>Amber</p><p id="track">Opening</p>
<p>Time since start of track:</p><span id="elapsed">00:00</span><p>Time until end of track:</p><span id="left">01:00</span>
<div><input style="width:480px" type="range" min="0" max="60" value="0" aria-label="Playback position" id="position"></div>
<button id="play">Play audiobook</button><button id="back">Skip backwards 15 seconds</button>
<button id="forward">Skip forwards 15 seconds</button><button id="prev">Skip backwards 1 track</button><button id="next">Skip forward one track</button>
<button onclick="menu('Select track')">Select track</button><button onclick="menu('Change narration speed')">Change narration speed</button>
<p id="rate">Speed (1x)</p><div id="layers"></div>
<audio id="sound" preload="auto"></audio><script>
const audio=document.querySelector('audio'), layers=document.getElementById('layers');
fetch('/tone.wav').then(r=>r.blob()).then(blob=>{audio.src=URL.createObjectURL(blob)});
let kind='', chapter=Number(localStorage.getItem('chapter')||0);const tracks=['Opening','River crossing'];
const stamp=s=>'0'+Math.floor(s/60)+':'+String(Math.floor(s%60)).padStart(2,'0');
function tick(){elapsed.textContent=stamp(audio.currentTime);left.textContent=stamp(Math.max(0,60-audio.currentTime));
position.min=chapter*60;position.max=(chapter+1)*60;position.value=chapter*60+audio.currentTime;
play.textContent=audio.paused?'Play audiobook':'Pause audiobook';track.textContent=tracks[chapter];}
function move(n){chapter=n;localStorage.setItem('chapter',String(n));audio.currentTime=0;tick()}
// The dialog holds one choice box inside another. Its list opens in a layer of its own, beside the dialog.
function menu(label){kind=label;layers.innerHTML='<div role="dialog" aria-modal="true" aria-label="Choices" style="position:fixed;inset:100px;background:#eee"><div role="combobox" aria-haspopup="listbox" aria-expanded="false" style="width:300px;padding:12px"><label>Choose</label><span>Now</span><input role="combobox" aria-label="Choose" aria-expanded="false" size="1" style="opacity:0"></div></div>';
layers.querySelector('[role=combobox]').onmousedown=()=>layers.querySelector('[role=listbox]')?hideList():setTimeout(showList,120)}
function hideList(){layers.querySelector('[role=listbox]').parentElement.remove()}
onkeydown=e=>{if(e.key!=='Escape')return;if(layers.querySelector('[role=listbox]'))hideList();else{const open=layers.firstElementChild;setTimeout(()=>open?.remove(),225)}};
function showList(){const layer=document.createElement('div'),list=document.createElement('div');layer.style='position:fixed;top:170px;left:110px;width:300px;background:#ccc';list.setAttribute('role','listbox');layer.append(list);layers.append(layer);
const labels=kind==='Select track'?tracks:['1','1.5'];labels.forEach((v,i)=>{const row=document.createElement('div');row.setAttribute('role','option');row.tabIndex=-2;row.setAttribute('aria-posinset',i+1);row.setAttribute('aria-setsize',labels.length);row.textContent=v;
row.onclick=()=>{if(kind==='Select track')move(i);else{audio.playbackRate=Number(v);rate.textContent='Speed ('+v+'x)'} layers.replaceChildren()};list.append(row)})}
audio.onloadedmetadata=()=>{audio.currentTime=Number(localStorage.getItem('position')||0);tick()};
navigator.mediaSession.metadata=new MediaMetadata({title:'Amber'});
navigator.mediaSession.setActionHandler('play',()=>audio.play());
navigator.mediaSession.setActionHandler('pause',()=>audio.pause());
play.onclick=()=>audio.paused?audio.play():audio.pause();audio.onplay=audio.onpause=tick;audio.ontimeupdate=()=>{tick();if(!audio.paused)localStorage.setItem('position',String(audio.currentTime))};
document.getElementById('back').onclick=()=>audio.currentTime=Math.max(0,audio.currentTime-15);
document.getElementById('forward').onclick=()=>audio.currentTime+=15;
prev.onclick=()=>move(0);next.onclick=()=>move(1);position.oninput=()=>audio.currentTime=Number(position.value)-chapter*60;
</script>"""


def run():
    assert urlsplit(check.BASE).hostname == "127.0.0.1"
    api(SOURCE, {})
    await_root(lambda r:r["connected"], "Browser did not connect")
    count = len(ADDED)
    began = time.monotonic()
    first = check.sync(SOURCE, 600)
    assert (first["audiobooks"], first["added"], first["done"], first["unread"], first["error"]) == (count, count, count, 0, None), first
    assert first["page"] == len(PAGES) and first["last"]["synced_at"] and not first["last"]["failed_at"], first
    print(f"{count} books on {len(PAGES)} pages took {time.monotonic() - began:.0f} s.")
    # A second sync opens no cover and no menu again.
    began = time.monotonic()
    again = check.sync(SOURCE)
    assert (again["audiobooks"], again["added"], again["total"], again["error"]) == (count, 0, 0, None), again
    print(f"Syncing them again took {time.monotonic() - began:.0f} s.")
    available = next(entry for entry in api("/api/integrations")["available"] if entry["id"] == "librofm")
    assert available["last"]["synced_at"] >= first["last"]["synced_at"]
    books = api("/api/collection")["titles"]
    assert len(books) == count and len({b["address"] for b in books}) == count
    linked = {b["id"]: b for b in api("/api/collection?covers=links")["titles"]}
    for saved in books:
        assert linked[saved["id"]]["editions"][0]["details"]["cover"] is None
    with urlopen(check.BASE + linked[books[0]["id"]]["cover_url"], timeout=12) as picture:
        assert base64.b64encode(picture.read()).decode() == books[0]["editions"][0]["details"]["cover"]
    # Nothing on the pages names a recording, but each was added at a moment of its own.
    items = {when: item for item, when in ADDED.items()}
    assert {b["added_at"] for b in books} == set(items), [b["added_at"] for b in books]
    for saved in books:
        item, details = items[saved["added_at"]], saved["editions"][0]["details"]
        assert details.get("cover"), (item, "has no cover after the sync")
        assert right_cover(details["cover"], item), (item, "was given another picture")
    book = next(b for b in books if items[b["added_at"]] == ITEM)
    endpoint = "/api/collection/" + book["id"]
    api(endpoint + "/details", {"open": True})
    detail = next(b for b in api("/api/collection")["titles"] if b["id"] == book["id"])["editions"][0]["details"]
    assert detail["description"] == "A journey upriver." and detail["seconds"] == 4140 and detail["cover_source"] == "page", list(detail)
    assert right_cover(detail["cover"], ITEM), "The book's page gave another picture"
    assert detail["authors"] == ["Author One", "Author Three"] and detail["narrators"] == ["Reader Two"]
    assert [entry["label"] for entry in api(endpoint + "/contents")] == ["Opening", "River crossing"]
    path = urlsplit(book["address"]).path
    tones, quiet = catalog_audio(path, 13)
    assert tones == set(CATALOG_NOTES) and quiet, (tones, quiet)
    await_root(lambda r: r["state"] == "paused", "The last listener did not pause playback")
    paused = api(endpoint + "/player")
    assert paused["matched"] and not paused["playing"] and paused["chapter"] == "Opening"
    with urlopen(check.BASE + path, timeout=12) as listener:
        listener.read(2048)
        await_root(lambda r: r["state"] == "playing", "The second listen did not resume")
        for number, label in ((2, "River crossing"), (1, "Opening")):
            api(endpoint + "/chapter", {"number": number, "label": label})
            assert api(endpoint + "/player")["chapter"] == label
    await_root(lambda r: r["state"] == "paused", "The player did not pause after chapter selection")
    assert api(endpoint + "/speed", {"percent": 150})["percent"] == 150
    assert api(endpoint + "/seek", "next_chapter")["chapter"] == "River crossing"
    assert api(endpoint + "/seek", {"relative": 30})["timing"]["position_seconds"] >= 30
    assert paused["seek"] == {"scope": "book", "first": 0, "last": 60}
    assert api(endpoint + "/player")["seek"] == {"scope": "book", "first": 60, "last": 120}
    assert abs(api(endpoint + "/seek", {"book": 105})["timing"]["position_seconds"] - 45) <= 2
    assert api(endpoint + "/seek", "previous_chapter")["timing"]["position_seconds"] <= 2
    print("Purchased books passed pagination, distinct addresses, dates added, every cover, metadata, contents, audio, pause, speed and seek.")


def titles():
    return {b["id"]: (b["address"], b["editions"][0]["details"], b["editions"][0]["page_check"]) for b in api("/api/collection")["titles"]}


def broken(library):
    """A row that names no edition is left out, and a page that will not load ends the sync there. Nothing kept is lost."""
    before, listing = titles(), library.read_text(encoding="utf8")
    library.write_text(listing.replace(OTHER, "invalid"), encoding="utf8")
    odd = check.sync(SOURCE)
    assert (odd["unread"], odd["audiobooks"], odd["added"], odd["error"]) == (1, len(ADDED) - 1, 0, None), odd
    assert titles() == before, "A row that could not be read changed the catalog"
    library.write_text(listing.replace("rows=pages[page-1];", "rows=pages[page-1];if(page===2)location.replace('/menu');"), encoding="utf8")
    stopped = check.sync(SOURCE)
    assert stopped["signed_out"] and stopped["error"] and stopped["audiobooks"] == PAGE and stopped["last"]["failed_at"] and stopped["last"]["synced_at"], stopped
    assert titles() == before, "A partial scan changed the catalog"
    signed_out(library, listing)
    whole = check.sync(SOURCE)
    assert whole["audiobooks"] == len(ADDED) and not whole["last"]["failed_at"], whole
    print("An unreadable row and a page that would not load were reported, and every title stayed.")
    beside(library, listing)


def signed_out(library, listing):
    """The site's titles are kept and not offered, also after a restart of the page, until a parent has looked at the browser."""
    rows = api("/api/collection")["titles"]
    assert rows and all(b["editions"][0]["signed_out"] and not b["editions"][0]["copies"] for b in rows), rows[0]["editions"][0].keys()
    library.write_text(listing, encoding="utf8")
    check.gesture("view_present")
    until = time.monotonic() + 180  # a minute after the parent's last look, at Opry's next round
    while not all(b["editions"][0]["copies"] for b in api("/api/collection")["titles"]):
        assert time.monotonic() < until, "The library did not come back by itself"
        time.sleep(2)
    while api(SOURCE + "/sync")["running"]:
        time.sleep(1)
    print("A signed-out library's titles were hidden and came back by themselves.")


def beside(library, listing):
    """A book is bought while another plays. The sync reads it, with its cover, and the playing book never stops."""
    import check_tabs

    new = "9780000009999"
    (library.parent.parent / "covers" / (new + ".svg")).write_text((library.parent.parent / "covers" / (MORE[0] + ".svg")).read_text(encoding="utf8"), encoding="utf8")
    playing = next(b for b in api("/api/collection")["titles"] if b["added_at"] == ADDED[ITEM])
    library.write_text(listing.replace(f'["{OTHER}"', f'["{OTHER}", "{new}"'), encoding="utf8")
    states = []
    with check_tabs.held(playing):
        check_tabs.until(lambda: check_tabs.lane_state(playing, "playing"), "The title did not start", 40)
        found = check.sync(SOURCE, watch=lambda: states.append(check_tabs.lane_state(playing, "playing")))
        assert (found["added"], found["done"], found["error"]) == (1, 1, None), found
    assert states and all(states), states
    assert sum(bool(b["editions"][0]["details"].get("cover")) for b in api("/api/collection")["titles"]) == len(ADDED) + 1
    library.write_text(listing, encoding="utf8")
    print("A new book and its cover were read while another title played on.")
