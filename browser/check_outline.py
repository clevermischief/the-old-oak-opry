"""The page outline on the disposable display-driven stack: it lists what a page says, and never what was typed."""
from pathlib import Path
import tempfile
import time

from check import ROOT, api, await_root, local_page, roots

HOST = "http://opry-outline-fixture:8080"
PRIVATE = ["private-card-123", "hunter2secret", "typed-note-xyz"]
PAGE = """<!doctype html><meta charset="utf-8"><title>Outline fixture</title>
<h1>North County</h1>
<p>Visible words</p>
<button aria-label="Library Summary and Switcher"><canvas aria-label="Logo for “North County”" width="96" height="96"></canvas></button>
<img alt="Audiobook: 'Oak'. Cover image." width="120" height="120" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=">
<label>Card number <input value="private-card-123"></label>
<label>PIN <input type="password" value="hunter2secret"></label>
<div contenteditable="true">typed-note-xyz</div>
"""


def outline():
    for _ in range(40):
        try:
            api("/api/browser", {"action": "picture", "width": 900, "height": 1200, "live": True})
            found = api("/api/browser", {"action": "outline"})
            if found.get("address", "").startswith(HOST) and found.get("nodes"):
                return found
        except OSError:
            pass
        time.sleep(0.25)
    raise AssertionError("the outline never showed the fixture page")


def main():
    if not any(root["id"] == ROOT for root in roots()):
        api("/api/v1/roots", {"id": ROOT, "name": "Browser trial", "kind": "browser"})
    await_root(lambda root: root["connected"], "browser did not connect")
    with tempfile.TemporaryDirectory() as folder:
        Path(folder, "index.html").write_text(PAGE, encoding="utf8")
        with local_page("opry-outline-fixture", folder):
            api("/api/browser", {"action": "open", "address": HOST + "/"})
            found = outline()
    names = [node["name"] for node in found["nodes"]]
    text = "\n".join(names)
    for wanted in ["North County", "Visible words", "Library Summary and Switcher", "Logo for “North County”", "Audiobook: 'Oak'. Cover image.", "Card number"]:
        assert any(wanted in name for name in names), f"the outline lacks {wanted!r}: {names}"
    for secret in PRIVATE:
        assert secret not in text, f"the outline gave what was typed into a field: {secret!r}"
    logo = next(node for node in found["nodes"] if node["name"].startswith("Logo for"))
    assert logo["w"] >= 90 and logo["h"] >= 90, f"the logo's place is wrong: {logo}"
    assert all(isinstance(node["role"], int) for node in found["nodes"]) and found["more"] is False
    print("Outline names and places, and nothing typed into a field, passed.")
    print("  the logo drawing has role", logo["role"], "and the cover image has role", next(n["role"] for n in found["nodes"] if "Cover image" in n["name"]))


if __name__ == "__main__":
    main()
