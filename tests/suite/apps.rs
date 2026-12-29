//! Connected apps and the catalog door, checked against the contract's own examples.

use std::path::Path;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use opry::api::{self, Door};
use opry::apps::{Added, Listing};
use opry::browser::ROOT;
use opry::secret::Key;
use opry::stamp::Stamp;
use opry::store::direct::{Account, DirectLibrary, Recording};
use opry::store::{self, AudioLoan, Book, BookDetails, ChapterEntry, Edition, Kind, LibrarySetup, LoanCatalog, Music, Track};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL};

mod chapters;
mod copies;
mod files;
mod reports;
mod sessions;
mod shapes;

use shapes::{fits, has, merged};

const SITE: &str = "https://catalog.example";
/// A household's own library definition is filed under this word.
const OWN: &str = "library";

/// Two listeners on the household's library server, which cannot be reached; three titles the
/// household browser plays; and one plain source address, which is no title.
fn state() -> store::State {
    store::State {
        version: 2,
        direct: library_server(),
        api_key: Key::from_value(API_KEY),
        roots_key: Key::from_value("test-roots-key"),
        remote_key: Key::from_value("test-remote-key"),
        roots: vec![browser()],
        branches: titles(),
        ..Default::default()
    }
}

/// Sam holds both books; Alex holds the first.
fn library_server() -> DirectLibrary {
    let server = "unreachable://library/".to_owned();
    let account = |user: &str, label: &str, items: &[&str]| Account {
        protocol: Default::default(),
        selected: Default::default(),
        form_post: false,
        server: server.clone(),
        user: user.into(),
        label: label.into(),
        key: Key::from_value("the-library-servers-key"),
        items: items.iter().map(|item| (*item).to_owned()).collect(),
        downloads: user == "u2",
    };
    let details = BookDetails {
        authors: vec!["Alex Reed".into()],
        narrators: vec!["Robin Lane".into()],
        seconds: Some(17_464),
        description: Some("A boat.".into()),
        added_at: Stamp::parse("2026-11-02T18:30:00Z"),
        series: Some("The River Books #2".into()),
        year: Some("2021".into()),
        genres: vec!["Adventure".into()],
        tags: vec!["bedtime".into()],
        ..Default::default()
    };
    let book = |item: &str, title: &str, key: &str| Recording {
        protocol: Default::default(),
        has_art: true,
        server: server.clone(),
        item: item.into(),
        title: title.into(),
        details: details.clone(),
        key: Key::from_value(key),
        personal: Default::default(),
        parts: None,
    };
    let mut direct = DirectLibrary::default();
    direct.accounts.insert("acct1".into(), account("u1", "Sam", &["i1", "i2"]));
    direct.accounts.insert("acct2".into(), account("u2", "Alex", &["i1"]));
    direct.books.insert("dbook1".into(), book("i1", "The Lantern Boat", "PlainKeyOne"));
    direct.books.insert("dbook2".into(), book("i2", "Solo Voyage", "PlainKeyTwo"));
    direct
}

/// The household browser, with a library of the household's own and one title on loan from it.
fn browser() -> store::Root {
    let loan = AudioLoan {
        checkout: "c1".into(),
        recording: "780".into(),
        title: "Amber, by A. Reed".into(),
        due: "Due tomorrow".into(),
        detail_path: None,
        library: String::new(),
        cover: None,
    };
    let catalog = LoanCatalog {
        visible_covers: None,
        card_colors: Vec::new(),
        libraries: Vec::new(),
        checked: Stamp(1),
        library: "Town".into(),
        total: 1,
        audiobooks: vec![loan],
        changes: Default::default(),
        card_art: None,
    };
    let library = LibrarySetup {
        name: "Town library".into(),
        welcome: format!("{SITE}/"),
        libraries: format!("{SITE}/find"),
        loan_path: "/open/loan/".into(),
        catalog: None,
    };
    store::Root {
        id: ROOT.into(),
        name: "Browser".into(),
        kind: Kind::Browser,
        enabled: true,
        created_at: Stamp(1),
        library: Some(library),
        catalog: Some(catalog),
        catalog_issue: None,
    }
}

