"""Two disposable browser pools and HTTPS sites. No external services or real profiles."""
import base64
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import time
from urllib.request import ProxyHandler, Request, build_opener
from urllib.error import HTTPError

ROOT = Path(__file__).resolve().parents[1]
DOMAINS = ["one.test", "two.test", "login.one.test", "identity.test"]
# Only the disposable service sees the invented cookie. Check the browser's own
# storage from its fixture page and send booleans to the local observation file.
PAGE = """<script>
(async () => {
  const put = location.pathname === "/put";
  if (put) {
    localStorage.setItem("flag", "1");
    await caches.open("marker");
    await navigator.serviceWorker.register("/worker.js");
    await new Promise((ok, err) => {
      const op = indexedDB.open("marker");
      op.onsuccess = () => {op.result.close(); ok()};
      op.onerror = err;
    });
  }
  const flags = [!!localStorage.getItem("flag"), await caches.has("marker"),
    !!(await navigator.serviceWorker.getRegistrations()).length,
    (await indexedDB.databases()).some(db => db.name === "marker")];
  await fetch("/seen?" + location.search.slice(1), {method: "POST", body: JSON.stringify(flags)});
})();
</script>"""
SERVER = r"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import ssl, json, re
from pathlib import Path
class Site(BaseHTTPRequestHandler):
    def log_message(self, *args):
        return
    def do_GET(self):
        self.send_response(200)
        if self.path.startswith('/put?'):
            for extra, name in [('', 'regular'), ('; HttpOnly', 'hidden'), ('; Partitioned; SameSite=None', 'partition')]:
                self.send_header('Set-Cookie', name + '=yes; Max-Age=86400; Secure; Path=/' + extra)
        worker = self.path == '/worker.js'
        self.send_header('Content-Type', 'text/javascript' if worker else 'text/html')
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(b'// local marker' if worker else Path('/fixture/page').read_bytes())
    def do_POST(self):
        nonce = self.path.split('?')[-1]
        if not re.fullmatch('[a-f0-9]{16}', nonce):
            self.send_error(400)
            return
        flags = json.loads(self.rfile.read(min(128, int(self.headers['Content-Length']))))
        found = [n + '=yes' in self.headers.get('Cookie','') for n in ('regular','hidden','partition')]
        path = Path('/results') / nonce
        path.with_suffix('.tmp').write_text(json.dumps(found + flags))
        path.with_suffix('.tmp').replace(path)
        self.send_response(204)
        self.end_headers()
server = ThreadingHTTPServer(('0.0.0.0',443),Site)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain('/fixture/cert','/fixture/key')
server.socket = tls.wrap_socket(server.socket,server_side=True)
server.serve_forever()
"""


def fixture(folder):
    (folder / "results").mkdir()
    (folder / "page").write_text(PAGE, encoding="utf-8")
    (folder / "server.py").write_text(SERVER, encoding="utf-8")
    cert = folder / "cert"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=one.test",
                    "-keyout", folder / "key", "-out", cert, "-addext", "subjectAltName=" + ",".join("DNS:" + d for d in DOMAINS)],
                   check=True, stderr=subprocess.PIPE)
    pem = subprocess.check_output(["openssl", "x509", "-in", cert, "-noout", "-pubkey"])
    der = subprocess.check_output(["openssl", "pkey", "-pubin", "-outform", "DER"], input=pem)
    pin = base64.b64encode(hashlib.sha256(der).digest()).decode()
    wrapper = folder / "chrome"
    wrapper.write_text(f"""#!/bin/sh
if [ -f /tmp/refuse-maintenance ]; then
    for arg in "$@"; do
        if [ "$arg" = "--proxy-server=http://127.0.0.1:1" ]; then exit 78; fi
    done
