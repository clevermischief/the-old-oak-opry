"""Manual inventory acceptance against visible pages on the disposable display-driven stack."""
import json
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import tempfile
import urllib.error
from check import api, await_root, local_page


HOST = "http://opry-library-fixture:8080"
PRESET = {"name":"Household library", "welcome":HOST + "/all.html", "libraries":HOST + "/cards.html#add",
          "loan_path":"/listen/", "catalog":{"cards":"/cards", "loans":"/shelf/loans", "journey_path":"/shelf/journey/", "library_page":"/library"}}
BOOKS = [("Oak", "Audiobook", 19), ("River", "Audiobook", 2), ("Stone", "Audiobook", 9), ("The Audiobook Guide", "Book", 2)]
ENDPOINT = "/api/library/loans"


def write_cards(folder, count, single=True):
    scope = "You have one card at this library, and no cards at other libraries." if single else "You have two cards at this library."
    (folder/"cards").write_text(f'<h1>North County</h1><p>{scope}</p><button>Library Card: Home Card at North County</button>'
                                f'<p>{count} of 15 loans</p><input value="test-private-card">', encoding="utf8")


def write_library(folder, paint="#fc3", after=1200):
    # The library's own page draws its logo inside a button, as a named drawing. The cards page has none.
    # The drawing is named and placed at once and painted later, as a logo that is still arriving is.
    drawing = f'setTimeout(()=>{{const p=logo.getContext("2d");p.fillStyle="#264";p.fillRect(0,0,96,96);p.fillStyle="{paint}";p.fillRect(24,24,48,48);}},{after})' if paint else ""
    (folder/"library").write_text('<meta charset="utf-8"><h1>Welcome to North County</h1><button aria-label="Library Summary and Switcher">'
                                  '<canvas id="logo" aria-label="Logo for “North County”" width="96" height="96"></canvas></button>'
                                  f'<script>{drawing}</script>',
                                  encoding="utf8")


def write_loans(folder, books, *, missing=False, duplicate=False, empty=False):
    titles, dues = [], []
    for title, media, days in books:
        i = next(i for i, book in enumerate(BOOKS) if book[0] == title)
        titles.append(f'<a href="/shelf/cover/county/{i+100}">{title}, {media}</a>')
        checkout = 0 if duplicate else i
        journey = "" if missing and i == 0 else f'<span><a href="/shelf/journey/{i+100}">Journey</a></span>'
        dues.append(f'<div role="group">{journey}<a href="/shelf/loans/fixture-{checkout}/return">Due in {days} days</a></div>')
    shelf = folder/"shelf"
    shelf.mkdir(exist_ok=True)
    page_tabs = ('<nav role="tablist"><button role="tab" aria-selected="true">Loans</button>'
                 '<button role="tab" aria-selected="false">Holds</button></nav>')
    (shelf/"loans").write_text('<h1>Loans</h1>' + page_tabs + "".join(reversed(titles)) + "".join(dues) +
                               ('<p>You have no loans.</p>' if empty else ''), encoding="utf8")


def write_switcher(folder, counts, held="one card at this library, and one card"):
    """One library shows at a time. The others are only in the list its name opens, and loan rows name no library."""
    rows = "".join(f'<li><button><span>{name}</span><p>1 card, {count} of 15 loans.</p></button></li>' for name, count in counts)
    name, count = counts[-1]
    (folder/"cards").write_text(
        f'<meta charset="utf-8"><main id="page"><h1><button onclick="pick.hidden=false;page.hidden=true">{name}<img width="30" height="30" alt="Choose another library."></button></h1>'
        f'<p>You have {held} at other libraries.</p><div><p>Library Card: Home Card at {name}</p><p>{count} of 15 loans</p><p>6 of 6 holds</p></div></main>'
        f'<div id="pick" role="dialog" hidden><h2>Choose Library Card</h2><h3>Your Libraries</h3><ul>{rows}</ul><button>Add Library</button></div>'
        '<script>const page=document.getElementById("page"),pick=document.getElementById("pick");'
        'document.addEventListener("keydown",e=>{if(e.key==="Escape"){pick.hidden=true;page.hidden=false;}})</script>', encoding="utf8")


def write_lent(folder, cards):
    rows = "".join(f'<div role="group"><a href="/shelf/cover/county/{i+100}">{media}: {title}</a><a href="/shelf/journey/{i+100}">Journey</a>'
                   f'<a href="/shelf/loans/{card}-{i+100}/return">Due in {days} days</a></div>'
                   for i, ((title, media, days), card) in enumerate(zip(BOOKS, cards)))
    (folder/"shelf/loans").write_text("<h1>Loans</h1>" + rows, encoding="utf8")


