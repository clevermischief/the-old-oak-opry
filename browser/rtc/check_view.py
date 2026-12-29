"""Networkless phone build, with the real front door and real sibling worker."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
from http.client import HTTPConnection

from playwright.sync_api import expect, sync_playwright

import check_secure_input as base


VIEW = "/browser"
OFFER = "/api/browser/offer"
HOME = "--home" in sys.argv


class Monitor(base.Proxy):
    def do_POST(self):
        if self.path.split("?")[0] == "/api/browser":
            base.seen["browser"] += 1
        if self.path != OFFER:
            return self.forward()
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        assert all(set(item) == {"type", "sdp"} and item["type"] == "offer" for item in json.loads(raw))
        client = base.upstream()
        try:
            headers = {k: self.headers[k] for k in ("Host", "Origin", "Cookie", "Content-Type") if k in self.headers}
            headers.update({"X-Forwarded-Proto": "https", "X-Forwarded-For": self.client_address[0]})
            client.request("POST", OFFER, raw, headers)
            reply = client.getresponse()
            self.send_response(reply.status)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(reply.read())
            base.seen["answer"] += int(reply.status == 200)
        finally:
            client.close()


def setup(page):
    page.goto(base.BASE + "/setup")
    page.fill("#setup-username", "fixture")
    page.fill("#setup-secret", base.PASSWORD)
    page.fill("#setup-confirm", base.PASSWORD)
    page.click("#setup-submit")
    page.wait_for_url(base.BASE + "/")
    page.context.grant_permissions(["clipboard-read", "clipboard-write"], origin=base.BASE)


def offer(page):
    return page.evaluate("""async path => (await fetch(path, {
        method:"POST", headers:{"Content-Type":"application/json"}, body:"[]"
    })).status""", OFFER)


def visit(page):
    page.goto(base.BASE + VIEW)
    expect(page.locator("#connection")).to_contain_text("WebRTC connected")
    page.locator("#screen").wait_for()
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.fill("#url", "http://localhost:8080/synthetic")
    page.get_by_role("button", name="Open", exact=True).tap()
    expect(page.locator("#origin")).to_contain_text("localhost:8080")
    field = page.get_by_label("Remote text field", exact=True)
    field.tap()
    expect(field).to_be_focused()
    page.keyboard.type("helloo")
    page.keyboard.press("Backspace")
    page.evaluate("navigator.clipboard.writeText('!')")
    page.keyboard.press("Control+v")
    secret = page.get_by_label("Remote password field", exact=True)
    secret.tap()
    expect(secret).to_be_focused()
    page.keyboard.type("trial")
    page.keyboard.insert_text("é")
    expect(field).to_have_count(2)
    page.locator("#down").tap()
    expect(secret).to_have_count(0)
    assert not base.seen["browser"] and not base.edits and base.seen["answer"]
    print("PASS protected navigation, visible picture, exact text and password, paste and scrolling", flush=True)
    base.api(page, "/auth/logout", {})
    page.wait_for_url("**/signin*")
    assert not base.seen["browser"] and not base.edits
    print("PASS live session revocation and no browser POST through the HTTPS terminator", flush=True)


def check_proxy(cookie):
    headers = {"Host": "localhost:7443", "Cookie": cookie, "X-Forwarded-Proto": "https", "X-Forwarded-For": base.HOST}
    for override in [{"Host": "wrong"}, {"X-Forwarded-Proto": "http"}, {"Forwarded": "for=127.0.0.1"},
                     {"X-Forwarded-For": "127.0.0.3, 127.0.0.1"}, {"X-Forwarded-Proto": "https,http"}]:
        client = base.upstream()
        try:
            client.request("POST", OFFER, b"[]", headers={"Origin": base.BASE, "Content-Type": "application/json"} | headers | override)
            assert client.getresponse().status == 404
        finally:
            client.close()
    client = HTTPConnection(base.HOST, 7460)
    try:
        client.request("POST", OFFER, b"[]", headers={"Origin": base.BASE, "Content-Type": "application/json"} | headers)
        assert client.getresponse().status == 404
    finally:
        client.close()
    print("PASS wrong host, scheme, ambiguous headers and direct HTTP refused", flush=True)


def check(browser):
    context = browser.new_context(viewport={"width": 360, "height": 780}, is_mobile=True, has_touch=True)
    page = context.new_page()
    page.set_default_timeout(12000)
    page.goto(base.BASE + "/setup")
    assert offer(page) == 401
    setup(page)
    upstream = base.upstream()
    try:
        cookie = "; ".join(c["name"] + "=" + c["value"] for c in context.cookies())
        if HOME:
            check_proxy(cookie)
        upstream.request("POST", OFFER, b"[]", {"Content-Type": "application/json", "Cookie": cookie,
                                                "Host": "localhost:7443",
                                                "X-Forwarded-Proto": "https", "X-Forwarded-For": base.HOST})
        assert upstream.getresponse().status == (404 if HOME else 403)
    finally:
        upstream.close()
    base.api(page, "/api/v1/users", dict(username="reader", credential_kind="none",
                                       memberships=[{"group_id": "default", "role": "library"}]))
    base.api(page, "/auth/logout", {})
    base.api(page, "/auth/login", dict(username="reader"))
    assert offer(page) == 403
    base.api(page, "/auth/logout", {})
    base.api(page, "/auth/login", dict(username="fixture", secret=base.PASSWORD))
    print("PASS signed-out, missing origin and Library-only access denied", flush=True)
    page.route("**" + OFFER, lambda route: route.fulfill(status=403))
    page.goto(base.BASE + VIEW)
    expect(page.locator("#connection")).to_contain_text("WebRTC unavailable")
    assert not list(Path("/dev/shm").glob("opry-timing-*")) and not base.seen["browser"]
    assert page.locator("main").evaluate("form => form.inert")
    page.unroute("**" + OFFER)
    try:
        visit(page)
    except Exception:
        print("Test state", page.locator("#connection").all_text_contents(), "answers", base.seen["answer"], flush=True)
        raise
    context.close()


def direct(browser):
    page = browser.new_page(viewport={"width": 390, "height": 844}, is_mobile=True, has_touch=True)
    page.set_default_timeout(12000)
    setup(page)
    page.goto(base.BASE + VIEW)
    page.locator("#screen").wait_for()
    expect(page.locator("#connection")).to_contain_text("WebRTC connected")
    print("PASS native HTTPS", flush=True)
    page.context.close()


if __name__ == "__main__":
    if not __debug__ or {item.name for item in Path("/sys/class/net").iterdir()} != {"lo"}:
        raise RuntimeError("Only run inside the networkless browser fixture with assertions")
    os.umask(0o077)
    os.chdir("/tmp")
    base.Proxy = Monitor
    base.baseline = False
    base.certificates()
    with ExitStack() as stack:
        agent = subprocess.Popen(["bash", "/opt/opry/start.sh"], stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        stack.callback(agent.terminate)
        stack.enter_context(base.serve(base.Site))
        stack.enter_context(base.serve(Monitor))
        pw = stack.enter_context(sync_playwright())
        chromium = pw.chromium.launch(executable_path="/usr/bin/chromium", env=dict(os.environ, HOME="/tmp"),
                                      args=["--allow-loopback-in-peer-connection", "--disable-features=WebRtcHideLocalIpsWithMdns"])
        stack.callback(chromium.close)
        os.environ.pop("OPRY_WEBRTC_UDP", None)
        if HOME:
            base.upstream = lambda: HTTPConnection(base.HOST, 7460, source_address=("127.0.0.2", 0))
            os.environ.update(OPRY_ENV="home", OPRY_PUBLIC_URL=base.BASE,
                              OPRY_WEBRTC_HTTP_PROXY="127.0.0.2")
        with base.trunk(True, legacy=HOME, folder="off"):
            context = chromium.new_context(service_workers="block")
            page = context.new_page()
            setup(page)
            status = offer(page)
            assert status == 404, status
            status = page.evaluate("""async () => (await fetch("/api/browser", {
                method:"POST", headers:{"Content-Type":"application/json"},
                body:JSON.stringify({action:"text",text:"control"})
            })).status""")
            assert status == 403 and base.seen["browser"] == 1 and base.edits == list("control")
            base.seen.clear()
            base.edits.clear()
            print("PASS proxy detected plaintext control, server refused stale client and disabled signaling", flush=True)
            # The signed-in home page can keep an event stream open.
            page.wait_for_load_state("load")
            page.goto("about:blank")
            context.close()
        os.environ["OPRY_WEBRTC_UDP"] = "127.0.0.1:7470"
        with base.trunk(True, legacy=HOME, folder="enabled"):
            check(chromium)
        if not HOME:
            with base.trunk(False, folder="direct"):
                base.BASE = "https://localhost:7460"
                direct(chromium)
