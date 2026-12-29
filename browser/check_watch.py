"""Verify the private playback watch against errors from an isolated test page."""
from pathlib import Path
import subprocess
import tempfile

from check import gesture, local_page

NAME = "opry-browser-check-errors"
PRIVATE = "synthetic-private-marker"


def run():
    with tempfile.TemporaryDirectory(prefix="opry-generated-errors-") as folder:
        page = f"""<!doctype html><button style="display:block" onclick="console.error('{PRIVATE}'); fetch('/missing?{PRIVATE}');
        document.querySelector('video').play().catch(()=>{{}})">Test</button>
        <video src="/broken.webm" preload="none"></video>"""
        Path(folder, "index.html").write_text(page, encoding="utf8")
        Path(folder, "broken.webm").write_bytes(b"generated invalid video")
        with local_page(NAME, folder):
            gesture("open", address=f"http://{NAME}:8080/")
            shot = gesture("picture", width=390, height=550, live=True)
            cmd = ["docker", "exec", "opry-browser-check-browser-1", "timeout", "8", "opry", "browser-watch"]
            try:
                with subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True) as watch:
                    lines = []
                    for line in watch.stdout:
                        lines.append(line)
                        if "Capture ready" in line:
                            gesture("tap", frame=shot["frame"], x=25, y=19)
                    assert watch.wait() == 124, "watch did not run until the test client detached"
                output = "".join(lines)
                assert "WebGL " in output and "Capture ready" in output
                assert "HTTP 404 fetch" in output and "page console error" in output and "media player observed" in output, output
                assert PRIVATE not in output and NAME not in output and "/missing" not in output and "broken.webm" not in output
                print("Capture saw a console error, failed fetch and media player. Fixture text and addresses stayed private.")
            finally:
                gesture("fixture")


if __name__ == "__main__":
    run()
