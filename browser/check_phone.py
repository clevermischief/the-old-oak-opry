"""Optional touch UI regression. Requires Playwright and its Chromium on the development machine.

Start the stack with OPRY_BROWSER_DRIVER=pipe: only that driver offers the whole-page still."""
import os
import tempfile
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

from check import BASE, gesture, local_page

NAME = "opry-browser-check-fields"
PAGE = """<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><body style="height:1800px">
<input aria-label="Words"><input type=password aria-label="Password">
<button style="position:absolute;top:850px" onclick="document.body.dataset.tap='yes'">Bottom</button>
<input style="position:absolute;top:1000px">
<script>
const inputs = document.querySelectorAll('input');
document.oninput = () => {
  if (inputs[0].value === 'hello!' && inputs[1].value === 'trialé') {
    if (!document.querySelector('textarea')) document.body.prepend(document.createElement('textarea'));
  }
};
</script>"""


def exercise(page):
    frames = []
    def track(response):
        if response.url.endswith("/api/browser") and response.request.post_data_json["action"] == "picture" and response.ok:
            frames.append(True)
    page.on("response", track)
    page.goto(BASE + "/browser")
    page.locator("#screen").wait_for()
    page.locator("#url").fill(f"http://{NAME}:8080/")
    page.get_by_role("button", name="Open", exact=True).tap()
    expect(page.locator("#origin")).to_contain_text(NAME)
    normal = page.get_by_label("Remote text field", exact=True)
    secret = page.get_by_label("Remote password field", exact=True)
    expect(normal).to_have_count(1)
    normal.tap()
    expect(normal).to_be_focused()
    page.keyboard.type("helloo")
    page.keyboard.press("Backspace")
    page.context.grant_permissions(["clipboard-read", "clipboard-write"], origin=BASE)
    page.evaluate("navigator.clipboard.writeText('!')")
    page.keyboard.press("Control+v")
    secret.tap()
    expect(secret).to_be_focused()
    assert secret.get_attribute("type") == "password"
    page.keyboard.type("trial")
    before = len(frames)
    page.wait_for_timeout(1200)
    assert len(frames) >= before + 2
    ime = page.context.new_cdp_session(page)
    ime.send("Input.imeSetComposition", {"text":"e","selectionStart":1,"selectionEnd":1})
    ime.send("Input.insertText", {"text":"é"})
    ime.detach()
    # Only the fixture knows the remote values. It adds a field when they match exactly.
    expect(normal).to_have_count(2)
    page.locator("#down").tap()
    page.locator("#down").tap()
    expect(secret).to_have_count(0)
    expect(normal).to_have_count(1)
    normal.tap()
    page.keyboard.type("below the fold")
    expect(normal).to_be_focused()
    page.set_viewport_size({"width":844,"height":390})
    page.wait_for_timeout(600)
    page.locator("summary", has_text="Browser settings").tap()
    page.get_by_role("button", name="Show whole-page still").tap()
    expect(secret).to_have_count(1)
    page.wait_for_timeout(500)
    before = len(frames)
    page.wait_for_timeout(700)
    assert len(frames) == before
    page.get_by_role("button", name="Switch to live view").tap()
    page.wait_for_timeout(850)
    assert len(frames) > before
    print("Passed touch UI: live on open, overlapping native fields, password mask, ordered edits, scroll, rotation and optional still.")


def run():
    with tempfile.TemporaryDirectory(prefix="opry-generated-fields-") as folder:
        Path(folder, "index.html").write_text(PAGE, encoding="utf-8")
        with local_page(NAME, folder):
            with sync_playwright() as playwright:
                browser = playwright.chromium.launch(executable_path=os.environ.get("OPRY_TEST_CHROMIUM"))
                page = browser.new_page(viewport={"width":390,"height":844}, is_mobile=True, has_touch=True)
                try:
                    exercise(page)
                finally:
                    browser.close()
                    gesture("fixture")


if __name__ == "__main__":
    run()
