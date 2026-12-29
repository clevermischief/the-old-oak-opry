"""Run only in the disposable, networkless Linux fixture with networking disabled."""
from collections import Counter
from contextlib import contextmanager, ExitStack
from datetime import datetime, timedelta
from http.client import HTTPConnection, HTTPSConnection, BadStatusLine
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import secrets
from pathlib import Path
import select
import socket
import socketserver
import ssl
import subprocess
import sys
import threading
import time

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization as ser
from cryptography.hazmat.primitives.asymmetric import rsa
from playwright.sync_api import Error as BrowserError, sync_playwright, expect
from check_phone import PAGE

HOST = "127.0.0.1"
BASE = "https://localhost:7443"
PASSWORD = secrets.token_urlsafe(24)
seen = Counter()
edits = []


def issue(name, issuer=None, days=2):
    key = rsa.generate_private_key(65537, 2048)
    subject = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, name)])
    ca, signing = issuer or (subject, key)
    now = datetime.utcnow()
    cert = (x509.CertificateBuilder().subject_name(subject).issuer_name(ca)
            .public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now - timedelta(days=2)).not_valid_after(now + timedelta(days=days))
            .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), False)
            .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(signing.public_key()), False)
            .add_extension(x509.KeyUsage(True, False, bool(issuer), False, False, not issuer, not issuer, False, False), True)
            .add_extension(x509.BasicConstraints(ca=not issuer, path_length=None), True)
            .add_extension(x509.SubjectAlternativeName([x509.DNSName("localhost")]), False)
            .sign(signing, hashes.SHA256()))
    Path(name + ".crt").write_bytes(cert.public_bytes(ser.Encoding.PEM))
    Path(name + ".key").write_bytes(key.private_bytes(ser.Encoding.PEM, ser.PrivateFormat.PKCS8, ser.NoEncryption()))
    return subject, key


def certificates():
    ca = issue("root")
    issue("server", ca)
    issue("renewed", ca)
    issue("proxy", ca)
    issue("expired", ca, -1)
    # Only the disposable phone profile trusts this root.
    for folder in [".pki/nssdb", ".local/share/pki/nssdb"]:
        db = Path.cwd() / folder
        db.mkdir(parents=True)
        args = ["certutil", "-d", "sql:" + str(db)]
        subprocess.run(args + ["-N", "--empty-password"], check=True)
        subprocess.run(args + ["-A", "-t", "C,,", "-n", "fixture", "-i", "root.crt"], check=True)


class Quiet(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass


class Site(Quiet):
    def do_GET(self):
        if self.path == "/controller/speakers" and self.headers.get("Authorization") == "Bearer fixture-key":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"speakers":[]}')
            return
        if self.path == "/books/api/me":
            if self.headers.get("Authorization") not in ("Bearer fixture-key", "Bearer rotated-key"):
                self.send_error(403)
                return
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"id":"fixture","username":"fixture"}')
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(PAGE.encode())


