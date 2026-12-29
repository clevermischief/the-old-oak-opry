"""Verify one permanent stream across two copies with a disposable browser and visible transport controls."""
from pathlib import Path
from urllib.parse import urlsplit
import array
import base64
import math
import subprocess
import tempfile
import time
import urllib.request
import urllib.error
import wave
import check
from check import api, await_root, frequencies, local_page
from check_catalog import HOST, PRESET
import check_catalog

def sync():
    """Sync, then let Opry finish reading each book by itself, as it does with the phone put away."""
    result=check_catalog.sync()
    deadline=time.monotonic()+90
    while time.monotonic()<deadline:
        reading=api("/api/library/reading")
        if not reading["running"]:
            return result
        time.sleep(0.3)
    raise AssertionError("Reading the books after a sync never ended")

def write(folder, path, body):
    file=folder/path.lstrip("/")
    file.parent.mkdir(parents=True,exist_ok=True)
    file.write_text(body,encoding="utf8")

def inventory(folder, north, south):
    groups, rows=[],[]
    for place, available in [("North",north),("South",south)]:
        # One library shows its logo as an image in its heading, the other as a named drawing beside it.
        drawn = f'<canvas class="logo" aria-label="Logo for “{place}”" width="48" height="48"></canvas>' if place == "South" else ""
        pictured = f'<img width="40" height="40" src="/art.svg" alt="{place} logo">' if place == "North" else ""
        groups.append(f'<div role="group" style="width:300px;height:192px;background:linear-gradient(120deg,#178ab0 65%,#c63544 65%)">{drawn}<h2 aria-label="{place}">{pictured}{place}</h2>'
                      f'<button>Library Card: Private at {place}</button><p>{int(available)} of 15 loans</p></div>')
        if available:
            rows.append(f'<div role="group" aria-label="Library: {place}"><a href="/shelf/cover/county/780">Audiobook: Amber, by A. Reed</a>'
                        f'<a href="/shelf/journey/780">Journey</a><a href="/shelf/loans/{place}-780/return">Due in {12 if place=="North" else 4} days</a></div>')
    paint = ('<script>for(const c of document.querySelectorAll("canvas.logo")){const p=c.getContext("2d");p.fillStyle="#264";p.fillRect(0,0,48,48);'
             'p.fillStyle="#fc3";p.fillRect(12,12,24,24);}</script>')
    write(folder,"cards",'<meta charset="utf-8"><p>You have two cards at two libraries.</p>'+"".join(groups)+paint)
    write(folder,"shelf/loans","<h1>Loans</h1>"+("".join(rows) or "<p>No loans.</p>"))

def player(folder,place,run_id):
    # Load the generated recording as a seekable blob. The fixture HTTP server serves whole files.
    marker="Cards" if place=="North" else "Libraries"
    write(folder,f"listen/{place}/780",f'<title>Audio player - Open: Amber</title><p>You are in navigating mode. Amber, A. Reed .</p><h2>{marker}</h2>'
          '<button id="launch" hidden onclick="a.paused?a.play():a.pause()">Play</button><p id="elapsed"></p><p id="remaining"></p>'
          '<button id="speed" aria-describedby="rateLabel" onclick="rates.hidden=false;this.hidden=true">Playback Speed</button>'
          '<span id="rateLabel">Normal speed</span><section id="rates" hidden><h2>Playback Speed</h2>'
          '<p>5-percent increments, between 0.6 and 3.0.</p><input aria-label="Fine-tune playback speed" type="range" '
          'min="0.6" max="3" step="0.05" value="1" oninput="a.playbackRate=this.valueAsNumber;rateLabel.textContent=this.valueAsNumber===1?'
          '\'Normal speed\':this.value+\' times\'"></section><script>document.addEventListener("keydown",e=>{if(e.key==="Escape"){rates.hidden=true;speed.hidden=false;toc.hidden=true;chap.hidden=false;}});</script>'
          '<button id="chap" onclick="toc.hidden=false;this.hidden=true">Middle . TABLE OF CONTENTS</button>'
          '<section id="toc" hidden><h2>Contents</h2><ul aria-setsize="3">'
          '<li aria-posinset="1" aria-setsize="3"><button>Opening</button><button>0 minutes</button></li>'
          '<li aria-posinset="2" aria-setsize="3"><button>Middle</button><button>4 minutes one second</button></li>'
          '<li aria-posinset="3" aria-setsize="3"><button>Finale</button><button>4 minutes 50 seconds</button></li></ul></section>'
          f'<audio id="a"></audio><script>const key="position-{run_id}";'
          'const resume=Number(localStorage.getItem(key)||0);let ready=false;const begin=()=>{ready=true;launch.hidden=false;};a.addEventListener("loadedmetadata",()=>{if(resume>0){a.addEventListener("seeked",begin,{once:true});a.currentTime=resume;}else begin();});'
          'a.addEventListener("timeupdate",()=>{const t=Math.floor(a.currentTime);chap.textContent=(t>=50?"Finale":t>=1?"Middle":"Opening")+" . TABLE OF CONTENTS";elapsed.textContent=(240+t)+" seconds elapsed";remaining.textContent=(60-t)+" seconds remaining";});'
          'a.onplay=()=>launch.textContent="Pause";a.onpause=()=>launch.textContent="Play";const save=()=>{if(ready && a.currentTime>0)localStorage.setItem(key,a.currentTime);};a.addEventListener("timeupdate",save);a.addEventListener("pause",save);'
          'fetch("/audio.wav").then(r=>r.blob()).then(blob=>{a.src=URL.createObjectURL(blob);});navigator.mediaSession.metadata=new MediaMetadata({title:"Amber"});'
          'navigator.mediaSession.setActionHandler("play",()=>a.play());navigator.mediaSession.setActionHandler("pause",()=>a.pause());</script>')

