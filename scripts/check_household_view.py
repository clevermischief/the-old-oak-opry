"""Playwright client for check_household.py. Only use in the disposable phone container."""
import json
import os
import sys

from playwright.sync_api import expect, sync_playwright


def check():
    login, pin, erase = json.load(sys.stdin)
    origin = "https://127.0.0.1:7460"
    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path="/usr/bin/chromium", env=dict(os.environ, HOME="/tmp"),
            args=["--ignore-certificate-errors-spki-list=" + pin, "--allow-loopback-in-peer-connection",
                  "--disable-features=WebRtcHideLocalIpsWithMdns"],
        )
        page = browser.new_page(viewport={"width": 390, "height": 844}, is_mobile=True, has_touch=True)
        page.set_default_timeout(15000)
        requests = []
        page.on("request", lambda req: requests.append(req.url.split("?")[0]) if req.method == "POST" else None)
        page.goto(origin + "/signin")
        page.fill("#username", login["username"])
        page.fill("#secret", login["secret"])
        page.tap("#signin-submit")
        page.wait_for_url(origin + "/")
        page.goto(origin + "/browser")
        expect(page.locator("#connection")).to_contain_text("WebRTC connected", timeout=15000)
        picture = page.locator("#screen")
        expect(picture).to_be_visible(timeout=15000)
        if not picture.evaluate("image => image.decode().then(() => image.naturalWidth > 0)"):
            raise RuntimeError("The installed browser returned no picture")
        if erase:
            page.get_by_text("Erase this browser", exact=True).tap()
            page.tap("#wipe")
            page.tap("#wipe-sure")
            expect(page.locator("#status")).to_contain_text("Erase requested")
        if origin + "/api/browser" in requests or origin + "/api/browser/offer" not in requests:
            raise RuntimeError("Unexpected browser transport")
        browser.close()


if __name__ == "__main__":
    check()
