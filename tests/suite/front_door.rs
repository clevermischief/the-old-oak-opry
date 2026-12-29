//! The front door: one port for stream addresses, Opry's pages and the calls the pages make.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use opry::api::{Door, Info};
use opry::frontdoor;
use opry::homenet::{self, Policy};
use opry::net::Peer;
use opry::trunk::{RootView, Snapshot};
use serde_json::Value;
use tower::ServiceExt;

use crate::common::{Harness, PUBLIC_URL};

#[path = "address_rotation.rs"]
mod address_rotation;

struct Fixture {
    h: Harness,
    door: Router,
}

/// A front door that sees every caller as coming from `peer`.
fn fixture(peer: &str) -> Fixture {
    with_trunk(peer, Harness::new())
}

fn with_trunk(peer: &str, h: Harness) -> Fixture {
    let door = Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) };
    let peer: SocketAddr = format!("{peer}:5000").parse().unwrap();
    let home = Policy { trusted: Vec::new(), home: homenet::default_home() };
    let door = frontdoor::with_browser(h.trunk.clone(), home, door, Some("unused-test-socket".into())).layer(MockConnectInfo(Peer(peer)));
    Fixture { h, door }
}

impl Fixture {
    async fn ask(&self, method: Method, path: &str, body: Option<(&str, &str)>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some((content_type, _)) = body {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        let body = body.map_or_else(Body::empty, |(_, text)| Body::from(text.to_owned()));
        let response = self.door.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let (status, headers) = (response.status(), response.headers().clone());
        (status, headers, response.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    async fn get(&self, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        self.ask(Method::GET, path, None).await
    }
}

#[tokio::test(start_paused = true)]
async fn phone_listening_reuses_a_direct_browser_address_when_only_books_were_saved() {
    let root = opry::browser::ROOT;
    let h = Harness::new();
    h.trunk.add_root("Household browser", opry::store::Kind::Browser, Some(root)).unwrap();
    let (book_id, book_key) = h.branch(root);
    let mut saved = h.saved();
    saved.branches[0].book = Some(opry::store::Book { editions: Vec::new() });
    let f = with_trunk("192.168.1.20", Harness::from_state(saved));
    let prepare = || f.ask(Method::PUT, "/api/browser/address", Some(("application/json", "{}")));
    let ((status, _, first), (_, _, again)) = tokio::join!(prepare(), prepare());
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first, again);
    let direct: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(direct["direct"], true);
    let branches: Value = serde_json::from_slice(&f.get("/api/v1/roots").await.2).unwrap();
    let branches = branches["roots"][0]["branches"].as_array().unwrap();
    assert_eq!(branches.len(), 2);
    let book = branches.iter().find(|b| b["id"] == book_id).unwrap();
    assert_eq!(book["direct"], false);
    assert_eq!(book["address"], format!("{PUBLIC_URL}/s/{book_key}"));
    assert_ne!(direct["id"], book["id"]);
    assert!(branches.iter().all(|b| b["listener"] == false));
    let restarted = with_trunk("192.168.1.20", Harness::from_state(f.h.saved()));
    let (_, _, after) = restarted.ask(Method::PUT, "/api/browser/address", Some(("application/json", "{}"))).await;
    assert_eq!(after, first);
}

#[tokio::test(start_paused = true)]
async fn a_library_setup_is_retained_and_an_incomplete_replacement_preserves_it() {
    let f = fixture("192.168.1.20");
    let preset = r##"{"name":"County books","welcome":"https://books.test/","libraries":"https://books.test/manage#search","loan_path":"/listen/"}"##;
    let install = |body| f.ask(Method::PUT, "/api/library", Some(("application/json", body)));
    assert_eq!(f.get("/api/library").await.2, b"null");
    assert_eq!(install(preset).await.0, StatusCode::NO_CONTENT);
    assert_eq!(install(preset).await.0, StatusCode::NO_CONTENT);
    let mixed = preset.replace("books.test/manage", "other.test/manage");
    assert_eq!(install(&mixed).await.0, StatusCode::BAD_REQUEST);
    let changed = preset.replace("books.test", "other.test");
    assert_eq!(install(&changed).await.0, StatusCode::CONFLICT);
    let recovered = Harness::from_state(f.h.saved());
    let setup = recovered.trunk.library_setup().unwrap();
    assert_eq!(setup.libraries, "https://books.test/manage#search");
    let (_, headers, body) = f.get("/api/library").await;
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), serde_json::to_value(setup).unwrap());
    assert_eq!(fixture("8.8.8.8").get("/api/library").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(start_paused = true)]
async fn direct_settings_return_sync_status_with_a_connected_account() {
    let mut state = opry::store::State { version: 2, ..Default::default() };
    state.direct.accounts.insert(
        "reader".into(),
        opry::store::direct::Account {
            protocol: Default::default(),
            selected: Default::default(),
            form_post: false,
            server: "https://books.example/".into(),
            user: "one".into(),
            label: "Reader".into(),
            key: opry::secret::Key::from_value("test-key"),
            items: Default::default(),
            downloads: false,
        },
    );
    let h = Harness::from_state(state);
    h.trunk.db().meta_set("sync:done:account/reader", "2026-12-20T12:30:00Z").unwrap();
    // A synchronous lock can block the whole executor, including a Tokio timeout.
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = tokio::runtime::Handle::current();
    let worker = std::thread::spawn(move || {
        let response = handle.block_on(async { with_trunk("192.168.1.20", h).get("/api/direct").await });
        tx.send(response).unwrap();
    });
    let (status, _, body) = rx.recv_timeout(Duration::from_secs(5)).expect("direct settings blocked while looking up sync status");
    worker.join().unwrap();
    assert_eq!(status, StatusCode::OK);
    let settings: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(settings["accounts"][0]["sync"]["synced_at"], "2026-12-20T12:30:00Z");
}

#[tokio::test(start_paused = true)]
async fn an_integration_opry_ships_is_set_up_without_a_file() {
    let f = fixture("192.168.1.20");
    let list = async || serde_json::from_slice::<Value>(&f.get("/api/integrations").await.2).unwrap();
    let before = list().await;
    assert!(before["integration_set"].as_u64().is_some_and(|set| set > 0));
    for built in before["available"].as_array().unwrap() {
        assert!(built["revision"].as_u64().is_some_and(|rev| rev > 0));
    }
    assert_eq!((before["browser"].as_bool(), before["own"].is_null()), (Some(true), true));
    let entry = &before["available"][0];
    assert_eq!((entry["id"].as_str(), entry["name"].as_str(), entry["installed"].as_bool()), (Some("libby"), Some("Libby"), Some(false)));
    assert!(entry["about"].as_str().is_some_and(|words| !words.is_empty()) && entry["category"] == "audiobooks");
    let set_up = |id: &'static str| f.ask(Method::POST, id, Some(("application/json", "{}")));
    assert_eq!(set_up("/api/integrations/nothing").await.0, StatusCode::NOT_FOUND);
    assert_eq!(set_up("/api/integrations/libby").await.0, StatusCode::NO_CONTENT);
    assert_eq!(set_up("/api/integrations/libby").await.0, StatusCode::NO_CONTENT, "asking twice is harmless");
    let after = list().await;
    assert_eq!((after["available"][0]["installed"].as_bool(), after["own"].is_null()), (Some(true), true), "one integration is listed once");
    let setup = f.h.trunk.library_setup().unwrap();
    assert_eq!(setup.name, "Libby");
    assert!(setup.catalog.as_ref().is_some_and(|routes| routes.library_page.is_some()));

    // A saved definition of the same site from an older build becomes the one this build ships.
    let mut state = f.h.saved();
    let kept = state.roots.iter_mut().find_map(|root| root.library.as_mut()).unwrap();
    kept.catalog.as_mut().unwrap().library_page = None;
    assert_eq!(Harness::from_state(state).trunk.library_setup(), Some(setup));

    // A household's own definition is listed as its own, and the shipped one as not set up.
    let own = fixture("192.168.1.20");
    let preset = r##"{"name":"County books","welcome":"https://books.test/","libraries":"https://books.test/manage#search","loan_path":"/listen/"}"##;
    assert_eq!(own.ask(Method::PUT, "/api/library", Some(("application/json", preset))).await.0, StatusCode::NO_CONTENT);
    let listed: Value = serde_json::from_slice(&own.get("/api/integrations").await.2).unwrap();
    assert_eq!((listed["own"].as_str(), listed["available"][0]["installed"].as_bool()), (Some("County books"), Some(false)));
    assert_eq!(own.ask(Method::POST, "/api/integrations/libby", Some(("application/json", "{}"))).await.0, StatusCode::CONFLICT);
    assert_eq!(Harness::from_state(own.h.saved()).trunk.library_setup().unwrap().name, "County books");
}

#[tokio::test(start_paused = true)]
async fn spotify_can_be_installed_alongside_the_library_integration() {
    let f = fixture("192.168.1.20");
    let post = |path: &'static str, body: &'static str| f.ask(Method::POST, path, Some(("application/json", body)));
    assert_eq!(post("/api/integrations/spotify/books", "{}").await.0, StatusCode::NOT_FOUND);
    assert_eq!(post("/api/integrations/spotify", "{}").await.0, StatusCode::NO_CONTENT);
    assert_eq!(f.h.saved().roots[0].kind, opry::store::Kind::Browser);
    assert_eq!(post("/api/integrations/libby", "{}").await.0, StatusCode::NO_CONTENT);
    assert_eq!(post("/api/integrations/spotify", "{}").await.0, StatusCode::NO_CONTENT);
    assert_eq!(post("/api/integrations/spotify/open", r#"{"item":"../other"}"#).await.0, StatusCode::BAD_REQUEST);
    let expected = if cfg!(feature = "webrtc") { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST };
    assert_eq!(post("/api/browser", r#"{"action":"saved_books","id":"spotify"}"#).await.0, expected);
    let listing: Value = serde_json::from_slice(&f.get("/api/integrations").await.2).unwrap();
    for id in ["libby", "spotify"] {
        assert!(listing["available"].as_array().unwrap().iter().any(|entry| entry["id"] == id && entry["installed"] == true));
    }
    let state = f.h.saved();
    assert_eq!(state.book_integrations, ["spotify"]);
    assert_eq!(Harness::from_state(state).trunk.library_setup().unwrap().name, "Libby");
}

#[tokio::test(start_paused = true)]
async fn a_site_with_a_store_in_each_country_is_set_up_with_one_of_them() {
    let f = fixture("192.168.1.20");
    let post = |path: &'static str, body: &'static str| f.ask(Method::POST, path, Some(("application/json", body)));
    let audible = async || {
        let listing: Value = serde_json::from_slice(&f.get("/api/integrations").await.2).unwrap();
        listing["available"].as_array().unwrap().iter().find(|entry| entry["id"] == "audible").unwrap().clone()
    };
    assert_eq!(audible().await["stores"], serde_json::json!([{"id":"us","name":"United States"}]));
    for wrong in ["{}", r#"{"store":"de"}"#, r#"{"store":"us","more":1}"#] {
        assert!(post("/api/integrations/audible", wrong).await.0.is_client_error(), "{wrong}");
    }
    assert_eq!((&audible().await["installed"], &audible().await["store"]), (&Value::Bool(false), &Value::Null));
    assert_eq!(post("/api/integrations/audible", r#"{"store":"us"}"#).await.0, StatusCode::NO_CONTENT);
    assert_eq!((&audible().await["installed"], &audible().await["store"]), (&Value::Bool(true), &Value::from("us")));
    assert_eq!(post("/api/integrations/spotify", r#"{"store":"us"}"#).await.0, StatusCode::BAD_REQUEST, "it has one store for everybody");
}

#[tokio::test(start_paused = true)]
async fn each_integration_says_when_it_was_last_synced() {
    let f = fixture("192.168.1.20");
    let post = |path: &'static str| f.ask(Method::POST, path, Some(("application/json", "{}")));
    assert_eq!(f.get("/api/integrations/librofm/sync").await.0, StatusCode::NOT_FOUND, "it is not set up yet");
    assert_eq!(post("/api/integrations/librofm").await.0, StatusCode::NO_CONTENT);
    let read = async |path: &'static str| serde_json::from_slice::<Value>(&f.get(path).await.2).unwrap();
    let before = read("/api/integrations/librofm/sync").await;
    assert_eq!((&before["running"], &before["last"]["synced_at"]), (&Value::Bool(false), &Value::Null));
    // No browser is connected, so the sync waits for one and then says why it gave up.
    assert_eq!(post("/api/integrations/librofm/sync").await.0, StatusCode::OK);
    assert_eq!(read("/api/integrations/librofm/sync").await["running"], true);
    tokio::time::sleep(Duration::from_secs(150)).await;
    let after = read("/api/integrations/librofm/sync").await;
    assert_eq!((&after["running"], after["error"].is_string(), after["last"]["failed_at"].is_string()), (&Value::Bool(false), true, true));
    let listing = read("/api/integrations").await;
    let entry = listing["available"].as_array().unwrap().iter().find(|entry| entry["id"] == "librofm").unwrap();
    assert_eq!((&entry["last"], entry["last"]["synced_at"].is_null()), (&after["last"], true));
    // A success clears the failure before it.
    f.h.trunk.db().meta_set("sync:done:browser-trial/librofm", "2999-01-01T00:00:00Z").unwrap();
    assert_eq!(
        read("/api/integrations/librofm/sync").await["last"],
        serde_json::json!({"synced_at":"2999-01-01T00:00:00Z","failed_at":null,"signed_out":false})
    );
}

const FILES: [(&str, &str); 50] = [
    ("/synced.js", "text/javascript; charset=utf-8"),
    ("/install.js", "text/javascript; charset=utf-8"),
    ("/speakers", "text/html; charset=utf-8"),
    ("/speakers.js", "text/javascript; charset=utf-8"),
    ("/speaker-ui.js", "text/javascript; charset=utf-8"),
    ("/soundcheck", "text/html; charset=utf-8"),
    ("/soundcheck.js", "text/javascript; charset=utf-8"),
    ("/hear.js", "text/javascript; charset=utf-8"),
    ("/activity", "text/html; charset=utf-8"),
    ("/activity.js", "text/javascript; charset=utf-8"),
    ("/", "text/html; charset=utf-8"),
    ("/tokens.css", "text/css; charset=utf-8"),
    ("/app.css", "text/css; charset=utf-8"),
    ("/theme.js", "text/javascript; charset=utf-8"),
    ("/shell.js", "text/javascript; charset=utf-8"),
    ("/icons.svg", "image/svg+xml"),
    ("/collection.js", "text/javascript; charset=utf-8"),
    ("/settings", "text/html; charset=utf-8"),
    ("/settings.js", "text/javascript; charset=utf-8"),
    ("/site-data.js", "text/javascript; charset=utf-8"),
    ("/passkeys.js", "text/javascript; charset=utf-8"),
    ("/apps.js", "text/javascript; charset=utf-8"),
    ("/browser-status.js", "text/javascript; charset=utf-8"),
    ("/browser-sessions.js", "text/javascript; charset=utf-8"),
    ("/browser-tabs.js", "text/javascript; charset=utf-8"),
    ("/app.js", "text/javascript; charset=utf-8"),
    ("/browser", "text/html; charset=utf-8"),
    ("/browser.js", "text/javascript; charset=utf-8"),
    ("/collection", "text/html; charset=utf-8"),
    ("/shelf.js", "text/javascript; charset=utf-8"),
    ("/browse.js", "text/javascript; charset=utf-8"),
    ("/integrations", "text/html; charset=utf-8"),
    ("/integrations.js", "text/javascript; charset=utf-8"),
    ("/integrations/libby", "text/html; charset=utf-8"),
    ("/integrations/library", "text/html; charset=utf-8"),
    ("/library.js", "text/javascript; charset=utf-8"),
    ("/libby.png", "image/png"),
    ("/integrations/spotify", "text/html; charset=utf-8"),
    ("/saved-books.js", "text/javascript; charset=utf-8"),
    ("/spotify.png", "image/png"),
    ("/integrations/audible", "text/html; charset=utf-8"),
    ("/audible.png", "image/png"),
    ("/integrations/web", "text/html; charset=utf-8"),
    ("/web.js", "text/javascript; charset=utf-8"),
    ("/sw.js", "text/javascript; charset=utf-8"),
    ("/manifest.webmanifest", "application/manifest+json"),
    ("/icon.svg", "image/svg+xml"),
    ("/icon-180.png", "image/png"),
    ("/icon-192.png", "image/png"),
    ("/icon-512.png", "image/png"),
];

#[tokio::test(start_paused = true)]
async fn the_pages_are_served_and_load_nothing_from_elsewhere() {
    let f = fixture("192.168.1.20");
    for (path, content_type) in FILES {
        let (status, headers, body) = f.get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CONTENT_TYPE], content_type, "{path}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-cache", "{path}: a new build must be seen at once");
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(policy.contains("default-src 'self'") && policy.contains("frame-ancestors 'none'"), "{path}: {policy}");
        assert!(!body.is_empty(), "{path} is empty");
        if content_type == "image/png" {
            assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"), "{path} is not a PNG");
        }
    }
    // The content policy forbids inline scripts and styles, so the pages must not use any.
    // Every page has the same head: installable, and themed before it is painted.
    let pages = [
        ("/", "Collection"),
        ("/integrations", "Integrations"),
        ("/integrations/libby", "Integration"),
        ("/integrations/spotify", "Spotify"),
        ("/integrations/audible", "Audible"),
        ("/integrations/web", "Web"),
        ("/activity", "Activity"),
        ("/settings", "Settings"),
        ("/speakers", "Speakers"),
        ("/soundcheck", "Speakers"),
        ("/browser", "Browser"),
    ];
    for (path, title) in pages {
        let (_, _, html) = f.get(path).await;
        let html = String::from_utf8(html).unwrap();
        assert!(html.contains(&format!("<title>{title} · Opry</title>")) && html.contains("rel=\"manifest\""), "{path}");
        assert!(!html.contains("style=") && !html.contains("onclick=") && !html.contains("<style"), "{path} uses inline styles or scripts");
        let from_files = html.matches("<script type=\"module\" src=").count() + html.matches("<script src=\"/theme.js\"></script>").count();
        assert_eq!(html.matches("<script").count(), from_files, "{path} has an inline script");
        let (theme, body) = (html.find("<script src=\"/theme.js\"></script>"), html.find("<body>"));
        assert!(theme.is_some() && theme < body, "{path} must choose its theme before it is painted");
        assert_eq!(html.matches("<nav class=\"tabs\"").count(), 1, "{path} has no tabs");
        for tab in ["href=\"/\"", "href=\"/integrations\"", "href=\"/activity\"", "href=\"/settings\""] {
            assert!(html.contains(tab), "{path} lacks the tab {tab}");
        }
        assert!(!html.contains("src=\"http") && !html.contains("href=\"http") && !html.contains("//cdn"), "{path} points at another site");
    }
    let (_, _, script) = f.get("/app.js").await;
    let script = String::from_utf8(script).unwrap();
    assert!(!script.contains("style:") && !script.contains("innerHTML"), "the script sets inline styles or raw markup");
    assert!(!script.contains("http://"), "the pages point at another site");
}

#[tokio::test(start_paused = true)]
async fn the_pages_can_be_installed_as_an_app() {
    let f = fixture("192.168.1.20");
    let (_, _, raw) = f.get("/manifest.webmanifest").await;
    let manifest: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!((manifest["start_url"].as_str(), manifest["display"].as_str()), (Some("/"), Some("standalone")));
    assert!(manifest["name"].as_str().is_some_and(|n| !n.is_empty()) && manifest["short_name"].as_str().is_some());
    let icons = manifest["icons"].as_array().unwrap();
    for size in ["192x192", "512x512"] {
        let icon = icons.iter().find(|i| i["sizes"] == size && i["type"] == "image/png").unwrap_or_else(|| panic!("no {size} PNG icon"));
        let (status, _, _) = f.get(icon["src"].as_str().unwrap()).await;
        assert_eq!(status, StatusCode::OK, "the {size} icon is not served");
    }
    assert!(icons.iter().any(|i| i["purpose"] == "maskable"), "no maskable icon");

    // Everything the service worker keeps for the shell is really served.
    let (_, _, worker) = f.get("/sw.js").await;
    let worker = String::from_utf8(worker).unwrap();
    let list = worker.split("const SHELL = [").nth(1).unwrap().split(']').next().unwrap();
    let shell: Vec<&str> = list.split(',').map(|s| s.trim().trim_matches('"')).filter(|s| !s.is_empty()).collect();
    assert!(shell.len() >= 4, "the shell list was not found: {list}");
    for path in shell {
        assert_eq!(f.get(path).await.0, StatusCode::OK, "the service worker keeps {path}, which is not served");
    }
    assert!(worker.contains("\"/api/\"") && worker.contains("\"/s/\""), "the service worker must leave calls and streams alone");
}

#[tokio::test(start_paused = true)]
async fn the_pages_calls_work_from_inside_the_home() {
    let f = fixture("192.168.1.20");

    let (status, _, raw) = f.get("/api/v1/info").await;
    assert_eq!(status, StatusCode::OK);
    let info: Info = serde_json::from_slice(&raw).unwrap();
    assert!(!info.sign_in, "the sign-in is off for now, and the page must be told so");

    let (status, _, raw) = f.ask(Method::POST, "/api/v1/roots", Some(("application/json", r#"{"name":"Test tone","kind":"tone"}"#))).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&raw));
    let root: RootView = serde_json::from_slice(&raw).unwrap();
    let (status, _, raw) = f.get("/api/v1/roots").await;
    let snapshot: Snapshot = serde_json::from_slice(&raw).unwrap();
    assert_eq!((status, snapshot.roots.len(), snapshot.roots[0].id.as_str()), (StatusCode::OK, 1, root.id.as_str()));

    // The Activity page's call: nobody listening, nothing kept yet, how long it would be kept,
    // and the formats a speaker can be sent, for its menus.
    let (status, _, raw) = f.get("/api/v1/activity").await;
    let mut activity: Value = serde_json::from_slice(&raw).unwrap();
    let formats = activity.as_object_mut().unwrap().remove("formats").unwrap();
    assert_eq!((status, &activity), (StatusCode::OK, &serde_json::json!({"days": 30, "downloads": [], "now": [], "playing": [], "past": [], "hosts": {}})));
    assert_eq!(formats[0], serde_json::json!({"id": "flac", "name": "Lossless (FLAC)"}));
    assert_eq!(formats.as_array().map(Vec::len), Some(4));
    // The Settings page's choice of days: JSON only, and never more than a year.
    let keep = |body| f.ask(Method::PUT, "/api/v1/activity", Some(("application/json", body)));
    let (status, _, raw) = keep(r#"{"days":7}"#).await;
    assert_eq!((status, serde_json::from_slice::<Value>(&raw).unwrap()["days"].as_u64()), (StatusCode::OK, Some(7)));
    assert_eq!(keep(r#"{"days":366}"#).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(f.ask(Method::PUT, "/api/v1/activity", Some(("text/plain", r#"{"days":0}"#))).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(f.h.trunk.activity().days, 7, "a refused choice changed the days");
}

#[tokio::test(start_paused = true)]
async fn stream_addresses_share_the_door() {
    let f = fixture("192.168.1.20");
    let root = f.h.root("Library books");
    let (_, key) = f.h.branch(&root);

    let (status, headers, _) = f.ask(Method::HEAD, &format!("/s/{key}/1.mp3"), None).await;
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "audio/mpeg"));
    assert_eq!(f.get("/s/wrong/1.mp3").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(start_paused = true)]
async fn a_caller_from_outside_the_home_gets_nothing() {
    let f = fixture("203.0.113.9");
    for path in ["/", "/app.js", "/manifest.webmanifest", "/api/v1/info", "/api/v1/roots", "/api/v1/events", "/api/v1/activity"] {
        assert_eq!(f.get(path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, _, _) = f.ask(Method::POST, "/api/v1/roots", Some(("application/json", r#"{"name":"x","kind":"tone"}"#))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(f.h.trunk.snapshot().roots.is_empty(), "a caller from outside the home made a root");
}

#[tokio::test(start_paused = true)]
async fn a_page_on_another_site_cannot_change_anything() {
    let f = fixture("192.168.1.20");
    // What another site's page can send without the browser asking first: a plain form post.
    for content_type in ["text/plain", "application/x-www-form-urlencoded", "multipart/form-data"] {
        let (status, _, _) = f.ask(Method::POST, "/api/v1/roots", Some((content_type, r#"{"name":"x","kind":"tone"}"#))).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{content_type}");
    }
    assert!(f.h.trunk.snapshot().roots.is_empty(), "a form post made a root");
    // And nothing here tells a browser that another site may read or write.
    for path in ["/", "/api/v1/roots"] {
        let (_, headers, _) = f.get(path).await;
        assert!(headers.keys().all(|name| !name.as_str().starts_with("access-control-")), "{path} sends cross-site permissions");
    }
}

#[tokio::test]
async fn only_a_home_json_gesture_can_reach_the_trial_browser() {
    let inside = fixture("192.168.1.20");
    let outside = fixture("203.0.113.9");
    let gesture = r#"{"action":"reload"}"#;
    let path = "/api/browser";
    assert_eq!(inside.ask(Method::POST, path, Some(("text/plain", gesture))).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(outside.ask(Method::POST, path, Some(("application/json", gesture))).await.0, StatusCode::NOT_FOUND);
    let (status, headers, _) = inside.ask(Method::POST, path, Some(("application/json", gesture))).await;
    if cfg!(feature = "webrtc") {
        assert_eq!(status, StatusCode::FORBIDDEN, "no HTTP gestures, even without a configured worker");
    } else {
        assert_eq!(status, StatusCode::NOT_FOUND, "the browser root has not been configured");
    }
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let health = "/api/browser/status";
    assert_eq!(outside.get(health).await.0, StatusCode::NOT_FOUND);
    let (status, headers, body) = inside.get(health).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), serde_json::json!({"service":"failed", "browser":"unknown"}));
}

#[tokio::test(start_paused = true)]
async fn a_connected_apps_own_door_is_not_on_the_front_door() {
    let f = fixture("192.168.1.20");
    let (_, key) = f.h.trunk.add_app("Preset manager", None).unwrap();
    // A parent's page lists the apps here, and never their keys.
    let (status, _, raw) = f.get("/api/v1/apps").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&raw).contains(key.reveal()), "the page was given an app's key");
    // The door an app calls is on the private listener only, so the proxy never passes it.
    for path in ["/apps/v1/connection", "/apps/v1/items", "/api/apps/v1/items"] {
        let request = Request::builder().uri(path).header(header::AUTHORIZATION, format!("Bearer {}", key.reveal())).body(Body::empty()).unwrap();
        let response = f.door.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path} answered on the front door");
    }
}
