"""Run a generated moving video and an actual MP3 listener together on the local trial stack."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import subprocess
import tempfile
import time

from check import ROOT, api, await_root, frequencies, gesture, local_page

NAME = "opry-browser-check-video"
SECONDS = 90
PAGE = """<!doctype html><body style="margin:0"><button style="display:block;width:150px;height:60px"
onclick="document.querySelector('video').play()">Play clip</button>
<video src="/clip.webm" width="320" height="180" playsinline></video>
<script>
const video = document.querySelector('video');
let last = -1;
function progress(now, frame) {
  const bucket = Math.floor(frame.mediaTime / 5) * 5;
  if (bucket !== last) { last = bucket; fetch('/frame-' + bucket); }
  video.requestVideoFrameCallback(progress);
}
video.requestVideoFrameCallback(progress);
</script>"""


def make_fixture(folder):
    Path(folder, "index.html").write_text(PAGE, encoding="utf-8")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=12",
                    "-f", "lavfi", "-i", "sine=frequency=440", "-t", str(SECONDS + 8),
                    "-c:v", "libvpx", "-deadline", "realtime", "-cpu-used", "8", "-b:v", "220k",
                    "-c:a", "libopus", str(Path(folder, "clip.webm"))], check=True)


def exercise(path):
    gesture("open", address=f"http://{NAME}:8080/")
    picture = lambda: gesture("picture", width=390, height=550, live=True)
    shot = picture()
    gesture("tap", frame=shot["frame"], x=60, y=30)
    await_root(lambda r: r["state"] == "playing", "video failed to start")
    captures = 0
    with ThreadPoolExecutor(max_workers=1) as pool:
        listener = pool.submit(frequencies, path, SECONDS)
        while not listener.done():
            assert picture()["image"].startswith("/9j/")
            captures += 1
            time.sleep(.24)
        notes, quiet = listener.result()
    assert notes == {440} and quiet <= 4, (notes, quiet)
    logs = subprocess.check_output(["docker", "logs", NAME], stderr=subprocess.STDOUT, text=True)
    frames = {int(t) for t in re.findall(r"GET /frame-(\d+)", logs)}
    assert set(range(0, SECONDS, 5)).issubset(frames), "video frames stopped advancing"
    print(f"Passed {SECONDS}s of decoded branch audio and advancing video with {captures} live pictures.")


def run():
    await_root(lambda r: r["connected"], "run browser/check.py to prepare the local root")
    with tempfile.TemporaryDirectory(prefix="opry-generated-video-") as folder:
        make_fixture(folder)
        with local_page(NAME, folder):
            branch = api(f"/api/v1/roots/{ROOT}/branches", {"label":"Local video check"})
            try:
                assert branch["address"].startswith("/s/"), "local stack required"
                exercise(branch["address"])
            finally:
                api("/api/v1/branches/" + branch["id"], method="DELETE")
                gesture("fixture")


if __name__ == "__main__":
    run()
