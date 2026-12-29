"""Exercise a shop's library and its sheet-based player through a private HTTPS site and a software speaker.

The pages reproduce a signed-in storefront's custom elements with shadow trees, sheets
that hide the rest of the page while open, buttons without addresses, and a last page whose way on leads nowhere.
"""
import base64
import json
import pathlib
import subprocess
import sys
import time
from urllib.parse import urlsplit
from urllib.request import urlopen

import check
from check import CATALOG_NOTES, api, await_root, catalog_audio

HOST = "www.audible.com"
SOURCE = "/api/integrations/audible"
ITEM, OTHER, GONE = "B000000001", "B000000002", "166206375X"
LONG = "Amber: A Tale of the River"
MORE = [f"B0000001{n:02}" for n in range(14)]
PAGES = [[ITEM, *MORE[:9]], [OTHER, GONE, *MORE[9:]]]
NAMES = {ITEM: LONG, OTHER: "Amber", GONE: "Withdrawn", **{item: f"Book {n}" for n, item in enumerate(MORE)}}

# Without the shop's own query, a visitor from another country is sent to that country's store.
HANDLER = """
from urllib.parse import urlsplit
class Shop(SimpleHTTPRequestHandler):
    def do_GET(self):
        at = urlsplit(self.path)
        held = 'ipRedirectOverride=true&overrideBaseCountry=true' in at.query
        if at.path.startswith(('/library/', '/pd/')) and not held:
            return self.send('https://www.audible.com/elsewhere')
        if at.path.startswith('/pd/') and at.path.count('/') == 2:
            return self.send('/pd/Amber-Audiobook/' + at.path.rsplit('/', 1)[1] + '?' + at.query)
        super().do_GET()
    def send(self, where):
        self.send_response(302)
        self.send_header('Location', where)
        self.end_headers()
    def end_headers(self):
        self.send_header('Cache-Control', 'no-store')
        super().end_headers()
"""