fi
exec /opt/google/chrome/google-chrome --ignore-certificate-errors-spki-list={pin} "$@"
""", newline="\n")
    wrapper.chmod(0o755)
    chrome = {"volumes": [f"{wrapper}:/test/chrome:ro"], "environment": {"OPRY_BROWSER_EXECUTABLE": "/test/chrome"}}
    return {"services": {
        "sites": {"image": "python:3.13-slim", "command": ["python", "/fixture/server.py"],
                  "volumes": [f"{folder}:/fixture:ro", f"{folder / 'results'}:/results"],
                  "networks": {"default": {"aliases": DOMAINS}}},
        "browser": chrome, "browser-kids": chrome, "trunk": {"networks": ["front"]}},
        "networks": {"default": {"internal": True}, "front": {}}}


def run(folder):
    name = "opry-site-" + secrets.token_hex(6)
    tag = os.environ["OPRY_CATALOG_TAG"]
    driver = ROOT / "dist/fixture/opry"
    if not driver.is_file():
        raise RuntimeError("Run sh scripts/build-linux.sh --fixture for the local test driver")
    config = fixture(folder)
    # This isolated HTTP fixture drives two profiles directly. The installed stack uses WebRTC.
    config["services"]["trunk"]["volumes"] = [f"{driver}:/usr/local/bin/opry:ro"]
    for service in ("browser", "browser-kids"):
        config["services"][service]["image"] = "opry-browser:" + tag
    override = folder / "check.json"
    override.write_text(json.dumps(config), encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("OPRY_", "COMPOSE_"))}
    env.update(OPRY_LOCAL_PORT="0", OPRY_CATALOG_TAG=tag, OPRY_PURCHASED_FILES="0",
               OPRY_BROWSER_PROFILE_VOLUME=name + "_a", OPRY_BROWSER_KIDS_PROFILE_VOLUME=name + "_b")
    empty = folder / "empty.env"
    empty.touch()

    def compose(*args):
        return subprocess.check_output(["docker", "compose", "--progress", "quiet", "--env-file", str(empty), "-p", name, "-f", "browser/compose.yaml",
                                        "-f", "browser/catalog.yaml", "-f", "browser/compose.multi.yaml", "-f", str(override),
                                        *args], cwd=ROOT, env=env, text=True)

    def start():
        compose("up", "-d", "--wait", "--wait-timeout", "65", "--no-build", "--pull", "never")
        port = int(compose("port", "trunk", "7460").strip().rsplit(":", 1)[1])
        opener = build_opener(ProxyHandler({}))

        def api(path, body=None, method=None):
            data = None if body is None else json.dumps(body).encode()
            route = "/api/library" if path == "library" else "/api/browser" + path
            request = Request(f"http://127.0.0.1:{port}" + route, data, {"Content-Type": "application/json"}, method=method)
            with opener.open(request, timeout=60) as response:
                return None if response.status == 204 else json.load(response)
        return api

    def visit(host, present, pool="browser-trial", seed=False):
        nonce = secrets.token_hex(8)
        result = folder / "results" / nonce
        action = "put" if seed else "check"
        api("?session=" + pool, {"action": "open", "address": f"https://{host}/{action}?{nonce}"})
        deadline = time.monotonic() + 16
        while not result.exists():
            if time.monotonic() >= deadline:
                raise RuntimeError(f"No marker receipt for {host} in {pool}")
            time.sleep(.15)
        markers = json.loads(result.read_text())
        if markers != [present] * 7:
            raise RuntimeError(f"Unexpected storage markers on {host} in {pool}: {markers}")

    def policy(action=None, minutes=None):
        row = api("/sites")["sites"][0]
        if action is None:
            return row
        change = {"id": row["id"], "preview": row["preview"], "action": action, "minutes": minutes, "confirm": True}
        updated = api("/sites", change)["sites"][0]
        try:
            api("/sites", change)
        except HTTPError as error:
            if error.code == 409:
                return updated
            raise
        raise RuntimeError("The same confirmation was accepted twice")

    def cleared(expected="cleared"):
        deadline = time.monotonic() + 55
        while True:
            state = policy()["phase"]
            if state == expected:
                return
            if state in ("attention", "cleared") or time.monotonic() >= deadline:
                raise RuntimeError(f"Unexpected removal state: {state}")
            time.sleep(.5)

    def unrelated():
        for host in ("two.test", "identity.test"):
            visit(host, True)
        visit("one.test", True, "browser-kids")

    try:
        api = start()
        api("library", {"name": "Sample", "welcome": "https://one.test/", "libraries": "https://one.test/list", "loan_path": "/open/"}, "PUT")
        if policy()["mode"] != "manual":
            raise RuntimeError("New site did not default to manual")
        for host in DOMAINS:
            visit(host, True, seed=True)
        visit("one.test", False, "browser-kids")
        visit("one.test", True, "browser-kids", seed=True)
        compose("restart", "browser", "browser-kids")
        api = start()
        for host in DOMAINS:
            visit(host, True)
        visit("one.test", True, "browser-kids")
        print("Manual retention and independent profiles survived restart.")
        old = policy()
        visit("one.test", True)
        try:
            api("/sites", {"id": old["id"], "preview": old["preview"], "action": "forget", "confirm": True})
        except HTTPError as error:
            if error.code != 409:
                raise
        else:
            raise RuntimeError("A preview from before renewed use was accepted")
        # Refuse the next maintenance launch. No ordinary sign-in or unrelated profile may be erased.
        compose("exec", "-T", "browser", "touch", "/tmp/refuse-maintenance")
        policy("forget")
        cleared("attention")
        compose("restart", "browser")
        api = start()
        if policy()["phase"] != "attention":
            raise RuntimeError("A restart lost the failed operation")
        policy("manual")
        visit("one.test", True)
        unrelated()
        print("Failed maintenance stayed visible and Manual preserved the original sign-ins.")
        policy("forget")
        cleared()
        if policy()["mode"] != "manual":
            raise RuntimeError("One-time action changed the policy")
        compose("restart", "browser")
        api = start()
        visit("one.test", False)
        visit("login.one.test", False)
        unrelated()
        print("One-site removal survived a cold start and preserved the other sites and profile.")
        visit("one.test", True, seed=True)
        policy("on_close")
        compose("restart", "browser")
        api = start()
        cleared()
        visit("one.test", False)
        unrelated()
        print("On-close removal completed before reuse.")
        policy("manual")
        visit("one.test", True, seed=True)
        policy("inactive", 1)
        time.sleep(35)
        visit("one.test", True)
        time.sleep(30)
        if policy()["phase"] != "ready":
            raise RuntimeError("Deliberate use did not renew inactivity")
        unrelated()
        cleared()
        visit("one.test", False)
        unrelated()
        print("Inactivity renewed for deliberate use of this site alone.")
        policy("manual")
        api("", {"action": "wipe"})
        deadline = time.monotonic() + 25
        time.sleep(1)
        while api("/status")["service"] != "healthy":
            if time.monotonic() >= deadline:
                raise RuntimeError("Browser failed to restart")
            time.sleep(.25)
        for host in DOMAINS:
            visit(host, False)
        visit("one.test", True, "browser-kids")
        print("Explicit whole-browser erase cleared only the selected profile.")
    finally:
        compose("down", "--volumes", "--remove-orphans")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(tmp))