def lenders():
    return {t["title"]: sorted(c["library"] for e in t["editions"] for c in e["copies"]) for t in api("/api/collection")["titles"]}


def check_switcher(folder):
    """Multi-library shelf layout after a second library card is added."""
    api("/api/library", {**PRESET, "catalog":{**PRESET["catalog"], "checkout_includes_recording":True}}, "PUT")
    write_switcher(folder, [("South Library", 1), ("North County", 3)])
    write_lent(folder, ["61", "62", "61", "61"])
    both = sync()
    assert both["total"] == 4 and len(both["audiobooks"]) == 3, both
    assert {l["name"]: l["total"] for l in api("/api/collection")["libraries"]} == {"South Library":1, "North County":3}
    found = lenders()
    assert (found["Oak"], found["River"], found["Stone"]) == (["North County"], ["South Library"], ["North County"]), found
    # Equal counts leave two answers, so no library is named.
    write_switcher(folder, [("South Library", 2), ("North County", 2)])
    write_lent(folder, ["61", "62", "62", "61"])
    both = sync()
    assert lenders()["Oak"] == [""], lenders()
    # A card the switcher does not list, and counts the rows do not make up, keep the saved list.
    write_switcher(folder, [("South Library", 1), ("North County", 3)], held="one card at this library, and two cards")
    preserved(both, "cards")
    write_switcher(folder, [("South Library", 1), ("North County", 3)])
    preserved(both)


def sync():
    return api(ENDPOINT, {})


def preserved(previous, page="loans"):
    try:
        sync()
    except urllib.error.HTTPError as error:
        assert error.code == 409, error.code
    else:
        raise AssertionError("An incomplete catalog was accepted")
    assert api(ENDPOINT) == previous
    issue = api("/api/library/check")
    assert set(issue) == {"page", "checked"} and issue["page"] == page


def concurrent_sync():
    def attempt():
        try:
            sync()
            return 200
        except urllib.error.HTTPError as error:
            return error.code
    with ThreadPoolExecutor(max_workers=2) as pool:
        results = [pool.submit(attempt) for _ in range(2)]
        assert sorted(result.result() for result in results) == [200, 409]


def run():
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        write_cards(folder, 4)
        write_library(folder, paint=None)
        write_loans(folder, BOOKS)
        with local_page("opry-library-fixture", folder, clean_routes=True):
            api("/api/library", PRESET, "PUT")
            await_root(lambda r: r["connected"], "Browser source did not connect")
            first = sync()
            expected = [{"title":title, "due":f"Due in {days} days"} for title, _, days in BOOKS[:3]]
            assert first["audiobooks"] == expected and first["total"] == 4 and first["library"] == "North County"
            assert all(secret not in json.dumps(first) for secret in ["fixture-", "test-private-card", "/listen/", BOOKS[-1][0]])
            assert api(ENDPOINT) == first
            assert api("/api/collection")["card_art"] is None, "a logo the page had not painted was kept"
            write_library(folder)
            sync()
            logo = api("/api/collection")["card_art"]
            assert logo and logo.startswith("/9j/"), "the library's logo was not read from its own page"
            write_library(folder, paint="#39c", after=0)
            sync()
            changed_logo = api("/api/collection")["card_art"]
            assert changed_logo and changed_logo != logo, "a library's new logo did not replace the kept one"
            concurrent_sync()
            first = api(ENDPOINT)
            write_cards(folder, 4, single=False)
            preserved(first, "cards")
            write_cards(folder, 4)
            write_loans(folder, BOOKS)
            loans = folder/"shelf/loans"
            loans.write_text(loans.read_text(encoding="utf8").replace("Oak, Audiobook", "Oak Book Club"), encoding="utf8")
            preserved(first)
            write_loans(folder, BOOKS[:-1])
            preserved(first)
            write_loans(folder, BOOKS, missing=True)
            preserved(first)
            write_loans(folder, BOOKS, duplicate=True)
            preserved(first)
            changed = [("Oak", "Audiobook", 25), BOOKS[1], BOOKS[-1]]
            write_cards(folder, 3)
            write_loans(folder, changed)
            second = sync()
            assert api("/api/library/check") is None and second["visible_covers"] == 0
            assert second["changes"] == {"added":0, "removed":1, "due_changed":1}
            write_cards(folder, 0)
            write_loans(folder, [])
            preserved(second)
            write_loans(folder, [], empty=True)
            assert sync()["audiobooks"] == []
            write_cards(folder, 4)
            write_loans(folder, BOOKS)
            assert sync()["audiobooks"] == expected
            check_switcher(folder)


if __name__ == "__main__":
    run()
    print("Catalog counts, join by title ID, private fields, failed reads, changes and confirmed empty loans passed.")
