"""Check the real household browser, private catalog and temporary storage with generated purchases."""
import json
import subprocess
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import check
from check_purchased_books import ADDED, ITEM, MORE, OTHER

# A second book sold as one file, and the one that is listened to meanwhile.
SECOND, PLAYED = MORE[0], ITEM

HANDLER = """
import time
from urllib.parse import parse_qs,urlsplit
class Purchase(SimpleHTTPRequestHandler):
    def do_GET(self):
        path = urlsplit(self.path).path
        if path == '/user/library':
            return super().do_GET()
        if path.endswith('/download'):
            edition = path.split('/')[-2]
            if 'shelf=signed' not in self.headers.get('Cookie',''):
                self.send_error(403)
                return
            name=parse_qs(urlsplit(self.path).query)['file'][0]
            if os.path.isfile('wrong-edition'): edition='9780000000099'
            self.send_response(302)
            self.send_header('Location', f'https://assets.libro.fm/{edition}/audio/{name}?ticket=test')
            self.end_headers()
            return
        if path.endswith(('.m4b','.zip')):
            edition = path.split('/')[1]
            name=path.rsplit('/',1)[1]
            data = open(name,'rb').read()
            self.send_response(200)
            self.send_header('Content-Type','application/octet-stream')
            self.send_header('Content-Disposition',f'attachment; filename="{name}"')
            self.send_header('Content-Length',str(len(data)))
            self.end_headers()
            if os.path.isfile('slow') or os.path.isfile('stuck'):
                # Its first half comes at once and the rest after a while, or not while it is stuck.
                self.wfile.write(data[:len(data)//2]); self.wfile.flush()
                time.sleep(6)
                while os.path.isfile('stuck'): time.sleep(.5)
                data=data[len(data)//2:]
            self.wfile.write(data)
            return
        super().do_GET()
    def end_headers(self):
        if self.path == '/user/library':
            self.send_header('Set-Cookie','shelf=signed; Max-Age=3600; Secure; HttpOnly; SameSite=Lax')
        self.send_header('Cache-Control','no-store')
        super().end_headers()
"""


def fixture(pages):
    # The playing title's sound lasts a minute, and the downloads beside it take longer.
    start, players = "audio.src=URL", list((pages/"player").iterdir())
    assert players and all(start in p.read_text(encoding="utf8") for p in players), "no player to lengthen"
    for player in players:
        player.write_text(player.read_text(encoding="utf8").replace(start, "audio.loop=true;"+start), encoding="utf8")
    metadata=pages/"chapters.txt"
    metadata.write_text(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1250\ntitle=Opening\n"
                        "[CHAPTER]\nTIMEBASE=1/1000\nSTART=1250\nEND=2950\ntitle=River crossing\n")
    for edition, hz in ((ITEM, 470), (OTHER, 697), (SECOND, 820)):
        subprocess.run(["ffmpeg","-v","error","-f","lavfi","-i",f"sine=frequency={hz}:duration=3",
                        "-i",str(metadata),"-map_metadata","1","-map_chapters","1","-c:a","aac","-f","mp4",str(pages/(edition+".m4b"))],check=True)


def beside(front, front_call, catalog, change, edition_ids, pages, storage_empty):
    """Two books are asked for at once while a third title plays. They come one at a time, in a tab of
    their own, and the playing title is never seen to stop."""
    import check_tabs
    ids = edition_ids()
    playing = next(b for b in front_call("/api/collection")["titles"] if b["id"] == ids[PLAYED])
    wanted = [ids[OTHER], ids[SECOND]]
    (pages/"slow").touch()
    told = []
    def listing(id):
        try:
            return catalog("/items/"+id+"/files")[0] == 200
        except HTTPError as e:
            answer = json.loads(e.read())
            assert e.code == 409 and e.headers.get("Retry-After") and answer["error"] == "files_unavailable", (e.code, answer)
            told.append(answer)
            return False
    def states():
        return {r["item"]: r["state"] for r in front_call("/api/v1/activity")["downloads"]}
    with check_tabs.held(playing):
        check_tabs.until(lambda: check_tabs.lane_state(playing, "playing"), "The title did not start", 40)
        lane = check.lane_of(playing["id"])
        ready, seen, tabs, stops = set(), [], set(), 0
        deadline = time.monotonic()+150
        while len(ready) < 2 and time.monotonic() < deadline:
            for id in wanted:
                if id not in ready and listing(id):
                    ready.add(id)
            now = [states().get(id) for id in wanted]
            if now not in seen:
                seen.append(now)
            tabs |= {t["lane"] for t in front_call("/api/browser/tabs")["tabs"] if t.get("lane")}
            stops += not any(r["id"] == lane and r["state"] == "playing" for r in check.roots())
            time.sleep(1)
        assert len(ready) == 2, ("not fetched", seen)
        assert ["downloading","downloading"] not in seen and ["downloading","waiting"] in seen, seen
        assert seen[-1] == ["done","done"] and "files" in tabs, (seen, tabs)
        behind = [a for a in told if a["state"] == "waiting"]
        assert behind and all(a["ahead"] == 1 and "received_bytes" not in a for a in behind), told
        coming = [a for a in told if a["state"] == "downloading"]
        assert all(a["ahead"] == 0 for a in coming), told
        # The size is the browser's own, not the 1 MB this site prints beside its link.
        whole = min((pages/(item+".m4b")).stat().st_size for item in (OTHER, SECOND))
        assert any(a["received_bytes"] > 0 and abs(a.get("total_bytes", 0) - whole) < whole * .02 for a in coming), (whole, told)
        assert stops == 0, f"the playing title was seen stopped {stops} times"
        (pages/"slow").unlink()
        for id in wanted:
            catalog("/items/"+id+"/files/f1")
        check_tabs.until(storage_empty, "an original survived its copy", 15)
        check_tabs.until(lambda: not any(t.get("lane") == "files" for t in front_call("/api/browser/tabs")["tabs"]), "The downloads' tab stayed open", 10)
        # A file that is still arriving is stopped when a parent takes the permission away.
        (pages/"stuck").touch()
        check_tabs.until(lambda: listing(wanted[0]) or states()[wanted[0]] == "downloading", "The third copy did not begin", 20)
        time.sleep(16)
        change(False)
        check_tabs.until(lambda: states()[wanted[0]] == "stopped", "A revoked copy went on", 40, 1)
        check_tabs.until(storage_empty, "A stopped copy left something behind", 20)
        (pages/"stuck").unlink()
        change(True)
        assert check_tabs.lane_state(playing, "playing"), "The title stopped"
    print("Two books arrived one at a time in their own tab beside a playing title, a third was stopped, and Activity names the app and each title.")