/// A book on loan, a book that was returned, an album, and a plain source address.
fn titles() -> Vec<store::Branch> {
    let branch = |id: &str, label: &str, key: &str, book: Option<Book>| store::Branch {
        id: id.into(),
        root_id: ROOT.into(),
        label: label.into(),
        key: Key::from_value(key),
        created_at: Stamp(2),
        speaker: None,
        book,
    };
    let book = |item: &str, details: BookDetails, music: Option<Music>| {
        Some(Book {
            editions: vec![Edition {
                files_page: None,
                no_files: None,
                page_check: None,
                chapters: Vec::new(),
                site: SITE.into(),
                item: item.into(),
                last_copy: None,
                details,
                music,
            }],
        })
    };
    let amber = BookDetails {
        authors: vec!["A. Reed".into()],
        seconds: Some(18_000),
        approximate: true,
        cover: Some("SlBFR0JZVEVT".into()), // the bytes "JPEGBYTES"
        chapter_list: vec![
            ChapterEntry { label: "One".into(), duration_seconds: Some(60), finished: false },
            ChapterEntry { label: "Two".into(), duration_seconds: None, finished: false },
        ],
        ..Default::default()
    };
    let track = |title: &str, seconds: u32| Track {
        item: title.to_lowercase(),
        title: title.into(),
        artists: Vec::new(),
        seconds: Some(seconds),
        playable: true,
        episode: false,
    };
    let songs = Music { tracks: vec![track("First", 100), track("Second", 140)], listed_count: None };
    vec![
        branch("btitle1", "Amber", "AmberKey", book("780", amber, None)),
        branch("btitle2", "Borrowed Once", "OnceKey1", book("781", BookDetails::default(), None)),
        branch("btitle3", "Harbour Songs", "SongsKey", book("album", BookDetails::default(), Some(songs))),
        branch("bplain", "Browser audio", "PlainRoom", None),
    ]
}

struct Fixture {
    h: Harness,
    door: Router,
    /// The key of an app that may see every source.
    key: String,
}

fn fixture() -> Fixture {
    fixture_with(state())
}

fn fixture_with(state: store::State) -> Fixture {
    let h = Harness::from_state(state);
    let door = api::router(Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) });
    let (_, key) = h.trunk.add_app("Preset manager", None).unwrap();
    Fixture { h, door, key: key.reveal().to_owned() }
}

impl Fixture {
    async fn send(&self, key: Option<&str>, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(key) = key {
            request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
        }
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let response = self.door.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        if path.starts_with("/apps/") {
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
                Some(&b"no-store"[..]),
                "{path} may be kept by something on the way"
            );
        }
        (status, response.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    /// One call on the catalog door with the app's key, expecting this status.
    async fn app(&self, method: Method, path: &str, body: Option<Value>, want: StatusCode) -> Value {
        let (status, raw) = self.send(Some(&self.key), method, &format!("/apps/v1{path}"), body).await;
        assert_eq!(status, want, "{path}: {}", String::from_utf8_lossy(&raw));
        serde_json::from_slice(&raw).unwrap()
    }

    /// One call on the private door with its own key.
    async fn admin(&self, method: Method, path: &str, body: Option<Value>, want: StatusCode) -> Vec<u8> {
        let (status, raw) = self.send(Some(API_KEY), method, path, body).await;
        assert_eq!(status, want, "{path}: {}", String::from_utf8_lossy(&raw));
        raw
    }
}

/// The contract's worked exchanges, as this repository's copy has them.
fn examples() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("contracts/media-catalog/examples.json");
    let raw = std::fs::read(path).unwrap();
    // The copy this build was written against. A new copy is taken up here on purpose.
    let sum = raw.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3));
    assert_eq!(sum, 0x3cb5_98f4_a951_0d2e, "contracts/media-catalog/examples.json changed: check the catalog door against it, then record its new sum here");
    serde_json::from_slice(&raw).unwrap()
}

fn example(all: &Value, name: &str) -> Value {
    let found = all["exchanges"].as_array().unwrap().iter().find(|exchange| exchange["name"] == name);
    found.unwrap_or_else(|| panic!("the contract has no example called {name:?}"))["response"]["body"].clone()
}