def setup(folder):
    write(folder,"art.svg",'<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect width="64" height="64" fill="#392"/><circle cx="32" cy="32" r="20" fill="#dc4"/></svg>')
    write(folder,"blank.svg",'<svg xmlns="http://www.w3.org/2000/svg" width="56" height="57"><rect width="56" height="57" fill="#f7f7f7"/></svg>')
    write(folder,"shelf/cover/county/780",'<meta charset="utf-8"><img alt="Cover of Amber" width="56" height="57" src="/blank.svg">'
          '<img alt="Audiobook: \'Amber\'. Cover image." width="160" height="160" src="/blank.svg" id="main-cover">'
          '<h1>Amber</h1><a href="#borrow">Borrow</a><p>A cat who <i>can</i> talk.</p><ul><li>Nine lives</li></ul><p>•</p><p>He travels  in time.</p><h2>Reviews</h2><p>Not about the book.</p>'
          '<table><tr><th scope="row">FORMAT</th><td>Audiobook</td></tr><tr><th scope="row">AUTHOR</th><td>A. Reed</td></tr>'
          '<tr><th scope="row">NARRATOR</th><td id="narrators"></td></tr>'
          '<tr><th scope="row">EDITION</th><td>Unabridged</td></tr><tr><th scope="row">DURATION</th><td>1 hour (approx.)</td></tr></table>'
          '<script>setTimeout(()=>{for(const n of ["Sam Hull","Lee Dee"]){const a=document.createElement("a");'
          'a.href="#cast";a.textContent=n;document.getElementById("narrators").append(a);}},1200);</script>')
    with wave.open(str(folder/"audio.wav"),"wb") as output:
        output.setparams((1,2,8000,0,"NONE",""))
        def tone(hz):
            return array.array("h",(int(4000*math.sin(2*math.pi*hz*i/8000)) for i in range(8000))).tobytes()
        output.writeframes(tone(440)*4+tone(660)*56)
    run_id=time.time_ns()
    for place in ["North","South"]:
        player(folder,place,run_id)

def book():
    return next(b for b in api("/api/collection")["titles"] if b["title"]=="Amber" and b["editions"][0]["source"]==PRESET["name"])

def check_artwork(folder, b):
    path = "/api/collection/"+b["id"]+"/details"
    def refresh():
        request = urllib.request.Request(check.BASE+path, b'{"open":true}', {"Content-Type":"application/json"})
        with urllib.request.urlopen(request, timeout=20) as response:
            return response.headers.get("opry-cover-read")
    original = b["editions"][0]["details"]["cover"]
    assert refresh() == "no" and book()["editions"][0]["details"]["cover"] == original, "A blank crop was accepted"
    detail = folder/"shelf/cover/county/780"
    with detail.open("a", encoding="utf8") as out:
        out.write('<script>setTimeout(()=>document.getElementById("main-cover").src="/art.svg",1800)</script>')
    sync()
    assert refresh() == "yes"
    page = detail.read_text(encoding="utf8")
    before = book()["editions"][0]
    assert before["page_check"]["last_verified"] and before["details"]["description"]
    try:
        detail.write_text(page.replace("<h1>Amber</h1>","<h1>New details layout</h1>"), encoding="utf8")
        sync()
        assert refresh() == "yes"
        changed = book()["editions"][0]
        assert changed["page_check"]["missing"] == ["description"] and changed["details"]["description"] == before["details"]["description"]
    finally:
        detail.write_text(page,encoding="utf8")
    sync()
    assert refresh() == "yes" and not book()["editions"][0]["page_check"]["missing"]
    encoded = book()["editions"][0]["details"]["cover"]
    raw = subprocess.check_output(["ffmpeg","-v","error","-i","pipe:0","-f","rawvideo","-pix_fmt","rgb24","pipe:1"],
                                  input=base64.b64decode(encoded))
    assert len(raw) == 160*160*3 and max(raw)-min(raw) > 30, "The painted primary cover was not saved"