def exercise(front, private, pages, storage_empty, edition_ids):
    def call(base,path,body=None,token=None,method=None,byte_range=None):
        headers={"Content-Type":"application/json"}
        if byte_range:
            headers["Range"]=byte_range
        if token:
            headers["Authorization"]="Bearer "+token
        request=Request(base+path,None if body is None else json.dumps(body).encode(),headers,method=method)
        with urlopen(request,timeout=140) as response:
            data=response.read()
            return response.status, json.loads(data) if "json" in response.headers.get("Content-Type","") else data, response.headers
    def front_call(path,body=None,method=None):
        return call(front,path,body,method=method)[1]
    front_call("/api/integrations/librofm",{})
    check.BASE=front
    assert check.sync("/api/integrations/librofm")["added"]==len(ADDED)
    app=front_call("/api/v1/apps",{"label":"Copy test","sources":["librofm"]})
    def catalog(path,byte_range=None):
        return call(private,"/apps/v1"+path,token=app["key"],byte_range=byte_range)
    id=edition_ids()[OTHER]
    route="/items/"+id+"/files"
    try:
        catalog(route)
        raise AssertionError("copy granted by default")
    except HTTPError as e:
        assert e.code==403
    change=lambda allow:front_call("/api/v1/apps/"+app["app"]["id"],{"label":"Copy test","sources":["librofm"],"files":allow},"PUT")
    change(True)
    rows=catalog("/items")[1]["items"]
    assert {i["id"] for i in rows if i.get("files")}=={id, edition_ids()[SECOND]}
    def fetch(path,byte_range=None):
        for _ in range(45):
            try:
                return catalog(path,byte_range)
            except HTTPError as e:
                if e.code!=409 or not e.headers.get("Retry-After"): raise
                time.sleep(2)
        raise AssertionError("the browser did not prepare the original")
    try:
        catalog("/items/"+edition_ids()[ITEM]+"/files")
        raise AssertionError("a ZIP-only edition was advertised")
    except HTTPError as e:
        assert e.code==409
    _,listing,_=fetch(route)
    original,=listing["files"]
    expected=(pages/(OTHER+".m4b")).read_bytes()
    assert original["number"]==1 and original["id"]=="f1" and original["size_bytes"]==len(expected)
    assert original["content_type"]=="audio/mp4" and original["start_seconds"]==0
    assert [c["title"] for c in listing["chapters"]]==["Opening","River crossing"]
    assert abs(listing["chapters"][1]["start_seconds"]-1.25)<.01
    file=route+"/"+original["id"]
    try:
        catalog(file,f"bytes={len(expected)}-")
        raise AssertionError("an invalid range was accepted")
    except HTTPError as e:
        assert e.code==416 and e.headers["Content-Range"]==f"bytes */{len(expected)}"
    for spec,start,end in (("bytes=-32",len(expected)-32,len(expected)),("bytes=0-127",0,128),
                           ("bytes=127-",127,len(expected))):
        status,data,headers=fetch(file,spec)
        assert status==206 and data==expected[start:end]
        assert headers["Accept-Ranges"]=="bytes" and headers["ETag"]==original["etag"]
        assert headers["Content-Range"]==f"bytes {start}-{end-1}/{len(expected)}"
    assert storage_empty(),"the original survived complete range coverage"
    status,data,headers=fetch(file)
    assert status==200 and data==expected and headers["Content-Type"]=="audio/mp4"
    assert int(headers["Content-Length"])==len(expected) and headers["ETag"]==original["etag"]
    assert storage_empty(),"the original or policy survived the whole read"
    (pages/"wrong-edition").touch()
    try:
        fetch(route)
        raise AssertionError("wrong delivery edition was accepted")
    except HTTPError as e:
        assert e.code==409
    (pages/"wrong-edition").unlink()
    rows=front_call("/api/v1/activity")["downloads"]
    assert [(r["app"],r["item"],r["state"]) for r in rows]==[("Copy test",id,"failed")], rows
    assert rows[0]["title"]=="Amber" and "Libro" in rows[0]["source"], rows
    beside(front,front_call,catalog,change,edition_ids,pages,storage_empty)
    fetch(route)
    assert not storage_empty(), "a listing must hold the original for the byte request"
    change(False)
    try:
        catalog(file)
        raise AssertionError("revoked grant read the file")
    except HTTPError as e:
        assert e.code==403
    for _ in range(24):
        if storage_empty(): break
        time.sleep(.25)
    assert storage_empty(), "revocation did not release an unread original"
    print("Signed-in M4B passed edition, chapters, whole and range bytes, stable ETag, cleanup and grant checks.")