class Proxy(Quiet):
    def forward(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        assert PASSWORD not in self.path
        if body:
            data = json.loads(body)
            if data.get("secret") in ("2468", "8642") or data.get("current_secret") == PASSWORD:
                seen[self.command] += 1
            if data.get("key") in ("fixture-key", "rotated-key"):
                seen[self.path] += 1
            if data.get("secret") == PASSWORD:
                seen[self.path] += 1
            # The phone batches adjacent letters, including paste. Inspect the exact
            # synthetic input in order, independently of request boundaries.
            if data.get("action") == "text":
                edits.extend(data["text"])
            elif data.get("action") == "key":
                edits.append(data["key"])
        headers = {k: v for k, v in self.headers.items()
                   if k.lower() not in ("connection", "forwarded") and not k.lower().startswith("x-forwarded-")}
        headers.update({"X-Forwarded-Proto": "https", "X-Forwarded-For": "127.0.0.3" if baseline else self.client_address[0]})
        client = HTTPConnection(HOST, 7460) if baseline else upstream()
        try:
            client.request(self.command, self.path, body, headers)
            reply = client.getresponse()
            self.send_response(reply.status)
            for k, v in reply.getheaders():
                if k.lower() not in ("transfer-encoding", "connection", "content-length"):
                    self.send_header(k, v)
            self.end_headers()
            self.wfile.write(reply.read())
        except (BrokenPipeError, ConnectionResetError, ssl.SSLEOFError):
            return
        finally:
            client.close()

    do_GET = do_POST = do_PATCH = do_PUT = forward


class Relay(socketserver.BaseRequestHandler):
    def handle(self):
        # Loopback permits binding the actual peer IP. No forwarded HTTP headers.
        with socket.create_connection((HOST, 7460), source_address=(self.client_address[0], 0)) as target:
            pair = [self.request, target]
            try:
                while readable := select.select(pair, [], [], 10)[0]:
                    for source in readable:
                        data = source.recv(65536)
                        if not data:
                            return
                        seen["blocks"] += 1
                        if PASSWORD.encode() in data or b"POST /auth/" in data:
                            seen["exposed"] += 1
                        pair[1 - pair.index(source)].sendall(data)
            except ConnectionError:
                return


@contextmanager
def serve(handler):
    server = ThreadingHTTPServer((HOST, 8080 if handler == Site else 7443), handler)
    if handler == Proxy:
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain("proxy.crt", "proxy.key")
        server.socket = tls.wrap_socket(server.socket, server_side=True)
    with server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield
        finally:
            server.shutdown()


def upstream(name="localhost", trusted=True):
    context = ssl.create_default_context(cafile="root.crt" if trusted else None)
    return HTTPSConnection(name, 7460, context=context, source_address=("127.0.0.2", 0), timeout=5)


@contextmanager
def trunk(proxy, cert="server", *, legacy=False, folder=None):
    env = dict(os.environ, OPRY_AUTH_MODE="required", OPRY_BROWSER_SOCKET="/run/opry-view/browser.sock",
               OPRY_DATA_DIR=folder or ("proxy" if proxy else "relay"), OPRY_HOME_NETWORKS=HOST,
               OPRY_TRUSTED_PROXIES=("127.0.0.1" if baseline else "127.0.0.2") if proxy else "")
    if baseline or legacy:
        env["OPRY_HOME_NETWORKS"] = "127.0.0.0/8"
    else:
        env.update(OPRY_TLS_CERT=cert + ".crt", OPRY_TLS_KEY=cert + ".key",
                   OPRY_TRANSPORT="proxy" if proxy else "https", OPRY_STREAM_ADDR=HOST + ":7463")
    proc = subprocess.Popen(["opry", "trunk"], env=env, stderr=subprocess.PIPE)
    try:
        for _ in range(100):
            assert proc.poll() is None, "trunk startup"
            try:
                socket.create_connection((HOST, 7460), 1).close()
                break
            except OSError:
                time.sleep(.1)
        else:
            raise TimeoutError("trunk")
        yield
    finally:
        proc.terminate()
        logs = proc.communicate(timeout=10)[1]
        assert all(value not in logs for value in (PASSWORD.encode(), b"rotated-key", b"fixture-key", b"opry_session="))


def api(page, path, body=None, method="POST"):
    response = page.evaluate("""async ([path, body, method]) => {
        const response = await fetch(path, body === null ? {} : {
          method, headers:{"Content-Type":"application/json"}, body: JSON.stringify(body), redirect:"error"
        });
        return [response.status, response.ok && response.status !== 204 ? await response.json() : null];
    }""", [path, body, method])
    if response[0] not in (200, 201, 204):
        raise AssertionError(f"{method} returned {response[0]}")
    return response[1]


def accounts(page):
    users = "/api/v1/users"
    member = [{"group_id": "default", "role": "library"}]
    created = api(page, users, dict(username="reader", credential_kind="pin", secret="2468", memberships=member))
    api(page, users + "/" + created["id"], dict(secret="8642", credential_kind="pin"), "PATCH")
    api(page, users, dict(username="guest", credential_kind="none", memberships=member))
    api(page, "/api/v1/me/credential", dict(current_secret=PASSWORD, new_secret=PASSWORD + "2", credential_kind="password"), "PUT")
    for credentials in [dict(username="reader", secret="8642"), dict(username="guest"), dict(username="fixture", secret=PASSWORD + "2")]:
        api(page, "/auth/logout", {})
        assert api(page, "/auth/login", credentials)["status"] == "authenticated"
    ids = set()
    for key in ["fixture-key", "rotated-key"]:
        form = dict(key=key, server="http://127.0.0.1:8080/books")
        identity = api(page, "/api/direct/verify", form)
        ids.add(api(page, "/api/direct/accounts", dict(form, user=identity["user"]))["id"])
    assert len(ids) == 1
    api(page, "/api/v1/controllers", dict(name="fixture", key="fixture-key", base="http://127.0.0.1:8080/controller"))


def speakers(page):
    root = api(page, "/api/v1/roots", dict(kind="tone", name="tone"))
    branch = api(page, "/api/v1/roots/" + root["id"] + "/branches", dict(label="sample"))["address"]
    check = api(page, "/api/v1/soundcheck")["address"]
    for path in [branch, branch + "/1.mp3", check]:
        speaker = HTTPConnection(HOST, 7463, timeout=3)
        speaker.request("HEAD", path)
        reply = speaker.getresponse()
        assert reply.status == 200 and not reply.getheader("Content-Length")
        speaker.close()
    with socket.create_connection((HOST, 7460), timeout=7) as slow:
        slow.sendall(b"\x16")
        speaker = HTTPConnection(HOST, 7463, timeout=3)
        speaker.request("GET", branch)
        reply = speaker.getresponse()
        assert reply.status == 200 and len(reply.read(2048)) == 2048
        assert api(page, "/auth/status")["plain_http_warning"] is False
        assert slow.recv(1) == b""
        assert len(reply.read(2048)) == 2048
        speaker.close()
    for path in ["/v1/info", "/apps/v1"]:
        assert page.evaluate("u => fetch(u).then(r => r.status)", path) == 404
    return branch


def refused_start(**settings):
    env = dict(os.environ, OPRY_DATA_DIR="relay", OPRY_AUTH_MODE="required", **settings)
    result = subprocess.run(["opry", "trunk"], env=env, capture_output=True, timeout=5)
    assert result.returncode != 0 and b"panicked" not in result.stderr


def bad_settings():
    correct = dict(OPRY_TRANSPORT="https", OPRY_TLS_CERT="server.crt", OPRY_TLS_KEY="server.key")
    for change in (dict(OPRY_TLS_CERT="expired.crt", OPRY_TLS_KEY="expired.key"),
                   dict(OPRY_TLS_KEY="proxy.key"), dict(OPRY_TLS_CERT="absent"),
                   dict(OPRY_TLS_KEY=""), dict(OPRY_AUTH_PROXY_USER_HEADER="Remote-User"),
                   dict(OPRY_TRANSPORT="proxy"), dict(OPRY_TRANSPORT="http")):
        refused_start(**(correct | change))
    refused_start(OPRY_TLS_CERT="server.crt")
    refused_start(OPRY_TRANSPORT="https")
    refused_start(OPRY_STREAM_ADDR="127.0.0.1:7463")


def boundaries(browser, proxy):
    tab = browser.new_page(java_script_enabled=False)
    response = tab.goto(BASE + "/setup")
    assert "form-action 'none'" in response.headers["content-security-policy"]
    assert tab.locator("#setup-form").get_attribute("inert") is not None
    try:
        tab.goto(BASE.replace("localhost", HOST) + "/setup")
    except BrowserError as error:
        assert "ERR_CERT_COMMON_NAME_INVALID" in str(error)
    else:
        raise AssertionError("incorrect hostname accepted")
    tab.context.close()
    for name, trusted in [(HOST, True), ("localhost", False)]:
        try:
            upstream(name, trusted).connect()
        except ssl.SSLCertVerificationError:
            continue
        raise AssertionError("invalid upstream accepted")
    for path in ["/setup", "/auth/status", "/signin.js", "/api/browser", "/v1/info", "/apps/v1", "/s/bad"]:
        client = HTTPConnection(HOST, 7463)
        client.request("GET", path)
        assert client.getresponse().status == 404
        client.close()
    raw = HTTPConnection(HOST, 7460, timeout=3)
    try:
        raw.request("POST", "/auth/login", b"{}")
        raw.getresponse()
    except (BadStatusLine, ConnectionError):
        pass
    else:
        raise AssertionError("plaintext accepted")
    finally:
        raw.close()
    headers = [("X-Forwarded-For", HOST), ("X-Forwarded-Proto", "https")]
    attempts = [(HOST, headers), ("127.0.0.3", []), (HOST, [("Remote-User", "fixture")])]
    if not proxy:
        attempts.append((HOST, [("X-Forwarded-Proto", "https")]))
    if proxy:
        peer = "127.0.0.2"
        attempts.extend((peer, values) for values in [
            headers[:1], headers[1:], headers * 2, headers + [headers[1]],
            headers[:1] + [("X-Forwarded-Proto", "http")],
            headers[:1] + [("X-Forwarded-Proto", "https,http")],
            [("X-Forwarded-For", "192.0.2.1"), headers[1]],
        ])
    for addr, values in attempts:
        client = HTTPSConnection("localhost", 7460, context=ssl.create_default_context(cafile="root.crt"), source_address=(addr, 0))
        identity = values == [("Remote-User", "fixture")]
        client.putrequest("GET", "/api/v1/me" if identity else "/auth/status")
        for key, value in values:
            client.putheader(key, value)
        client.endheaders()
        assert client.getresponse().status == (401 if identity and not proxy else 404)
        client.close()


def phone(browser, proxy):
    page = browser.new_page(viewport={"width": 360 if proxy else 390, "height": 844},
                            is_mobile=True, has_touch=True)
    page.set_default_timeout(12000)
    page.goto(BASE + "/setup")
    page.fill("#setup-username", "fixture")
    page.fill("#setup-secret", PASSWORD)
    page.fill("#setup-confirm", PASSWORD)
    page.click("#setup-submit")
    page.wait_for_url(BASE + "/")
    cookie = next(c for c in page.context.cookies() if c["name"] == "opry_session")
    assert cookie["secure"] and cookie["httpOnly"] and cookie["sameSite"] == "Lax"
    with page.expect_response(BASE + "/auth/logout") as logout:
        page.evaluate("fetch('/auth/logout', {method:'POST'}).then(r => r.status)")
    assert logout.value.status == 204 and "Secure" in logout.value.header_value("set-cookie")
    page.goto(BASE + "/signin")
    page.fill("#username", "fixture")
    page.fill("#secret", PASSWORD)
    page.press("#secret", "Enter")
    page.wait_for_url(BASE + "/")
    assert page.context.cookies()[0]["secure"]
    page.set_viewport_size({"width": 1280, "height": 900})
    accounts(page)
    branch = speakers(page) if not baseline else None
    page.set_viewport_size({"width": 360 if proxy else 390, "height": 844})
    page.goto(BASE + "/browser")
    if proxy and not baseline:
        from check_response import check_response
        check_response(page)
    page.fill("#url", f"http://127.0.0.1:8080/{int(proxy)}")
    page.get_by_role("button", name="Open", exact=True).tap()
    expect(page.locator("#origin")).to_contain_text("127.0.0.1:8080", timeout=12000)
    normal = page.get_by_label("Remote text field", exact=True)
    secret = page.get_by_label("Remote password field", exact=True)
    expect(normal).to_have_count(1, timeout=10000)
    normal.tap()
    start = time.monotonic()
    page.keyboard.type("helloo")
    page.keyboard.press("Backspace")
    page.context.grant_permissions(["clipboard-read", "clipboard-write"], origin=BASE)
    page.evaluate("navigator.clipboard.writeText('!')")
    page.keyboard.press("Control+v")
    secret.tap()
    page.keyboard.type("tr")
    page.evaluate("navigator.clipboard.writeText('ial')")
    page.keyboard.press("Control+v")
    ime = page.context.new_cdp_session(page)
    ime.send("Input.imeSetComposition", {"text": "e", "selectionStart": 1, "selectionEnd": 1})
    ime.send("Input.insertText", {"text": "\u00e9"})
    ime.detach()
    try:
        expect(normal).to_have_count(2, timeout=10000)
    except AssertionError:
        print("Observed input length", len(edits), flush=True)
        raise
    print("Edit sequence through remote field confirmation (ms)", round(1000 * (time.monotonic() - start)), flush=True)
    if not baseline:
        page.wait_for_function("() => !!navigator.serviceWorker.controller")
        # A page outside the shell, an API and a query must all bypass the cache.
        cached = page.evaluate("""async () => {
            for (const url of ['/activity', '/api/browser/tabs', '/shell.js?private=fixture']) await fetch(url);
            return (await Promise.all((await caches.keys()).map(async key =>
                (await (await caches.open(key)).keys()).map(r => new URL(r.url).pathname + new URL(r.url).search)
            ))).flat();
        }""")
        assert "/shell.js" in cached and all(p == "/" or p.endswith((".css", ".js", ".svg", ".png", ".webmanifest")) for p in cached)
        api(page, "/auth/logout", {})
        page.wait_for_url(BASE + "/signin")
        assert page.evaluate("fetch('/api/browser/tabs').then(r => r.status)") == 401
        print("PASS static shell cache and sign-out while viewing a browser tab")
    page.context.close()
    return branch


def cutover():
    def signed_in(client, path):
        data = dict(username="fixture", secret=PASSWORD)
        if path == "/auth/setup":
            data["credential_kind"] = "password"
        client.request("POST", path, json.dumps(data), {"Content-Type": "application/json"})
        response = client.getresponse()
        assert response.status == 200
        cookie = response.getheader("Set-Cookie").split(";")[0]
        client.close()
        return cookie

    def secure():
        return HTTPSConnection("localhost", 7460, context=ssl.create_default_context(cafile="root.crt"))

    with trunk(False, legacy=True, folder="cutover"):
        old = signed_in(HTTPConnection(HOST, 7460), "/auth/setup")
    with trunk(False, folder="cutover"):
        client = secure()
        client.request("GET", "/api/v1/me", headers={"Cookie": old})
        assert client.getresponse().status == 401
        client.close()
        new = signed_in(secure(), "/auth/login")
    with trunk(False, "renewed", folder="cutover"):
        client = secure()
        client.request("GET", "/api/v1/me", headers={"Cookie": new})
        assert client.getresponse().status == 200
        client.close()
    print("PASS one-time sign-out and session continuity after renewal")


def run():
    if not __debug__ or {item.name for item in Path("/sys/class/net").iterdir()} != {"lo"}:
        raise RuntimeError("Run with assertions enabled in the networkless test container.")
    os.umask(0o077)
    os.chdir("/tmp")
    certificates()
    if not baseline:
        bad_settings()
    with ExitStack() as stack:
        agent = subprocess.Popen(["bash", "/opt/opry/start.sh"], stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        stack.callback(agent.terminate)
        stack.enter_context(serve(Site))
        pw = stack.enter_context(sync_playwright())
        browser = pw.chromium.launch(executable_path="/usr/bin/chromium", env=dict(os.environ, HOME="/tmp"))
        stack.callback(browser.close)
        for proxy in ([True] if baseline else [True, False]):
            seen.clear()
            edits.clear()
            with trunk(proxy), serve(Proxy if proxy else Relay):
                if not baseline:
                    boundaries(browser, proxy)
                branch = phone(browser, proxy)
                if proxy:
                    assert seen["/auth/setup"] == seen["/auth/login"] == 1
                    assert seen["POST"] == 2 and seen["PATCH"] == seen["PUT"] == 1
                    assert seen["/api/direct/verify"] == seen["/api/direct/accounts"] == 2
                    assert seen["/api/v1/controllers"] == 1
                    assert edits == [*"helloo", "Backspace", *"!trial\u00e9"], "unexpected input sequence at the proxy"
                    print("PASS terminating proxy read both credentials and the complete edit sequence")
                else:
                    assert seen["blocks"] > 0 and not seen["exposed"]
                    print("PASS TLS relay, correct remote result without visible HTTP")
        if not baseline:
            cutover()
            refused_start()
            for cert in ("renewed", "server"):
                with trunk(False, cert):
                    conn = HTTPSConnection("localhost", 7460, context=ssl.create_default_context(cafile="root.crt"))
                    conn.connect()
                    assert conn.sock.getpeercert(True) == ssl.PEM_cert_to_DER_cert(Path(cert + ".crt").read_text())
                    conn.request("HEAD", branch)
                    assert conn.getresponse().status == 200
                    conn.close()
            print("PASS refused downgrade, certificate replacement and rollback, unchanged speaker address")


if __name__ == "__main__":
    baseline = "--baseline" in sys.argv
    run()
