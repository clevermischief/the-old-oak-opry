"""Check private HTTPS fixtures for the grid, paginated books (--purchased), a shop (--shop), purchased originals (--files), or concurrent tabs (--tabs)."""
import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid
from urllib.request import urlopen

from check_saved_books import write_fixture
import check_music
import check_tabs

SERVER = """from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
import os, ssl
os.chdir('/fixture/pages')
SimpleHTTPRequestHandler.extensions_map[''] = 'text/html'
server = ThreadingHTTPServer(('0.0.0.0', 443), SimpleHTTPRequestHandler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain('/fixture/cert.pem', '/fixture/key.pem')
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
"""


def serve_fixture(folder, tabs=False, purchased=False, files=False, shop=False):
    pages = folder / "pages"
    pages.mkdir()
    write_fixture(pages)
    check_music.write_music(pages)
    if tabs:
        check_tabs.write_fixture(pages)
    host = "libro.fm" if purchased else "open.spotify.com"
    if purchased:
        import check_purchased_books
        check_purchased_books.write_fixture(pages)
    server=SERVER
    aliases=[host]
    if shop:
        import check_shop_books
        check_shop_books.write_fixture(pages)
        host = check_shop_books.HOST
        aliases = [host]
        server = SERVER.replace("server = ThreadingHTTPServer", check_shop_books.HANDLER + "\nserver = ThreadingHTTPServer").replace("443), SimpleHTTPRequestHandler)", "443), Shop)")
    if files:
        import check_purchase_files as copies
        copies.fixture(pages)
        aliases.append("assets.libro.fm")
        server=SERVER.replace("server = ThreadingHTTPServer",copies.HANDLER+"\nserver = ThreadingHTTPServer").replace("443), SimpleHTTPRequestHandler)","443), Purchase)")
    cert, key = folder / "cert.pem", folder / "key.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key,
                    "-out", cert, "-days", "1", "-subj", f"/CN={host}",
                    "-addext", "subjectAltName="+",".join("DNS:"+s for s in aliases)], check=True, stderr=subprocess.DEVNULL)
    pem = subprocess.check_output(["openssl", "x509", "-in", cert, "-noout", "-pubkey"])
    der = subprocess.check_output(["openssl", "pkey", "-pubin", "-outform", "DER"], input=pem)
    pin = base64.b64encode(hashlib.sha256(der).digest()).decode("ascii")
    chrome = folder / "chrome"
    chrome.write_text(f'#!/bin/sh\nexec /opt/google/chrome/google-chrome --ignore-certificate-errors-spki-list={pin} "$@"\n', newline="\n")
    chrome.chmod(0o755)
    config = {"services": {
        "server": {"image": "python:3.13-slim", "command": ["python", "-c", server], "volumes": [f"{folder}:/fixture:ro"],
                   "networks": {"default": {"aliases": aliases}}},
        "browser": {"volumes": [f"{chrome}:/test/chrome:ro"], "environment": {"OPRY_BROWSER_EXECUTABLE": "/test/chrome"}},
        "trunk": {"networks": ["default", "front"]}},
        "networks": {"default": {"internal": True}, "front": {}}}
    if files:
        config["services"]["trunk"].update(ports=["127.0.0.1::7461"],environment={"OPRY_API_ADDR":"0.0.0.0:7461"})
    return config


