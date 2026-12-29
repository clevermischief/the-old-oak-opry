"""Verify the regular browser page on a synthetic, delayed HTTPS connection."""
from playwright.sync_api import expect


def check_response(page):
    meter = page.locator("#response-time")
    expect(page.locator("#screen")).to_be_visible(timeout=12000)
    expect(meter).to_contain_text("ms", timeout=4000)
    page.locator("#tabs-panel").evaluate("panel => panel.open = false")
    page.locator("#viewport").scroll_into_view_if_needed()
    before = page.locator("#viewport").bounding_box()
    held = []
    page.route("**/api/browser", lambda route: held.append(route))
    try:
        expect(meter).to_contain_text("Slow")
        expect(meter).to_contain_text("Waiting")
        assert held and before == page.locator("#viewport").bounding_box()
        assert meter.evaluate("el => el.getBoundingClientRect().right <= innerWidth")
        held.pop().abort()
        expect(meter).to_have_text("No reply")
    finally:
        page.unroute("**/api/browser")
    expect(meter).to_contain_text("ms", timeout=5000)
    assert page.locator("#response-state").text_content() == "Responding"
    print("PASS response time, slow, waiting, stable screen, failure and recovery", flush=True)
