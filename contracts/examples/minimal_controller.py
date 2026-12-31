"""The smallest speaker controller that answers the speaker-controller contract, major 1.

    python minimal_controller.py --key my-secret-key

Then give a stream server the address http://<this machine>:8766 and the key. It has two
pretend speakers and prints what it is asked to do. Replace start() and stop() with your
own way of making a speaker play.

Standard library only. It is for a home network: do not put it on the internet.
"""

import argparse
import hmac
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlsplit

SPEAKERS = {
    "kitchen": {"id": "kitchen", "name": "Kitchen", "online": True, "playing": "idle", "stream_url": None},
    "bedroom": {"id": "bedroom", "name": "Bedroom", "online": False, "playing": "idle", "stream_url": None},
}


def start(speaker, address):
    """Make the speaker play the address. The speaker fetches it; this program never does."""
    print(f"{speaker['name']}: play an address", flush=True)  # never print the address: it may be a secret
    speaker.update(playing="stream", stream_url=address)


def stop(speaker):
    print(f"{speaker['name']}: stop", flush=True)
    speaker.update(playing="idle", stream_url=None)


class Controller(BaseHTTPRequestHandler):
    key = ""

    def answer(self, status, body):
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Cache-Control", "no-store")
        if status == 401:
            self.send_header("WWW-Authenticate", "Bearer")
        self.end_headers()
        self.wfile.write(raw)

    def allowed(self):
        sent = self.headers.get("Authorization", "")
        if hmac.compare_digest(sent.encode(), f"Bearer {self.key}".encode()):
            return True
        self.answer(401, {"error": "key_invalid"})
        return False

    def do_GET(self):  # noqa: N802 (the name the standard library calls)
        if not self.allowed():
            return
        if urlsplit(self.path).path.rstrip("/") == "/speakers":
            return self.answer(200, {"speakers": list(SPEAKERS.values())})
        return self.answer(404, {"error": "not_found"})

    def do_POST(self):  # noqa: N802
        if not self.allowed():
            return
        parts = [unquote(part) for part in urlsplit(self.path).path.split("/") if part]
        if len(parts) != 3 or parts[0] != "speakers" or parts[2] not in ("play", "stop"):
            return self.answer(404, {"error": "not_found"})
        speaker = SPEAKERS.get(parts[1])
        if speaker is None:
            return self.answer(403, {"error": "not_allowed"})
        try:
            body = json.loads(self.rfile.read(min(int(self.headers.get("Content-Length", "0")), 8192)) or b"{}")
        except ValueError:
            body = None
        if not isinstance(body, dict):
            return self.answer(400, {"error": "invalid"})
        if not speaker["online"]:
            return self.answer(409, {"error": "offline"})
        if parts[2] == "stop":
            stop(speaker)
            return self.answer(200, {"result": "sent"})
        address = body.get("stream_url")
        if not isinstance(address, str) or not address.startswith(("http://", "https://")):
            return self.answer(404, {"error": "no_source"})
        if body.get("occupancy") == "if_idle" and speaker["playing"] != "idle":
            return self.answer(409, {"error": "in_use"})
        start(speaker, address)
        return self.answer(200, {"result": "sent"})

    def log_message(self, *_):  # say nothing: a log line would carry paths
        pass


def main():
    options = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    options.add_argument("--key", required=True, help="the key a stream server must send")
    options.add_argument("--listen", default="127.0.0.1:8766", help="where to listen (default 127.0.0.1:8766)")
    chosen = options.parse_args()
    Controller.key = chosen.key
    host, _, port = chosen.listen.rpartition(":")
    print(f"Answering speaker-controller at http://{chosen.listen}", flush=True)
    ThreadingHTTPServer((host, int(port)), Controller).serve_forever()


if __name__ == "__main__":
    main()
