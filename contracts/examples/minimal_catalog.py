"""The smallest catalog service that answers the media-catalog contract, major 1.

    python minimal_catalog.py --key my-secret-key --stream https://radio.example/streams

Then give a picker the address http://<this machine>:8765 and the key. It offers one source
with two titles; a title's address is the --stream prefix, then its id and ".mp3".

Replace SOURCE, TITLES and address_of() with your own. Standard library only. It is for a
home network: do not put it on the internet.
"""

import argparse
import hmac
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

SOURCE = {"id": "radio", "name": "My radio", "kinds": ["radio"], "icon": False}
TITLES = [
    {"id": "morning", "source": "radio", "kind": "radio", "title": "Morning station", "availability": "available", "layouts": ["single"]},
    {"id": "evening", "source": "radio", "kind": "radio", "title": "Evening station", "availability": "available", "layouts": ["single"]},
]
CONNECTION = {
    "format": "media-connection",
    "version": 1,
    "name": "My radio",
    "profiles": [{"id": "media-catalog", "major": 1, "features": []}],
    "grants": ["catalog"],
}


def address_of(title, prefix):
    """The address a speaker plays for a title. Asking again must give the same one."""
    return {"id": title["id"], "item": title["id"], "url": f"{prefix}/{title['id']}.mp3", "content_type": "audio/mpeg", "title": title["title"]}


class Catalog(BaseHTTPRequestHandler):
    key = ""
    prefix = ""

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

    def title(self, title_id):
        return next((title for title in TITLES if title["id"] == title_id), None)

    def do_GET(self):  # noqa: N802 (the name the standard library calls)
        if not self.allowed():
            return
        address = urlsplit(self.path)
        parts = [part for part in address.path.split("/") if part]
        asked = parse_qs(address.query)
        if parts == ["connection"]:
            return self.answer(200, CONNECTION)
        if parts == ["sources"]:
            return self.answer(200, {"sources": [SOURCE]})
        if parts == ["items"]:
            wanted = [t for t in TITLES if asked.get("source", [t["source"]])[0] == t["source"] and asked.get("kind", [t["kind"]])[0] == t["kind"]]
            return self.answer(200, {"items": wanted, "next_cursor": None})
        if len(parts) == 2 and parts[0] == "items" and self.title(parts[1]):
            return self.answer(200, self.title(parts[1]))
        if parts == ["streams"]:
            return self.answer(200, {"streams": [address_of(title, self.prefix) for title in TITLES]})
        return self.answer(404, {"error": "not_found"})

    def do_POST(self):  # noqa: N802
        if not self.allowed():
            return
        parts = [part for part in urlsplit(self.path).path.split("/") if part]
        title = self.title(parts[1]) if len(parts) == 3 and parts[0] == "items" and parts[2] == "streams" else None
        if title is None:
            return self.answer(404, {"error": "not_found"})
        try:
            wanted = json.loads(self.rfile.read(min(int(self.headers.get("Content-Length", "0")), 4096)) or b"{}")
        except ValueError:
            return self.answer(400, {"error": "invalid"})
        if not isinstance(wanted, dict) or wanted.get("layout", "single") not in title["layouts"]:
            return self.answer(400, {"error": "invalid"})
        if wanted.get("listener") is not None:  # these titles play one way for everyone
            return self.answer(409, {"error": "listener_unavailable"})
        return self.answer(200, {"streams": [address_of(title, self.prefix)]})

    def log_message(self, *_):  # say nothing: a log line would carry paths
        pass


def main():
    options = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    options.add_argument("--key", required=True, help="the key a picker must send")
    options.add_argument("--stream", required=True, help="the start of every title's address, such as https://radio.example/streams")
    options.add_argument("--listen", default="127.0.0.1:8765", help="where to listen (default 127.0.0.1:8765)")
    chosen = options.parse_args()
    Catalog.key, Catalog.prefix = chosen.key, chosen.stream.rstrip("/")
    host, _, port = chosen.listen.rpartition(":")
    print(f"Answering media-catalog at http://{chosen.listen}", flush=True)
    ThreadingHTTPServer((host, int(port)), Catalog).serve_forever()


if __name__ == "__main__":
    main()