def hear(path,seconds=12,*,resumed=False):
    # Only the opening four seconds carry the lower note. The speaker hears the switch.
    with urllib.request.urlopen(urllib.request.Request(check.BASE+path,method="HEAD"),timeout=3) as reply:
        assert reply.status==200 and "Content-Length" not in reply.headers
    notes,_=frequencies(path,seconds)
    assert 660 in notes and ((440 in notes) != resumed), f"Unexpected audio segment for resume={resumed}, notes={notes}"
    await_root(lambda r:r["state"]=="paused","The selected player did not pause after disconnect")
    # The title has a tab of its own. The page that played is that tab's.
    lane=api("/api/browser/sessions")[0]["id"]
    view=api("/api/library/action?session="+lane,"inspect")
    markers={"cards","libraries"}.intersection(view["labels"])
    assert len(markers)==1, "The playing copy could not be identified"
    return view["player"]["position_seconds"],markers.pop()

def paused_book(b):
    deadline=time.monotonic()+6
    while time.monotonic()<deadline:
        state=api("/api/collection/"+b["id"]+"/player")
        if state.get("matched") and state.get("playing") is False and (state.get("timing") or {}).get("scope")=="book":
            return state
        time.sleep(0.15)
    raise AssertionError("The selected book never confirmed a paused book clock")


def check_speed(b, observed):
    base="/api/collection/"+b["id"]
    assert observed["speed_percent"]==100
    limits=api(base+"/speed",{})
    assert [limits[k] for k in ("min_percent","max_percent","step_percent")]==[60,300,5]
    for percent in [115,60,300,100]:
        assert api(base+"/speed",{"percent":percent})["percent"]==percent
        state=api(base+"/player")
        assert state["speed_percent"]==percent and not state["playing"] and state["timing"]==observed["timing"]
    # The source clock must advance at the new rate while a speaker holds the title stream.
    with urllib.request.urlopen(check.BASE+urlsplit(b["address"]).path,timeout=12) as stream:
        assert stream.read(1)
        await_root(lambda r:r["state"]=="playing","Source did not resume for the speed trial")
        try:
            assert api(base+"/speed",{"percent":200})["percent"]==200
            start=api(base+"/player")
            time.sleep(3.5)
            finish=api(base+"/player")
            advanced=finish["timing"]["position_seconds"]-start["timing"]["position_seconds"]
            assert start["playing"] and finish["playing"] and 5<=advanced<=10, f"Wrong source-clock advance at double speed: {advanced}"
        finally:
            api(base+"/speed",{"percent":100})
    await_root(lambda r:r["state"]=="paused","The speed trial did not pause after disconnect")
    assert api(base+"/seek",{"book":observed["timing"]["position_seconds"]})["confirmed"]
    try:
        api(base+"/speed",{"percent":117})
    except urllib.error.HTTPError as error:
        assert error.code==400 and api(base+"/player")["speed_percent"]==100
    else:
        raise AssertionError("The player accepted an unsupported speed")


def check_seeking(b, observed):
    endpoint="/api/collection/"+b["id"]+"/seek"
    before=observed["timing"]["position_seconds"]
    assert observed["seek"]["first"] <= before < observed["seek"]["last"]
    for target,expected in [({"relative":30},before+30),({"relative":-30},before),({"book":before+2},before+2),({"book":before},before)]:
        result=api(endpoint,target)
        assert result["confirmed"] and abs(result["timing"]["position_seconds"]-expected)<=1
    try:
        api(endpoint,{"book":301})
    except urllib.error.HTTPError as error:
        assert error.code==409
    else:
        raise AssertionError("An unreachable time was accepted")

