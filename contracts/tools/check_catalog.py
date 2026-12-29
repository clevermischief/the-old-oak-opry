"""Checks a catalog service against the media-catalog contract, major 1.

    python check_catalog.py BASE KEY [--make-address]

BASE is the address a person would give a picker, such as http://127.0.0.1:8765. The check
only reads. With --make-address it also asks for one title's address, twice, which a
service is allowed to answer by making one.

It prints one line for each thing it checked and ends with a count. Standard library only.
"""

import argparse
import json
import re
import sys
import urllib.error
import urllib.request
from urllib.parse import urlsplit

ID = re.compile(r"^(?![.]{1,2}$)[A-Za-z0-9._~-]{1,128}$")
KINDS = {"audiobook", "music", "podcast", "radio", "video", "other"}
PICTURES = {"image/jpeg", "image/png", "image/webp"}
MOST_JSON, MOST_PICTURE, MOST_PAGES = 4 << 20, 2 << 20, 20


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_):
        return None  # a redirect is a failure: the key is never carried somewhere else


class Check:
    def __init__(self, base, key):
        self.base, self.key = base.rstrip("/"), key
        self.opener = urllib.request.build_opener(NoRedirect)
        self.passed = self.failed = 0

    def say(self, good, what, why=""):
        if good:
            self.passed += 1
        else:
            self.failed += 1
        print(("ok    " if good else "FAIL  ") + what + (f": {why}" if why and not good else ""))
        return good

    def call(self, method, path, body=None, key=None, most=MOST_JSON):
        """One call. Returns the status, the headers and the body's bytes."""
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.base + path, data=data, method=method)
        request.add_header("Authorization", "Bearer " + (self.key if key is None else key))
        request.add_header("Accept", "application/json")
        if data is not None:
            request.add_header("Content-Type", "application/json")
        try:
            with self.opener.open(request, timeout=15) as response:
                return response.status, response.headers, response.read(most + 1)
        except urllib.error.HTTPError as refusal:
            return refusal.code, refusal.headers, refusal.read(most + 1)

    def json(self, method, path, body=None, key=None, want=200):
        """A call that should answer JSON with this status. Returns the object, or None."""
        what = f"{method} {path.split('?')[0]}"
        try:
            status, headers, raw = self.call(method, path, body, key)
        except OSError as trouble:
            self.say(False, what, f"no answer ({type(trouble).__name__})")
            return None
        if not self.say(status == want, f"{what} answers {want}", f"it answered {status}"):
            return None
        self.say(headers.get("Cache-Control", "").lower() == "no-store", f"{what} says Cache-Control: no-store")
        if not self.say(headers.get_content_type() == "application/json" and len(raw) <= MOST_JSON, f"{what} is JSON of a sane size"):
            return None
        try:
            return json.loads(raw)
        except ValueError:
            self.say(False, f"{what} parses as JSON")
            return None

    def refusal(self, method, path, body, status, code, key=None):
        answer = self.json(method, path, body, key, want=status)
        if answer is not None:
            self.say(isinstance(answer, dict) and answer.get("error") == code, f"that refusal's error is {code!r}", f"it was {answer!r}"[:120])

    def connection(self):
        answer = self.json("GET", "/connection")
        if not isinstance(answer, dict):
            return False
        self.say(answer.get("format") == "media-connection" and answer.get("version") == 1, "the connection is media-connection, version 1")
        self.say(isinstance(answer.get("name"), str) and answer["name"].strip() != "", "the service says what it is called")
        profiles = answer.get("profiles") if isinstance(answer.get("profiles"), list) else []
        return self.say(any(isinstance(p, dict) and p.get("id") == "media-catalog" and p.get("major") == 1 for p in profiles), "it offers media-catalog, major 1")

    def sources(self):
        answer = self.json("GET", "/sources")
        found = answer.get("sources") if isinstance(answer, dict) else None
        if not self.say(isinstance(found, list) and found, "there is at least one source"):
            return {}
        good = all(isinstance(s, dict) and isinstance(s.get("id"), str) and ID.match(s["id"]) and isinstance(s.get("name"), str) and s["name"] for s in found)
        self.say(good, "every source has a safe id and a name")
        kinds = all(isinstance(s.get("kinds"), list) and set(s["kinds"]) <= KINDS for s in found if isinstance(s, dict))
        self.say(kinds, "every source's kinds are ones the contract names")
        return {s["id"]: s for s in found if isinstance(s, dict) and isinstance(s.get("id"), str)}

    def items(self, sources):
        titles, cursor, pages = [], None, 0
        while pages < MOST_PAGES:
            answer = self.json("GET", "/items" + (f"?cursor={cursor}" if cursor else ""))
            if not isinstance(answer, dict) or not isinstance(answer.get("items"), list):
                self.say(False, "the titles answer has a list called items")
                break
            titles += answer["items"]
            cursor, pages = answer.get("next_cursor"), pages + 1
            if not isinstance(cursor, str):
                break
        self.say(pages < MOST_PAGES, f"the list ends within {MOST_PAGES} pages")
        problems = [problem for title in titles for problem in self.title_problems(title, sources)]
        self.say(not problems, f"all {len(titles)} titles have the fields the contract requires", "; ".join(sorted(set(problems))[:4]))
        return [title for title in titles if isinstance(title, dict)]

    @staticmethod
    def title_problems(title, sources):
        if not isinstance(title, dict):
            return ["a title is not an object"]
        problems = []
        if not (isinstance(title.get("id"), str) and ID.match(title["id"])):
            problems.append("an id is missing or not a safe path step")
        if title.get("source") not in sources:
            problems.append("a source is not one of the sources")
        if title.get("kind") not in KINDS:
            problems.append("a kind is not one the contract names")
        if not (isinstance(title.get("title"), str) and title["title"]):
            problems.append("a title has no title")
        if title.get("availability") not in ("available", "unavailable"):
            problems.append("availability is not available or unavailable")
        if not (isinstance(title.get("layouts"), list) and "single" in title["layouts"]):
            problems.append("layouts lacks single")
        for field, kind in (("authors", list), ("narrators", list), ("duration_seconds", int), ("cover", bool), ("listeners", list), ("parts_count", int)):
            if field in title and not isinstance(title[field], kind):
                problems.append(f"{field} is not the contract's kind of value")
        if title.get("duration_precision", "exact") not in ("exact", "approximate"):
            problems.append("duration_precision is not exact or approximate")
        for listener in title.get("listeners") or []:
            if not (isinstance(listener, dict) and isinstance(listener.get("id"), str) and ID.match(listener["id"]) and isinstance(listener.get("label"), str)):
                problems.append("a listener lacks a safe id or a label")
        return problems

    def one_title(self, titles):
        self.refusal("GET", "/items/no-such-title-0000", None, 404, "not_found")
        if not titles:
            return
        first = titles[0]
        status, _, raw = self.call("GET", f"/items/{first['id']}")
        if status == 404:
            print("note  GET /items/{id} is not offered (it is optional)")
        else:
            try:
                same = status == 200 and json.loads(raw).get("id") == first["id"]
            except (ValueError, AttributeError):
                same = False
            self.say(same, "GET /items/{id} answers that title")
        covered = next((title for title in titles if title.get("cover") is True), None)
        if covered:
            status, headers, raw = self.call("GET", f"/items/{covered['id']}/cover", most=MOST_PICTURE)
            if status == 404:
                print("note  a title says it has a cover, and none came this time")
            else:
                self.say(status == 200 and headers.get_content_type() in PICTURES and len(raw) <= MOST_PICTURE, "a cover is a PNG, JPEG or WebP of at most 2 MiB")

    def address_problems(self, stream, title):
        if not isinstance(stream, dict):
            return ["a stream is not an object"]
        problems = []
        if not (isinstance(stream.get("id"), str) and ID.match(stream["id"])):
            problems.append("a stream id is missing or unsafe")
        if stream.get("item") != title["id"]:
            problems.append("a stream names another title")
        if not (isinstance(stream.get("content_type"), str) and isinstance(stream.get("title"), str)):
            problems.append("content_type or title is missing")
        url = stream.get("url")
        parts = urlsplit(url) if isinstance(url, str) else None
        if not parts or parts.scheme not in ("http", "https") or not parts.hostname or parts.username or parts.fragment:
            problems.append("url is not an absolute http or https address without a name or fragment")
        elif url != url.strip() or parts.netloc != parts.netloc.lower() or parts.port == {"http": 80, "https": 443}[parts.scheme]:
            problems.append("url is not written the way a URL library writes it")
        return problems

    def addresses(self, titles):
        title = next((t for t in titles if t.get("availability") == "available"), None)
        if title is None:
            return print("note  no title is available, so no address was asked for")
        listeners = title.get("listeners") or []
        body = {"listener": listeners[0]["id"], "layout": "single"} if listeners else {}
        first = self.json("POST", f"/items/{title['id']}/streams", body)
        again = self.json("POST", f"/items/{title['id']}/streams", body)
        streams = first.get("streams") if isinstance(first, dict) else None
        if not self.say(isinstance(streams, list) and len(streams) == 1, "asking for one address gives one stream"):
            return
        problems = self.address_problems(streams[0], title)
        self.say(not problems, "the address has the fields and the form the contract requires", "; ".join(problems))
        self.say(first == again, "asking again gives the same address")
        if listeners:
            self.say((streams[0].get("listener") or {}).get("id") == listeners[0]["id"], "an address for a listener says which listener")
            self.refusal("POST", f"/items/{title['id']}/streams", {"listener": "no-such-listener-0000"}, 409, "listener_unavailable")
        if "per_part" not in title["layouts"]:
            self.refusal("POST", f"/items/{title['id']}/streams", {"layout": "per_part"}, 400, "invalid")

    def run(self, make_address):
        if not self.connection():
            return
        self.refusal("GET", "/sources", None, 401, "key_invalid", key="not-the-key-0000000000")
        sources = self.sources()
        titles = self.items(sources)
        self.one_title(titles)
        status, _, _ = self.call("GET", "/streams")
        if status == 404:
            print("note  GET /streams is not offered (it is optional)")
        else:
            self.say(status == 200, "GET /streams answers 200")
        if make_address:
            self.addresses(titles)
        else:
            print("note  no address was asked for; add --make-address to check that too")


def main():
    options = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    options.add_argument("base", help="the catalog's base address")
    options.add_argument("key", help="a key the catalog issued")
    options.add_argument("--make-address", action="store_true", help="also ask for one title's address")
    chosen = options.parse_args()
    check = Check(chosen.base, chosen.key)
    check.run(chosen.make_address)
    print(f"\n{check.passed} passed, {check.failed} failed")
    sys.exit(1 if check.failed or not check.passed else 0)


if __name__ == "__main__":
    main()