#[tokio::test]
async fn only_an_apps_own_key_opens_the_catalog_door_and_it_opens_nothing_else() {
    let f = fixture();
    for key in [None, Some(API_KEY), Some("not-a-key")] {
        let (status, raw) = f.send(key, Method::GET, "/apps/v1/sources", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{key:?}");
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()["error"], example(&examples(), "refused-wrong-key")["error"]);
    }
    f.app(Method::GET, "/sources", None, StatusCode::OK).await;
    // A path that is no call says so only to a caller with a key.
    for (key, want) in [(None, StatusCode::UNAUTHORIZED), (Some(API_KEY), StatusCode::UNAUTHORIZED), (Some(f.key.as_str()), StatusCode::NOT_FOUND)] {
        assert_eq!(f.send(key, Method::GET, "/apps/v1/nothing-here", None).await.0, want, "{key:?}");
    }
    for path in ["/v1/roots", "/v1/apps", "/v1/activity", "/v1/nothing-here"] {
        let (status, _) = f.send(Some(&f.key), Method::GET, path, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "an app's key opened {path}");
    }
}

#[tokio::test]
async fn the_catalog_answers_in_the_contracts_shapes() {
    let (f, all) = (fixture(), examples());

    let connection = f.app(Method::GET, "/connection", None, StatusCode::OK).await;
    fits(&example(&all, "connection"), &connection, "connection");
    assert_eq!((&connection["format"], &connection["version"]), (&json!("media-connection"), &json!(1)));
    assert_eq!(connection["profiles"][0], json!({"id": "media-catalog", "major": 1, "features": ["covers", "listeners", "source-icons", "per-part", "files"]}));

    let sources = f.app(Method::GET, "/sources", None, StatusCode::OK).await;
    fits(&example(&all, "sources"), &sources, "sources");
    let named: Vec<(&str, &str)> = sources["sources"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap(), s["name"].as_str().unwrap())).collect();
    assert_eq!(named.iter().map(|(_, name)| *name).filter(|name| *name == "Town library").count(), 1, "{named:?}");
    assert_eq!(sources["sources"].as_array().unwrap().iter().find(|s| s["id"] == OWN).unwrap()["kinds"], json!(["audiobook", "music"]));

    let items = f.app(Method::GET, "/items", None, StatusCode::OK).await;
    let model = json!({"items": [merged(&example(&all, "items")["items"])], "next_cursor": null});
    fits(&model, &items, "items");
    let list = items["items"].as_array().unwrap();
    for item in list {
        has(item, &["id", "source", "kind", "title", "availability", "layouts"], "an item");
    }
    let titles: Vec<&str> = list.iter().map(|item| item["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Amber", "Borrowed Once", "Harbour Songs", "Solo Voyage", "The Lantern Boat"], "a plain source address is no title");

    let boat = list.iter().find(|item| item["id"] == "dbook1").unwrap();
    assert_eq!(boat["listeners"], json!([{"id": "acct1", "label": "Sam"}, {"id": "acct2", "label": "Alex"}]));
    assert_eq!((&boat["duration_seconds"], &boat["duration_precision"], &boat["availability"]), (&json!(17_464), &json!("exact"), &json!("available")));
    assert_eq!(boat["layouts"], json!(["single", "per_part"]), "a book on the library server has an address for each chapter");
    let amber = list.iter().find(|item| item["id"] == "btitle1").unwrap();
    assert_eq!(
        (&amber["duration_precision"], &amber["cover"], &amber["parts_count"], &amber["source"]),
        (&json!("approximate"), &json!(true), &json!(2), &json!(OWN))
    );
    let model = example(&all, "items")["items"][0].clone();
    for said in ["added_at", "series", "year", "genres", "tags"] {
        assert!(model.get(said).is_some() && boat[said] == model[said], "{said}: {boat}");
    }
    // A source that gives no date: when Opry first saw the title, as Collection shows. Nothing is made up for the rest.
    assert!(amber["added_at"].is_string() && ["series", "year", "genres", "tags"].iter().all(|said| amber.get(said).is_none()), "{amber}");
    assert!(amber.get("listeners").is_none(), "the household browser has one sign-in: {amber}");
    assert_eq!(amber["layouts"], json!(["single"]));
    let once = list.iter().find(|item| item["id"] == "btitle2").unwrap();
    assert_eq!((&once["availability"], once["availability_reason"].is_string()), (&json!("unavailable"), true));
    assert_eq!(list.iter().find(|item| item["id"] == "btitle3").unwrap()["kind"], "music");

    let narrowed = f.app(Method::GET, &format!("/items?source={OWN}&kind=music"), None, StatusCode::OK).await;
    assert_eq!(narrowed["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect::<Vec<_>>(), ["btitle3"]);
}

#[tokio::test]
async fn one_title_comes_with_its_parts_and_a_library_server_that_is_away_does_not_lose_it() {
    let (f, all) = (fixture(), examples());
    let model = example(&all, "item");

    let amber = f.app(Method::GET, "/items/btitle1", None, StatusCode::OK).await;
    fits(&model, &amber, "item");
    assert_eq!(amber["parts"], json!([{"number": 1, "title": "One", "duration_seconds": 60}, {"number": 2, "title": "Two"}]));
    let songs = f.app(Method::GET, "/items/btitle3", None, StatusCode::OK).await;
    assert_eq!((&songs["duration_seconds"], &songs["parts"][1]), (&json!(240), &json!({"number": 2, "title": "Second", "duration_seconds": 140})));

    // The library server does not answer: the title is still given, with what the last sync kept.
    let boat = f.app(Method::GET, "/items/dbook1", None, StatusCode::OK).await;
    fits(&model, &boat, "item");
    assert_eq!((&boat["description"], boat.get("parts")), (&json!("A boat."), None));

    let cover = f.send(Some(&f.key), Method::GET, "/apps/v1/items/btitle1/cover", None).await;
    assert_eq!(cover, (StatusCode::OK, b"JPEGBYTES".to_vec()));
    for path in ["/items/btitle2/cover", "/items/dbook1/cover", "/items/nothing", "/items/bplain", "/sources/library/icon"] {
        let refusal = f.app(Method::GET, path, None, StatusCode::NOT_FOUND).await;
        assert_eq!(refusal["error"], example(&all, "refused-unknown-item")["error"], "{path}");
    }
}

#[tokio::test]
async fn asking_for_an_address_gives_the_titles_own_or_a_listeners_own_and_reading_makes_none() {
    let (f, all) = (fixture(), examples());
    for path in ["/items", "/items/dbook1", "/streams", "/sources"] {
        f.app(Method::GET, path, None, StatusCode::OK).await;
    }
    assert!(f.h.saved().direct.books["dbook1"].personal.is_empty(), "a read made an address");

    let plain = f.app(Method::POST, "/items/dbook1/streams", Some(json!({})), StatusCode::OK).await;
    fits(&example(&all, "streams-for-whoever-listens"), &plain, "streams");
    assert_eq!(
        plain["streams"],
        json!([{"id": "dbook1", "item": "dbook1", "url": format!("{PUBLIC_URL}/s/PlainKeyOne"), "content_type": "audio/mpeg", "title": "The Lantern Boat"}])
    );
    assert!(f.h.saved().direct.books["dbook1"].personal.is_empty(), "the title's own address needs no new key");

    let ask = Some(json!({"listener": "acct1", "layout": "single"}));
    let sams = f.app(Method::POST, "/items/dbook1/streams", ask.clone(), StatusCode::OK).await;
    fits(&example(&all, "streams-for-a-listener"), &sams, "streams");
    let stream = &sams["streams"][0];
    let kept = f.h.saved().direct.books["dbook1"].personal["acct1"].reveal().to_owned();
    assert_eq!(
        (stream["url"].as_str().unwrap(), &stream["listener"], &stream["id"]),
        (format!("{PUBLIC_URL}/s/{kept}").as_str(), &json!({"id": "acct1", "label": "Sam"}), &json!("dbook1.acct1"))
    );
    assert_ne!(kept, "PlainKeyOne");
    assert_eq!(f.app(Method::POST, "/items/dbook1/streams", ask, StatusCode::OK).await, sams, "asking again made another address");

    let browser = f.app(Method::POST, "/items/btitle1/streams", Some(json!({"listener": null})), StatusCode::OK).await;
    assert_eq!(browser["streams"][0]["url"], format!("{PUBLIC_URL}/s/AmberKey"));

    let listed = f.app(Method::GET, "/streams", None, StatusCode::OK).await;
    fits(&json!({"streams": [merged(&example(&all, "streams-list")["streams"])]}), &listed, "streams");
    let ids: Vec<&str> = listed["streams"].as_array().unwrap().iter().map(|stream| stream["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["btitle1", "btitle2", "btitle3", "dbook2", "dbook1", "dbook1.acct1"]);

    // Alex does not hold the second book; the household browser has no listeners to choose from.
    for (path, body) in [
        ("/items/dbook2/streams", json!({"listener": "acct2"})),
        ("/items/dbook1/streams", json!({"listener": "nobody"})),
        ("/items/btitle1/streams", json!({"listener": "acct1"})),
    ] {
        let refusal = f.app(Method::POST, path, Some(body), StatusCode::CONFLICT).await;
        assert_eq!(refusal["error"], example(&all, "refused-listener-cannot-play")["error"], "{path}");
    }
    let refusal = f.app(Method::POST, "/items/btitle1/streams", Some(json!({"layout": "per_part"})), StatusCode::BAD_REQUEST).await;
    assert_eq!(refusal["error"], example(&all, "refused-layout-not-offered")["error"]);
    // The library server says what the chapters are; while it does not answer there are none to give.
    let refusal = f.app(Method::POST, "/items/dbook1/streams", Some(json!({"layout": "per_part"})), StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(refusal["error"], "unavailable");
    f.app(Method::POST, "/items/dbook1/streams", Some(json!({"layout": "per_part", "listener": "nobody"})), StatusCode::CONFLICT).await;
    assert!(f.h.saved().direct.books["dbook1"].parts.is_none(), "a refused ask kept chapter addresses");
    f.app(Method::POST, "/items/nothing/streams", Some(json!({})), StatusCode::NOT_FOUND).await;
    let (status, _) = f.send(Some(&f.key), Method::POST, "/apps/v1/items/dbook1/streams", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a call with no body was taken");
}

#[tokio::test]
async fn an_app_sees_only_the_sources_a_parent_gave_it() {
    let mut f = fixture();
    let (_, key) = f.h.trunk.add_app("Kitchen screen", Some(vec![OWN.to_owned()])).unwrap();
    f.key = key.reveal().to_owned();

    let sources = f.app(Method::GET, "/sources", None, StatusCode::OK).await;
    assert_eq!(sources["sources"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect::<Vec<_>>(), [OWN]);
    let items = f.app(Method::GET, "/items", None, StatusCode::OK).await;
    assert_eq!(items["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect::<Vec<_>>(), ["btitle1", "btitle2", "btitle3"]);
    let streams = f.app(Method::GET, "/streams", None, StatusCode::OK).await;
    assert!(streams["streams"].as_array().unwrap().iter().all(|stream| stream["item"].as_str().unwrap().starts_with("btitle")), "{streams}");
    // A title outside the grant answers exactly as one that does not exist.
    let missing = f.app(Method::GET, "/items/nothing", None, StatusCode::NOT_FOUND).await;
    for (method, path, body) in
        [(Method::GET, "/items/dbook1", None), (Method::GET, "/items/dbook1/cover", None), (Method::POST, "/items/dbook1/streams", Some(json!({})))]
    {
        assert_eq!(f.app(method, path, body, StatusCode::NOT_FOUND).await, missing, "{path}");
    }
    assert!(f.h.saved().direct.books["dbook1"].personal.is_empty());
}

#[tokio::test]
async fn a_parent_adds_changes_and_removes_an_app_and_its_key_is_given_once() {
    let f = fixture();
    let body = json!({"label": "  Hallway tablet ", "sources": [OWN, OWN]});
    let added: Added = serde_json::from_slice(&f.admin(Method::POST, "/v1/apps", Some(body), StatusCode::CREATED).await).unwrap();
    assert_eq!((added.app.label.as_str(), added.app.sources.as_deref()), ("Hallway tablet", Some(&[OWN.to_owned()][..])));
    assert_eq!(f.h.saved().apps.iter().find(|app| app.id == added.app.id).unwrap().key.reveal(), added.key);

    let raw = f.admin(Method::GET, "/v1/apps", None, StatusCode::OK).await;
    assert!(!String::from_utf8_lossy(&raw).contains(&added.key) && !String::from_utf8_lossy(&raw).contains(&f.key), "the list gave a key away");
    let listing: Listing = serde_json::from_slice(&raw).unwrap();
    assert_eq!((listing.apps.len(), listing.path.as_str()), (2, "/apps/v1"));
    assert!(listing.sources.iter().any(|choice| choice.id == OWN && choice.name == "Town library"), "{:?}", listing.sources);

    let (status, raw) = f.send(Some(&added.key), Method::GET, "/apps/v1/items", None).await;
    assert_eq!((status, serde_json::from_slice::<Value>(&raw).unwrap()["items"].as_array().unwrap().len()), (StatusCode::OK, 3));
    f.admin(Method::PUT, &format!("/v1/apps/{}", added.app.id), Some(json!({"label": "Hallway tablet"})), StatusCode::OK).await;
    let (_, raw) = f.send(Some(&added.key), Method::GET, "/apps/v1/items", None).await;
    assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()["items"].as_array().unwrap().len(), 5, "every source, once a parent says so");

    f.admin(Method::DELETE, &format!("/v1/apps/{}", added.app.id), None, StatusCode::NO_CONTENT).await;
    let (status, _) = f.send(Some(&added.key), Method::GET, "/apps/v1/items", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a removed app's key still worked");
    assert_eq!(f.h.saved().apps.len(), 1);

    for bad in [json!({"label": ""}), json!({"label": "x", "sources": []}), json!({"label": "x", "sources": ["../etc"]}), json!({"label": "x", "key": "mine"})]
    {
        f.admin(Method::POST, "/v1/apps", Some(bad), StatusCode::BAD_REQUEST).await;
    }
    f.admin(Method::DELETE, "/v1/apps/nothing", None, StatusCode::NOT_FOUND).await;
    for n in 0..7 {
        f.admin(Method::POST, "/v1/apps", Some(json!({"label": format!("App {n}")})), StatusCode::CREATED).await;
    }
    f.admin(Method::POST, "/v1/apps", Some(json!({"label": "One too many"})), StatusCode::BAD_REQUEST).await;
}

#[tokio::test]
async fn apps_survive_a_restart_and_an_address_needs_opry_to_know_its_own_name() {
    let f = fixture();
    let again = Harness::from_state(f.h.saved());
    assert_eq!(again.trunk.apps(), f.h.trunk.apps());
    assert!(again.trunk.grant_for(&f.key).is_some(), "the key did not survive");

    // With no public name an address would be a bare path, which is of no use to another program.
    let mut nameless = state();
    nameless.apps = f.h.saved().apps;
    let trunk = opry::trunk::Trunk::new(opry::trunk::Options {
        state: nameless,
        save: Box::new(|_| Ok(())),
        encoder: crate::common::passthrough(),
        decoder: opry::encode::no_decoder(),
        timings: crate::common::timings(),
        public_url: String::new(),
        clock: f.h.clock.clone(),
        activity_days: 0,
        browser_streams: 4,
    });
    let door = api::router(Door { trunk, version: "test".to_owned(), public_url: String::new(), keep_alive: Duration::from_secs(20) });
    let nameless = Fixture { h: Harness::new(), door, key: f.key.clone() };
    nameless.app(Method::GET, "/items", None, StatusCode::OK).await;
    let refusal = nameless.app(Method::POST, "/items/dbook1/streams", Some(json!({})), StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(refusal["error"], "unavailable");
    nameless.app(Method::GET, "/streams", None, StatusCode::SERVICE_UNAVAILABLE).await;
}
