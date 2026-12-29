"""Exercise whole-book seeking on a disposable player with independently loaded audio files."""
import array
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from urllib.parse import urlsplit

import check
import check_collection as shelf
from check_catalog import HOST, PRESET
from check_collection import sync

PAGE = """<title>Player - Open: Amber</title><p>You are in navigating mode. Amber, A. Reed .</p>
<button id="transport" onclick="a.paused?a.play():a.pause()">Play</button>
<button id="chap" onclick="toc.hidden=false;this.hidden=true"></button>
<section id="toc" hidden><h2>Contents</h2><ul aria-setsize="3">
<li aria-setsize="3" aria-posinset="1"><button onclick="selectStart(0)">Opening</button><button>0 seconds</button></li>
<li aria-setsize="3" aria-posinset="2"><button onclick="selectStart(80)">Middle</button><button>80 seconds</button></li>
<li aria-setsize="3" aria-posinset="3"><button onclick="selectStart(1)">Broken entry</button><button>120 seconds</button></li>
</ul></section><p id="elapsed"></p><p id="remaining"></p><audio id="a"></audio><script>
let part=0, blob;
function clock(){
  const at=part+Math.floor(a.currentTime);
  elapsed.textContent=at+" seconds elapsed";remaining.textContent=(180-at)+" seconds remaining";
  chap.textContent=(at>=120?"Broken entry":at>=80?"Middle":"Opening")+" . TABLE OF CONTENTS";
}
function dismiss(){toc.hidden=true;chap.hidden=false;}
document.addEventListener("keydown",e=>{if(e.key==="Escape")dismiss();});
async function loadPart(at,play){
  a.pause();part=Math.floor(at/60)*60;
  a.src=URL.createObjectURL(blob);
  await new Promise(r=>a.addEventListener("loadedmetadata",r,{once:true}));
  a.currentTime=at-part;clock();
  if(play)await a.play();
}
function selectStart(at){dismiss();loadPart(at,false);}
a.onplay=()=>transport.textContent="Pause";a.onpause=()=>transport.textContent="Play";
a.ontimeupdate=clock;a.onseeked=clock;a.onended=()=>{if(part<120)loadPart(part+60,true);};
fetch("/tone.wav").then(r=>r.blob()).then(b=>{blob=b;loadPart(85,false);});
</script>"""


@contextmanager
def monitor(lane):
    """Measure the peak of the generated tone at the browser capture point, including between clients."""
    network=os.environ.get("OPRY_CHECK_NETWORK","opry-browser-check_default")
    ids=subprocess.check_output(["docker","ps","-q","--filter","network="+network,"--filter","label=com.docker.compose.service=browser"],text=True).split()
    assert len(ids)==1
    cmd=["docker","exec",ids[0],"parec","--device=opry-"+lane+".monitor","--raw","--format=s16le","--channels=1","--rate=8000","--latency-msec=20"]
    process=subprocess.Popen(cmd,stdout=subprocess.PIPE)
    ready=threading.Event()
    stats={"peak":0}
    def read():
        while data:=process.stdout.read(320):
            samples=array.array("h",data)
            stats["peak"]=max(stats["peak"],max(map(abs,samples)))
            ready.set()
    thread=threading.Thread(target=read,daemon=True)
    thread.start()
    try:
        assert ready.wait(4)
        yield stats
    finally:
        process.terminate();process.wait(timeout=4);process.stdout.close();thread.join(2)


def exercise(b,lane):
    path="/api/collection/"+b["id"]
    def seek(n):
        req=urllib.request.Request(check.BASE+path+"/seek",json.dumps({"book":n}).encode(),{"Content-Type":"application/json"})
        with urllib.request.urlopen(req,timeout=55) as reply:return json.load(reply)
    def paused(n):
        s=check.api(path+"/player")
        assert s["playing"] is False and s["timing"]["position_seconds"]==n,s.get("timing")
    with monitor(lane) as sound:
        paused(85)
        for n in (13,73,13):
            result=seek(n)
            assert result["confirmed"] and result["timing"]["position_seconds"]==n
            paused(n)
        try:
            seek(130)
        except urllib.error.HTTPError as exc:
            assert exc.code==409 and "restored" in json.load(exc)["error"]
        else:
            raise AssertionError("A wrong chapter was accepted")
        paused(13);time.sleep(0.25)
        assert sound["peak"]<16, f"Audio escaped a paused seek, peak {sound['peak']}"
        with urllib.request.urlopen(check.BASE+urlsplit(b["address"]).path,timeout=12) as stream:
            assert stream.read(1)
            check.await_root(lambda r:r["state"]=="playing","The speaker did not start")
            result=seek(87)
            assert result["confirmed"] and abs(result["timing"]["position_seconds"]-87)<=2
            sound["peak"]=0
            start=check.api(path+"/player");time.sleep(1.3);end=check.api(path+"/player")
            assert start["playing"] and end["timing"]["position_seconds"]>start["timing"]["position_seconds"], (start, end)
            assert sound["peak"]>300 and stream.read(1024),"Live sound did not resume"
        check.await_root(lambda r:r["state"]=="paused","Departure did not pause the book")
    print("Cold and active cross-part seeks, exact seconds, silent preparation, rollback and stream continuity passed.")


def run():
    with tempfile.TemporaryDirectory() as tmp:
        folder=Path(tmp)
        shelf.setup(folder);shelf.inventory(folder,True,False)
        (folder/"audio.wav").rename(folder/"tone.wav")
        shelf.write(folder,"listen/North/780",PAGE)
        with check.local_page("opry-library-fixture",folder,clean_routes=True):
            check.api("/api/library",{**PRESET,"catalog":{**PRESET["catalog"],"checkout_includes_recording":True}},"PUT")
            sync()
            b=shelf.book()
            lane=check.open_for(b["id"],HOST+"/listen/North/780")
            shelf.paused_book(b)
            exercise(b,lane)


if __name__=="__main__":
    run()