def run():
    with tempfile.TemporaryDirectory() as tmp:
        folder=Path(tmp)
        setup(folder)
        inventory(folder,True,True)
        with local_page("opry-library-fixture",folder,clean_routes=True):
            setup_file = {**PRESET, "catalog":{**PRESET["catalog"], "checkout_includes_recording":True}}
            api("/api/library",setup_file,"PUT")
            # On a fresh stack the browser source dials in a moment after it is made.
            await_root(lambda r: r["connected"], "Browser source did not connect")
            sync()
            b=book()
            # The sync alone brings the cover, the description and the contents.
            entries=api("/api/collection/"+b["id"]+"/contents")
            assert [e["label"] for e in entries]==["Opening","Middle","Finale"], entries
            assert b["editions"][0]["details"]["description"], b["editions"][0]["details"]
            assert {c["library"] for c in b["editions"][0]["copies"]}=={"North","South"}
            assert b["editions"][0]["details"]["authors"]==["A. Reed"]
            cards=api("/api/collection")["libraries"]
            assert all(l["art"].startswith("/9j/") and len(l.get("colors",[]))==2 for l in cards)
            check_artwork(folder,b)
            d=book()["editions"][0]["details"]
            assert d["narrators"]==["Sam Hull","Lee Dee"] and d["seconds"]==3600 and d["approximate"] and d["edition"]=="Unabridged" and d["cover"].startswith("/9j/")
            assert d["description"]=="A cat who can talk.\n\n• Nine lives\n\nHe travels in time.", d.get("description")
            path=urlsplit(b["address"]).path
            first,first_copy=hear(path)
            observed=paused_book(b)
            assert observed["timing"]["duration_seconds"]==300 and abs(observed["timing"]["position_seconds"]-240-first)<=1
            exact=book()["editions"][0]["details"]
            assert exact["seconds"]==300 and not exact["approximate"], "the player's clock did not give the book its exact length"
            check_speed(b,observed)
            check_seeking(b,observed)
            contents="/api/collection/"+b["id"]+"/contents"
            expected=[{"label":"Opening","start_seconds":0},{"label":"Middle","start_seconds":241},{"label":"Finale","start_seconds":290}]
            assert api(contents,{}) == expected and api(contents) == expected
            state=api("/api/collection/"+b["id"]+"/player")
            assert state["chapter"]=="Middle" and state["chapter_position_seconds"]==state["timing"]["position_seconds"]-241
            seek="/api/collection/"+b["id"]+"/seek"
            for index in [2,1]:
                start=expected[index]["start_seconds"]
                assert api(seek,{"book":start})["confirmed"]
                at=api("/api/collection/"+b["id"]+"/player")
                assert not at["playing"] and at["chapter"]==expected[index]["label"] and at["chapter_position_seconds"]<=1, (index,at)
            assert api(seek,{"book":observed["timing"]["position_seconds"]})["confirmed"]
            place="North" if first_copy=="cards" else "South"
            file=folder/"listen"/place/"780"
            original=file.read_text(encoding="utf8")
            file.write_text('<title>Audio player - Open: Amber</title><section><h2>Contents</h2><ul aria-setsize="3">'+
                            '<li aria-posinset="1" aria-setsize="3"><button>Opening</button><button>0 seconds</button></li></ul></section>',encoding="utf8")
            try:
                # The changed page is loaded where the title plays: in the title's own tab.
                api("/api/browser?session="+check.lane_of(b["id"]),{"action":"open","address":HOST+"/listen/"+place+"/780"})
                try:
                    api(contents,{})
                except urllib.error.HTTPError as error:
                    assert error.code==409 and api(contents)==expected
                else:
                    raise AssertionError("A partial contents list replaced the saved edition")
            finally:
                file.write_text(original,encoding="utf8")
            inventory(folder,first_copy!="cards",first_copy!="libraries")
            sync()
            assert book()["address"]==b["address"] and len(book()["editions"][0]["copies"])==1
            second,second_copy=hear(path,resumed=True)
            assert first_copy!=second_copy, "The returned copy was opened again"
            assert second>=first+4, f"The fixture lost its shared recording bookmark ({first}s then {second}s)"
            inventory(folder,True,True)
            sync()
            rejected="North" if second_copy=="cards" else "South"
            write(folder,"listen/"+rejected+"/780","<h1>Loan ended</h1>")
            _,fallback=hear(path,19,resumed=True)
            assert fallback==first_copy, "A refused listening page was connected to the speaker"
            inventory(folder,False,False)
            sync()
            assert book()["address"]==b["address"] and not book()["editions"][0]["copies"] and api(contents)==expected
            try:
                api(contents,{})
            except urllib.error.HTTPError as error:
                assert error.code==409 and api(contents)==expected
            else:
                raise AssertionError("A closed recording replaced saved contents")
            inventory(folder,True,False)
            sync()
            assert book()["address"]==b["address"]
            print("Two-library audio, automatic copy selection, resumed position, chapter navigation and caching, playback speed, artwork, credits, return and reborrow passed.")


if __name__ == "__main__":
    run()