def run(tabs=False, purchased=False, files=False, shop=False):
    project = "opry-book-check-" + uuid.uuid4().hex[:12]
    root = Path(__file__).resolve().parent.parent
    env = {**os.environ, "OPRY_BROWSER_PROFILE_VOLUME": project + "_profile", "OPRY_LOCAL_PORT": "0", "OPRY_LIBRARY_PRESET": ""}
    if files:
        # The copies are what is checked here, so the library they come from is small.
        os.environ.setdefault("OPRY_CHECK_BOOKS", "12")
        env.update(OPRY_BROWSER_IDLE_SECONDS='40')
    if tabs:
        env.update(OPRY_BROWSER_STREAMS=str(check_tabs.LANES), OPRY_BROWSER_IDLE_SECONDS=str(check_tabs.IDLE_SECONDS))
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        override = folder / "fixture.json"
        # Synthetic sites use the HTTP comparison driver. Never install it as dist/opry.
        fixture = root / "dist/fixture/opry"
        if not fixture.is_file():
            raise RuntimeError("Run sh scripts/build-linux.sh --fixture for the local test driver")
        config = serve_fixture(folder, tabs, purchased, files, shop)
        config["services"]["trunk"]["volumes"] = [f"{fixture}:/usr/local/bin/opry:ro"]
        override.write_text(json.dumps(config), encoding="utf8")
        compose = ["docker", "compose", "-p", project, "-f", "browser/compose.yaml", "-f", "browser/catalog.yaml", "-f", str(override)]
        def docker(*args):
            return subprocess.check_output([*compose, *args], cwd=root, env=env, text=True)
        try:
            docker("up", "-d", "--wait", "--no-build", "--pull", "never")
            def base():
                port = int(docker("port", "trunk", "7460").strip().rsplit(":", 1)[1])
                return f"http://127.0.0.1:{port}"
            env["OPRY_CHECK_BASE"] = base()
            def titles():
                with urlopen(base() + "/api/collection", timeout=5) as reply:
                    return {b["id"]: (b["address"], b["editions"][0]["details"], b["editions"][0]["page_check"]) for b in json.load(reply)["titles"]}
            if files:
                import check_purchase_files as copies
                port=int(docker("port","trunk","7461").strip().rsplit(":",1)[1])
                def empty():
                    # A stopped download the browser still holds open uses space no folder shows.
                    held=docker("exec","-T","browser","sh","-c",'ls -l /proc/[0-9]*/fd 2>/dev/null | grep " /run/opry-files/" || true').strip()
                    return not held and not docker("exec","-T","trunk","find","/run/opry-files","/run/opry-file-policy","-mindepth","1","-print","-quit").strip()
                def edition_ids():
                    script="import json; d=json.load(open('/var/tmp/opry/state.json')); print(json.dumps({e['item']:b['id'] for b in d['branches'] for e in (b.get('book') or {}).get('editions',[])}))"
                    return json.loads(docker("exec","-T","trunk","python3","-c",script))
                copies.exercise(base(),f"http://127.0.0.1:{port}",folder/"pages",empty,edition_ids)
                return
            if shop:
                subprocess.run([sys.executable, "check_shop_books.py", str(folder / "pages")], cwd=root / "browser", env=env, check=True)
                return
            if purchased:
                subprocess.run([sys.executable, "-c", "import check_purchased_books as books; books.run()"],
                               cwd=root / "browser", env=env, check=True)
                subprocess.run([sys.executable, "-c", "import pathlib, sys, check_purchased_books as books; books.broken(pathlib.Path(sys.argv[1]))",
                                str(folder / "pages/user/library")], cwd=root / "browser", env=env, check=True)
                before = titles()
                docker("restart", "trunk")
                docker("up", "-d", "--wait", "--no-build", "--pull", "never")
                assert titles() == before, "The restarted catalog lost a recording or its details"
                print("Both addresses and their metadata survived a trunk restart.")
                return
            if tabs:
                check_tabs.run(env["OPRY_CHECK_BASE"])
                return
            subprocess.run([sys.executable, "browser/check_saved_books.py"], cwd=root, env=env, check=True)
            subprocess.run([sys.executable, "-c", "import check_music; check_music.exercise_music()"], cwd=root / "browser", env=env, check=True)
            # Reopen the same persisted collection in a new trunk process.
            before = titles()
            assert any(check and check["missing"] for _, _, check in before.values())
            docker("restart", "trunk")
            docker("up", "-d", "--wait", "--no-build", "--pull", "never")
            assert len(before) == 4 and titles() == before
            print("Both issued addresses and their saved book details survived a trunk restart.")
        except BaseException:
            # What the agent did with each stream and tab, for whoever reads the failure.
            log = subprocess.run([*compose, "logs", "--no-log-prefix", "browser", "trunk"], cwd=root, env=env, text=True, capture_output=True)
            kept = ("file menu","purchase stage","stream placed", "media keys", "told apart", "root asked", "root state", "listener")
            lines = sorted(line for line in (log.stdout + log.stderr).splitlines() if any(word in line for word in kept) and "Nothing" not in line)
            print(*lines[-70:], sep=os.linesep)
            raise
        finally:
            docker("down", "--volumes")


if __name__ == "__main__":
    run(tabs=sys.argv[1:] == ["--tabs"], purchased=sys.argv[1:] in (["--purchased"],["--files"]), files=sys.argv[1:] == ["--files"], shop=sys.argv[1:] == ["--shop"])