def colours(item):
    """Two bands that tell this book's cover from every other."""
    n = list(NAMES).index(item)
    steps = [(30, 80, 130, 180, 230)[n // 5 ** place % 5] for place in range(2)]
    return (steps[0], steps[1], 60), (steps[1], 60, 260 - steps[0])


def right_cover(encoded, item):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-vf", "scale=8:8:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"],
                         input=base64.b64decode(encoded), stdout=subprocess.PIPE, check=True).stdout
    seen = [tuple(raw[(row * 8 + 1) * 3:][:3]) for row in (2, 5)]
    return all(abs(a - b) <= 14 for found, meant in zip(seen, colours(item)) for a, b in zip(found, meant))


ELEMENTS = """<script>
// Elements of the shop's own: what they show is in a shadow tree, and what they are given is slotted into it.
const make=(name,html,ready)=>customElements.define(name,class extends HTMLElement{connectedCallback(){if(this.shadowRoot)return;
this.attachShadow({mode:'open'}).innerHTML=html;ready?.(this)}});
make('adbl-icon','<div aria-hidden="true">*</div>');
make('adbl-icon-button','<button id="container" type="button"><div id="border"></div></button>',host=>{const icon=document.createElement('adbl-icon');
const name=()=>icon.setAttribute('aria-label',host.getAttribute('aria-label'));name();new MutationObserver(name).observe(host,{attributes:true});
host.shadowRoot.querySelector('button').append(icon);host.removeAttribute('title')});
make('adbl-button','<button id="container" type="button"><slot name="start"></slot><slot></slot></button>');
const SHEET='<style>dialog{visibility:hidden;opacity:0;transition:opacity .2s,visibility .2s;display:block;position:fixed;top:40px;left:40px;width:360px;height:500px;overflow:auto;border:0;background:#eee}dialog[open]{visibility:visible;opacity:1}</style>';
make('adbl-bottom-sheet',SHEET+'<dialog><div id="top"><button aria-label="Close">x</button></div><div id="content" tabindex="0"><slot></slot></div></dialog>',host=>{
const sheet=host.shadowRoot.querySelector('dialog');host.show=()=>sheet.showModal();host.hide=()=>sheet.close();host.shadowRoot.querySelector('[aria-label=Close]').onclick=host.hide});
make('adbl-dialog',SHEET+'<dialog><slot></slot></dialog>',host=>{const sheet=host.shadowRoot.querySelector('dialog');host.show=()=>sheet.showModal();host.hide=()=>sheet.close();
sheet.oncancel=e=>e.preventDefault()});
make('adbl-radio-button','<div id="container"><label><input role="presentation" type="radio" style="opacity:0;position:absolute"><div><span id="radio" role="radio" tabindex="-1" style="display:inline-block;width:12px;height:12px;border:1px solid"></span></div><span><slot></slot></span></label></div>',
host=>host.shadowRoot.querySelector('input').onchange=()=>host.dispatchEvent(new Event('chosen',{bubbles:true})));
make('adbl-product-metadata','<div role="list"><slot></slot></div>');
make('adbl-text-block','<div><div><slot></slot></div><adbl-button>Show less</adbl-button></div>');
</script>"""


def shelf():
    rows = {item: {"title": NAMES[item], "plays": item != GONE} for item in NAMES}
    return f"""<!doctype html><html lang="en"><meta charset="utf-8"><title>My Library</title>{ELEMENTS}
<style>body{{margin:0;font:16px sans-serif}}.row-wrap{{margin-left:132px}}.row{{display:flex;margin-left:-12px;height:180px;border-bottom:1px solid #ccc}}.row-body{{display:flex;flex:1}}ul{{list-style:none}}h3{{font-size:10px}}.row img{{display:block;pointer-events:none}}.row a:has(img){{display:block;overflow:hidden;border-radius:12px}}</style>
<header><a href="/">Home</a> <a href="/library/audiobooks?ref=nav">Library</a></header><div role="main"><h1>Library</h1><div id="rows"></div><div id="pager"></div></div><script>
const pages={json.dumps(PAGES)}, about={json.dumps(rows)}, asked=Number(new URLSearchParams(location.search).get('page')||1);
const page=Math.min(asked,pages.length), track='?ref_pageloadid=none';
const button=(name,hidden)=>'<span'+(hidden?' style="display:none"':'')+'><button>'+name+'</button></span>';
const row=id=>{{const book='/pd/Some-Audiobook/'+id+track;return '<div class="row-wrap" tabindex="-1"><div class="row" id="adbl-library-content-row-'+id+'"><div><div><a href="'+book+'"><img width="120" height="120" src="/covers/'+id+'.svg" alt="'+about[id].title+' By Author One"></a></div></div>'
+'<div class="row-body" tabindex="-1"><div><span><ul><li><a href="'+book+'"><span>'+about[id].title+'</span></a></li><li><span>By: <a href="/author/B00AUTHOR1'+track+'">Author One</a></span></li><li><span>Narrated by: <a href="/search?searchNarrator=x">Reader One</a></span></li>'
+'<li><div role="radiogroup"><h3>interactive rating stars</h3><span role="radio" aria-label="Pretty good"></span></div></li></ul></span><p>A long day.</p></div>'
+'<div><div>'+button(about[id].plays?'Listen now':'Unavailable')+'</div>'+button('Add to favorites')+button('Mark as finished')+button('Remove from favorites',true)+'</div></div></div></div>'}};
const draw=ids=>document.getElementById('rows').insertAdjacentHTML('beforeend',ids.map(row).join(''));
const ids=pages[page-1], half=Math.ceil(ids.length/2), to=(n,name)=>'<a href="/library/audiobooks?page='+n+'">'+name+'</a> ';
draw(ids.slice(0,half));
// The rest arrives a moment later, with the way to the other pages. The last one still offers a way on.
setTimeout(()=>{{draw(ids.slice(half));document.getElementById('pager').innerHTML='<a aria-disabled="'+(page===1)+'" href="/library/audiobooks?page='+(page-1)+'">Go back a page</a> '
+pages.map((_,i)=>i+1===page?'<span>'+page+'</span> ':to(i+1,i+1)).join('')+(page===pages.length?'<a aria-disabled="true" href="/library/audiobooks?page='+(page+1)+'">Go forward a page</a>':'')}},500);
</script>"""


def book_page(item):
    # Keep the cover's own panel in Chrome's accessibility tree, as on the shop's page.
    # Without tabindex Chrome drops the div and reports the entire main region at the picture.
    term = '<div role="group"><div role="term" style="text-transform:uppercase">{}</div><div role="group">{}</div></div>'
    who = [term.format("By", '<div role="definition"><a href="/author/a">Author One</a></div><div role="definition"><a href="/author/b">Author Two</a></div>'),
           term.format("Narrated by", '<div role="definition"><a href="/search?searchNarrator=r">Reader Two</a></div>')]
    facts = [term.format(*pair) for pair in (("Release date", "02-08-12"), ("Language", "English"), ("Length", "1 hr and 9 mins"))]
    other = '<a href="/pd/Book/B000000100"><img width="240" height="240" src="/covers/B000000100.svg" alt="Amber Returns Audiobook By Author One cover art"></a>'
    return f"""<!doctype html><html lang="en"><meta charset="utf-8"><title>Amber Audiobook</title>{ELEMENTS}<header><a href="/">Home</a> By <a href="/x">the shop</a><a href="/credits">1 CREDIT</a></header>
<div role="main"><div tabindex="-1" style="width:256px"><img style="display:block;pointer-events:none" width="256" height="256" alt="Amber Audiobook By Author One cover art" src="/covers/{item}.svg"></div><h1>Amber</h1><h2>A Tale of the River</h2>
<adbl-product-metadata aria-label="Product details">{''.join(who)}<a aria-label="4.5 out of 5 stars, based on 103 ratings." href="#reviews"><span aria-hidden="true">103 ratings</span></a></adbl-product-metadata>
<adbl-button>Play</adbl-button><div role="heading" aria-level="2">Summary</div><adbl-text-block><p>A journey upriver.</p><p>With <b>friends</b>.</p><p>©2008 Author One (P)2012 House</p></adbl-text-block>
<adbl-product-metadata>{''.join(facts)}</adbl-product-metadata>{other}<h3>Amber Returns</h3><div style="height:1600px">By: <a href="/author/c">Other Writer</a><span>1 CREDIT</span></div></div>"""


PLAYER = """<!doctype html><html lang="en"><meta charset="utf-8"><title>Audible Cloud Player</title>ELEMENTS<style>body{font:16px sans-serif}.row{display:flex;gap:12px}</style>
<div role="main"><adbl-dialog id="conflict"><h2>Another device is active</h2><div>Phone is streaming right now.</div><adbl-button id="here">Listen on this device</adbl-button><adbl-button>Upgrade to Premium Family</adbl-button></adbl-dialog>
<img width="180" height="180" src="/cover.svg" alt="Audiobook Cover"><div id="caption"></div>
<span><input id="seek" aria-label="Seek position" type="range" min="0" max="60" step="0.001" value="0"></span>
<div><div id="at">0:00</div><div id="total">2m left</div><div id="left">-1:00</div></div>
<div class="row"><adbl-icon-button id="prev" aria-label="Previous Section"></adbl-icon-button><adbl-icon-button id="back" aria-label="Skip back 30 seconds"></adbl-icon-button>
<adbl-icon-button id="play" aria-label="Play"></adbl-icon-button><adbl-icon-button id="on" aria-label="Skip forward 30 seconds"></adbl-icon-button><adbl-icon-button id="next" aria-label="Next Section"></adbl-icon-button></div>
<div class="row"><adbl-button id="speed" aria-label="Speed"><div><div id="rate">1.0x</div><div>Speed</div></div></adbl-button><adbl-button id="chapters" aria-label="Chapters"><div>Chapters</div></adbl-button><adbl-button>Add a Bookmark</adbl-button></div>
<adbl-bottom-sheet id="speeds"><div><div>Speed</div><fieldset role="radiogroup" id="rates"></fieldset></div></adbl-bottom-sheet>
<adbl-bottom-sheet id="list"><div><div>Chapters</div><div role="list" aria-label="Chapters" id="sections"></div></div></adbl-bottom-sheet></div>
<script>
const el=id=>document.getElementById(id), audio=new Audio(), item=new URLSearchParams(location.search).get('asin');
const names=['Opening Credits','Chapter 1','Chapter 2'], kept='place-'+item, clock=s=>Math.floor(s/60)+':'+String(Math.floor(s%60)).padStart(2,'0');
let [chapter,from]=JSON.parse(localStorage.getItem(kept)||'[0,0]');
function tick(){const at=audio.currentTime;el('caption').textContent=names[chapter];el('seek').value=at;el('at').textContent=clock(at);el('left').textContent='-'+clock(Math.max(0,60-at));
el('play').setAttribute('aria-label',audio.paused?'Play':'Pause');if(!audio.paused)localStorage.setItem(kept,JSON.stringify([chapter,at]))}
function say(){navigator.mediaSession.metadata=new MediaMetadata({title:'Amber',artist:names[chapter]})}
function go(n,at){chapter=Math.min(names.length-1,Math.max(0,n));audio.currentTime=at;say();localStorage.setItem(kept,JSON.stringify([chapter,at]));tick()}
const jump=by=>{const to=audio.currentTime+by;to<0&&chapter?go(chapter-1,60+to):to>60&&chapter+1<names.length?go(chapter+1,to-60):go(chapter,Math.min(60,Math.max(0,to)))};
const fill=()=>{el('sections').innerHTML='';names.forEach((name,i)=>{const row=document.createElement('div');row.setAttribute('role','listitem');
row.innerHTML='<button style="display:block"'+(i===chapter?' aria-current="true"':'')+'><span>'+name+'</span><span>1:00</span></button>';
// The player plays on by itself from a chosen chapter.
row.firstChild.onclick=()=>{go(i,0);el('list').hide();audio.play()};el('sections').append(row)})};
for(const rate of ['0.5','1.0','1.5','2.0']){const one=document.createElement('adbl-radio-button');one.append(rate,'x');one.addEventListener('chosen',()=>{audio.playbackRate=Number(rate);el('rate').replaceChildren(rate,'x')});el('rates').append(one)}
el('speed').onclick=()=>el('speeds').show();el('chapters').onclick=()=>{
  el('list').show();
  // On reopening, the list itself is visible before its last chapter returns.
  const old=el('sections').lastChild;
  if(old)old.remove();
  setTimeout(fill,old?750:250);
};
el('play').onclick=()=>audio.paused?audio.play():audio.pause();audio.onplay=audio.onpause=audio.ontimeupdate=tick;audio.onended=()=>{if(chapter+1<names.length){go(chapter+1,0);audio.play()}};
el('back').onclick=()=>jump(-30);el('on').onclick=()=>jump(30);el('next').onclick=()=>go(chapter+1,0);el('prev').onclick=()=>audio.currentTime>3?go(chapter,0):go(chapter-1,0);
navigator.mediaSession.setActionHandler('play',()=>audio.play());navigator.mediaSession.setActionHandler('pause',()=>audio.pause());
// Another device of the account begins to play: this one stops and asks.
let asked=false;setInterval(async()=>{const busy=(await fetch('/busy')).ok;if(busy&&!asked&&!audio.paused){asked=true;audio.pause();el('conflict').show()}},500);
el('here').onclick=()=>{fetch('/pressed-for-the-parent');asked=false;el('conflict').hide();audio.play()};
say();tick();fetch('/tone.wav').then(r=>r.blob()).then(blob=>{audio.src=URL.createObjectURL(blob);audio.onloadedmetadata=()=>{audio.currentTime=from;tick()}});
</script>"""


def write_fixture(pages):
    (pages / "covers").mkdir(exist_ok=True)
    for item in NAMES:
        top, bottom = colours(item)
        (pages / "covers" / (item + ".svg")).write_text(f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect width="100" height="50" fill="rgb{top}"/>
<rect y="50" width="100" height="50" fill="rgb{bottom}"/><circle cx="70" cy="50" r="18" fill="#fff"/></svg>""", encoding="utf8")
    (pages / "library").mkdir()
    (pages / "library/audiobooks").write_text(shelf(), encoding="utf8")
    (pages / "pd/Amber-Audiobook").mkdir(parents=True)
    for item in (ITEM, OTHER):
        (pages / "pd/Amber-Audiobook" / item).write_text(book_page(item), encoding="utf8")
    (pages / "webplayer").write_text(PLAYER.replace("ELEMENTS", ELEMENTS), encoding="utf8")
    (pages / "elsewhere").write_text("<!doctype html><h1>Another country's store</h1>", encoding="utf8")


def library():
    api(SOURCE, {"store": "us"})
    await_root(lambda r: r["connected"], "Browser did not connect")
    count, began = len(NAMES) - 1, time.monotonic()
    first = check.sync(SOURCE)
    assert (first["audiobooks"], first["added"], first["done"], first["unread"], first["error"]) == (count, count, count, 0, None), first
    assert first["page"] == len(PAGES), first
    print(f"{count} books on {len(PAGES)} pages took {time.monotonic() - began:.0f} s.")
    again = check.sync(SOURCE)
    assert (again["audiobooks"], again["added"], again["total"], again["error"]) == (count, 0, 0, None), again
    books = {b["title"]: b for b in api("/api/collection")["titles"]}
    assert set(books) == set(NAMES.values()) - {"Withdrawn"}, sorted(books)
    for item, name in NAMES.items():
        if item != GONE:
            details = books[name]["editions"][0]["details"]
            assert (details["authors"], details["narrators"]) == (["Author One"], ["Reader One"])
            assert right_cover(books[name]["editions"][0]["details"]["cover"], item), (name, "was given another picture")
    return books[LONG]


def details(book):
    endpoint = "/api/collection/" + book["id"]
    api(endpoint + "/details", {"open": True})
    found = next(b for b in api("/api/collection")["titles"] if b["id"] == book["id"])["editions"][0]["details"]
    assert (found["description"], found["seconds"], found["cover_source"]) == ("A journey upriver.\n\nWith\n\nfriends", 4140, "page") or (
        "A journey upriver." in found["description"] and "friends" in found["description"] and "©" not in found["description"]
        and (found["seconds"], found["cover_source"]) == (4140, "page")), {k: v for k, v in found.items() if k != "cover"}
    assert (found["authors"], found["narrators"]) == (["Author One", "Author Two"], ["Reader Two"]), (found["authors"], found["narrators"])
    assert right_cover(found["cover"], ITEM), "The book's page gave another picture"
    assert [(e["label"], e["duration_seconds"]) for e in api(endpoint + "/contents")] == [("Opening Credits", 60), ("Chapter 1", 60), ("Chapter 2", 60)]
    return endpoint


def playing(book, endpoint):
    path = urlsplit(book["address"]).path
    tones, quiet = catalog_audio(path, 13)
    assert tones == set(CATALOG_NOTES) and quiet, (tones, quiet)
    await_root(lambda r: r["state"] == "paused", "The last listener did not pause playback")
    paused = api(endpoint + "/player")
    assert paused["matched"] and not paused["playing"] and paused["chapter"] == "Opening Credits" and paused["timing"]["position_seconds"] > 3, paused
    assert api(endpoint + "/seek", {"relative": 30})["timing"]["position_seconds"] >= 30
    assert api(endpoint + "/seek", "previous_chapter")["timing"]["position_seconds"] <= 2
    assert api(endpoint + "/seek", "next_chapter")["chapter"] == "Chapter 1"
    assert api(endpoint + "/seek", {"relative": -30})["chapter"] == "Opening Credits", "A jump back crosses into the chapter before"
    assert not api(endpoint + "/player")["playing"], "A jump while paused began to play"
    speed = api(endpoint + "/speed", {"percent": 150})
    assert speed["percent"] == 150 and speed["choices"] == [50, 100, 150, 200], speed
    assert api(endpoint + "/speed", {"percent": 100})["percent"] == 100
    with urlopen(check.BASE + path, timeout=12) as listener:
        listener.read(2048)
        await_root(lambda r: r["state"] == "playing", "The second listen did not resume")
        for number, label in ((3, "Chapter 2"), (2, "Chapter 1")):
            api(endpoint + "/chapter", {"number": number, "label": label})
            now = api(endpoint + "/player")
            assert now["chapter"] == label and now["playing"], now
    await_root(lambda r: r["state"] == "paused", "The player did not pause after a chapter was chosen")
    return path


def elsewhere(pages, path, endpoint):
    """The account is heard on another device. Opry goes silent and leaves the question to a parent."""
    with urlopen(check.BASE + path, timeout=12) as listener:
        listener.read(2048)
        await_root(lambda r: r["state"] == "playing", "The title did not start")
        (pages / "busy").write_text("", encoding="utf8")
        until = time.monotonic() + 15
        while not (state := api(endpoint + "/player")).get("away"):
            assert time.monotonic() < until, state
            time.sleep(.5)
        assert not state["matched"], state
        time.sleep(6)
        assert api(endpoint + "/player").get("away"), "Opry answered the other device's question"
    (pages / "busy").unlink()


def run(pages):
    assert urlsplit(check.BASE).hostname == "127.0.0.1"
    book = library()
    print("The library, its covers and its last page were read.")
    endpoint = details(book)
    print("The book's page and its contents were read.")
    path = playing(book, endpoint)
    print("Sound, pause, place, skips, chapters and speed worked.")
    elsewhere(pages, path, endpoint)
    print("Another device's turn left Opry silent.")


if __name__ == "__main__":
    run(pathlib.Path(sys.argv[1]))
