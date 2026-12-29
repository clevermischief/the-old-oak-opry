//! Copying a title's files through the catalog door, against stand-in library and music
//! servers on this machine: the originals listed, and passed on unchanged, whole or in ranges.
//! `scripts/check_files.py` does the same against real servers.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Uri;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;

use super::files::{files_examples, switch};
use super::*;

pub(super) const MAY: &str = "key-that-may-download";
const MAY_NOT: &str = "key-that-may-not";
const SONG_BYTES: usize = 3000;

/// What the stand-in servers were asked, by path and query, keys left out.
#[derive(Clone, Default)]
struct Asked(Arc<Mutex<Vec<String>>>);

/// The file a stand-in serves, `length` bytes long: no two neighbouring bytes alike.
fn file(n: u8, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i % 251) as u8 ^ n).collect()
}

fn library(asked: &Asked, uri: &Uri, headers: &HeaderMap) -> Response {
    let path = uri.path().to_owned();
    let key = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default().trim_start_matches("Bearer ").to_owned();
    asked.0.lock().unwrap().push(path.clone());
    if key != MAY && key != MAY_NOT {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let audio = |bytes: Vec<u8>| ([(header::CONTENT_TYPE, "audio/mpeg")], bytes).into_response();
    match path.as_str() {
        "/books/api/me" => axum::Json(json!({"id": "u", "username": "u", "permissions": {"download": key == MAY}})).into_response(),
        "/books/api/items/i1" => axum::Json(json!({"media": {"duration": 40, "metadata": {"title": "The Lantern Boat"},
            "chapters": [{"title": "Chapter 1", "start": 0}, {"title": "Chapter 2", "start": 20}],
            "tracks": [
                // Out of date, as after a file changed since the server's last scan: the file has 4000 bytes.
                {"startOffset": 0, "duration": 20, "contentUrl": "/api/items/i1/file/1", "mimeType": "audio/mpeg", "metadata": {"size": 3000, "mtimeMs": 1}},
                {"startOffset": 20, "duration": 20, "contentUrl": "/api/items/i1/file/2", "mimeType": "audio/mpeg", "metadata": {"size": 5000, "mtimeMs": 1}}]}}))
        .into_response(),
        // This one answers a range itself; the music server's ignores them.
        "/books/api/items/i1/file/1/download" if key == MAY => {
            let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("bytes=")).and_then(|v| v.split_once('-'));
            let Some((from, to)) = asked.and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))) else { return audio(file(1, 4000)) };
            let span = format!("bytes {from}-{to}/4000");
            (StatusCode::PARTIAL_CONTENT, [(header::CONTENT_TYPE, "audio/mpeg".to_owned()), (header::CONTENT_RANGE, span)], file(1, 4000)[from..=to].to_vec()).into_response()
        }
        // A body that ends short of the length it promised.
        "/books/api/items/i1/file/2/download" if key == MAY => {
            let short = futures_util::stream::unfold(0, |step| async move {
                match step {
                    0 => Some((Ok(Bytes::from(file(2, 2500))), 1)),
                    1 => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        Some((Err(std::io::Error::other("gone")), 2))
                    }
                    _ => None,
                }
            });
            ([(header::CONTENT_TYPE, "audio/mpeg"), (header::CONTENT_LENGTH, "5000")], axum::body::Body::from_stream(short)).into_response()
        }
        _ => StatusCode::FORBIDDEN.into_response(),
    }
}

fn music(asked: &Asked, uri: &Uri) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    let key = query.split('&').find_map(|pair| pair.strip_prefix("apiKey=")).unwrap_or_default().to_owned();
    let plain: Vec<&str> = query.split('&').filter(|pair| !pair.starts_with("apiKey=")).collect();
    asked.0.lock().unwrap().push(format!("{}?{}", uri.path(), plain.join("&")));
    let ok = |mut body: Value| {
        body["status"] = json!("ok");
        axum::Json(json!({"subsonic-response": body})).into_response()
    };
    let refused = || axum::Json(json!({"subsonic-response": {"status": "failed", "error": {"code": 50, "message": "not allowed"}}})).into_response();
    match uri.path() {
        "/music/rest/tokenInfo.view" => ok(json!({"tokenInfo": {"username": if key == MAY { "sam" } else { "alex" }}})),
        "/music/rest/getUser.view" => ok(json!({"user": {"username": "x", "downloadRole": key == MAY}})),
        "/music/rest/getAlbum.view" => ok(json!({"album": {"id": "al1", "name": "Harbour Songs", "songCount": 2, "song": [
            {"id": "s1", "title": "Tide", "duration": 30, "size": SONG_BYTES, "contentType": "audio/mpeg"},
            {"id": "s2", "title": "Gull", "duration": 40, "size": SONG_BYTES, "contentType": "audio/flac"}]}})),
        "/music/rest/download.view" if key == MAY => ([(header::CONTENT_TYPE, "audio/mpeg")], file(7, SONG_BYTES)).into_response(),
        _ => refused(),
    }
}

/// Stand-in servers at `/books/` and `/music/` on one port.
async fn servers() -> (String, Asked) {
    let asked = Asked::default();
    let serve = |State(asked): State<Asked>, uri: Uri, headers: HeaderMap| async move {
        if uri.path().starts_with("/books/") { library(&asked, &uri, &headers) } else { music(&asked, &uri) }
    };
    let router = axum::Router::new().fallback(serve).with_state(asked.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address: SocketAddr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://{address}"), asked)
}

/// The household: a book Sam may copy and Alex may not, and an album on a music server.
pub(super) fn household(base: &str) -> store::State {
    let account = |server: String, protocol, key: &str, label: &str, item: &str| Account {
        protocol,
        selected: Default::default(),
        form_post: false,
        server,
        user: label.to_lowercase(),
        label: label.into(),
        key: Key::from_value(key),
        items: [item.to_owned()].into(),
        downloads: key == MAY,
    };
    let (books, songs) = (format!("{base}/books/"), format!("{base}/music/"));
    let recording = |server: &str, protocol, item: &str, title: &str, key: &str| Recording {
        protocol,
        has_art: false,
        server: server.into(),
        item: item.into(),
        title: title.into(),
        details: BookDetails { seconds: Some(40), ..Default::default() },
        key: Key::from_value(key),
        personal: Default::default(),
        parts: None,
    };
    let mut direct = DirectLibrary::default();
    direct.accounts.insert("sam".into(), account(books.clone(), Default::default(), MAY, "Sam", "i1"));
    direct.accounts.insert("alex".into(), account(books.clone(), Default::default(), MAY_NOT, "Alex", "i1"));
    direct.accounts.insert("tunes".into(), account(songs.clone(), store::direct::Protocol::Music, MAY, "Tunes", "album:al1"));
    direct.books.insert("dbook1".into(), recording(&books, Default::default(), "i1", "The Lantern Boat", "BookKey"));
    direct.books.insert("dalbum".into(), recording(&songs, store::direct::Protocol::Music, "album:al1", "Harbour Songs", "AlbumKey"));
    store::State { direct, ..state() }
}

async fn read(f: &Fixture, path: &str) -> (StatusCode, HeaderMap, Result<Bytes, String>) {
    ranged(f, path, None).await
}

async fn ranged(f: &Fixture, path: &str, range: Option<&str>) -> (StatusCode, HeaderMap, Result<Bytes, String>) {
    let mut request = Request::builder().uri(format!("/apps/v1{path}")).header(header::AUTHORIZATION, format!("Bearer {}", f.key));
    if let Some(range) = range {
        request = request.header(header::RANGE, range);
    }
    let response = f.door.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    (status, headers, response.into_body().collect().await.map(|b| b.to_bytes()).map_err(|e| e.to_string()))
}

#[tokio::test]
async fn a_book_s_originals_are_listed_and_passed_on_unchanged_and_nothing_is_kept_or_opened() {
    let (base, asked) = servers().await;
    let (f, all) = (fixture_with(household(&base)), files_examples());
    let refused = f.app(Method::GET, "/items/dbook1/files", None, StatusCode::FORBIDDEN).await;
    assert_eq!(refused["error"], example(&all, "refused-no-files-grant")["error"]);
    switch(&f, "files", true).await;

    let listing = f.app(Method::GET, "/items/dbook1/files?listener=sam", None, StatusCode::OK).await;
    fits(&example(&all, "files"), &listing, "files");
    let files = listing["files"].as_array().unwrap();
    let shown: Vec<(&str, f64, u64)> =
        files.iter().map(|p| (p["id"].as_str().unwrap(), p["start_seconds"].as_f64().unwrap(), p["size_bytes"].as_u64().unwrap())).collect();
    assert_eq!(shown, [("f1", 0.0, 4000), ("f2", 20.0, 5000)], "the size the server sends, not the one it lists");
    assert_eq!(listing["chapters"][1], json!({"number": 2, "title": "Chapter 2", "start_seconds": 20.0, "duration_seconds": 20.0}));
    assert_eq!(f.app(Method::GET, "/items/dbook1/files", None, StatusCode::OK).await, listing, "the same ids and tags each time");

    assert!(f.h.trunk.activity().downloads.is_empty(), "reading the list was noted as a copy");
    let (status, headers, body) = read(&f, "/items/dbook1/files/f1").await;
    assert_eq!((status, body.unwrap().to_vec()), (StatusCode::OK, file(1, 4000)));
    // Activity says who copied what, once however many reads it takes.
    assert_eq!(ranged(&f, "/items/dbook1/files/f1", Some("bytes=10-20")).await.2.unwrap().len(), 11);
    let noted = f.h.trunk.activity().downloads;
    assert_eq!(
        noted.iter().map(|d| (d.app.as_str(), d.item.as_str(), d.title.as_str())).collect::<Vec<_>>(),
        [(f.h.trunk.apps()[0].label.as_str(), "dbook1", "The Lantern Boat")]
    );
    f.h.trunk.keep_activity(0).unwrap();
    assert!(f.h.trunk.activity().downloads.is_empty(), "a household that keeps no history kept a copy");
    assert_eq!(read(&f, "/items/dbook1/files/f1").await.0, StatusCode::OK);
    f.h.trunk.keep_activity(30).unwrap();
    assert!(f.h.trunk.activity().downloads.is_empty(), "a copy was noted while no history is kept");
    for (name, want) in
        [(header::CONTENT_TYPE, "audio/mpeg"), (header::CONTENT_LENGTH, "4000"), (header::ACCEPT_RANGES, "bytes"), (header::CACHE_CONTROL, "no-store")]
    {
        assert_eq!(headers[&name].to_str().unwrap(), want, "{name}");
    }
    assert_eq!(headers[header::ETAG].to_str().unwrap(), files[0]["etag"]);
    let (status, headers, body) = ranged(&f, "/items/dbook1/files/f1", Some("bytes=100-199")).await;
    assert_eq!((status, body.unwrap().to_vec()), (StatusCode::PARTIAL_CONTENT, file(1, 4000)[100..200].to_vec()));
    assert_eq!((headers[header::CONTENT_RANGE].to_str().unwrap(), headers[header::CONTENT_LENGTH].to_str().unwrap()), ("bytes 100-199/4000", "100"));
    let (status, headers, _) = ranged(&f, "/items/dbook1/files/f1", Some("bytes=4000-")).await;
    assert_eq!((status, headers[header::CONTENT_RANGE].to_str().unwrap()), (StatusCode::RANGE_NOT_SATISFIABLE, "bytes */4000"));

    // A server that stops short: the caller sees a broken body, never a short one that looks whole.
    let (status, headers, body) = read(&f, "/items/dbook1/files/f2").await;
    assert_eq!(headers[header::CONTENT_LENGTH].as_bytes(), b"5000", "{status} {body:?}");
    assert!(body.is_err(), "a short body arrived as if whole");

    // A copy is a read: no session at the library server, no bookmark, no visit, no speaker.
    let seen = asked.0.lock().unwrap().clone();
    assert!(seen.iter().all(|path| !path.contains("/play") && !path.contains("/session") && !path.contains("/progress")), "{seen:?}");
    assert!(f.h.saved().activity.is_empty() && f.h.trunk.speakers().is_empty());
}

#[tokio::test]
async fn refusals_follow_the_contract() {
    let (base, _) = servers().await;
    let (f, all) = (fixture_with(household(&base)), files_examples());
    switch(&f, "files", true).await;
    for (path, want, example_name) in [
        ("/items/dbook1/files?listener=alex", StatusCode::CONFLICT, "refused-cannot-download"),
        ("/items/btitle1/files", StatusCode::CONFLICT, "refused-cannot-download"),
    ] {
        let refused = f.app(Method::GET, path, None, want).await;
        assert_eq!(refused["error"], example(&all, example_name)["error"], "{path}");
    }
    let refused = f.app(Method::GET, "/items/dbook1/files?listener=alex", None, StatusCode::CONFLICT).await;
    assert_eq!(refused["message"], example(&all, "refused-cannot-download")["message"]);
    // The named listener reads the bytes too: one who may not download is refused them.
    assert_eq!(read(&f, "/items/dbook1/files/f1?listener=alex").await.0, StatusCode::CONFLICT);
    f.app(Method::GET, "/items/dbook1/files?listener=nobody", None, StatusCode::CONFLICT).await;
    f.app(Method::GET, "/items/nothing/files", None, StatusCode::NOT_FOUND).await;
    for path in ["/items/dbook1/files/f3", "/items/dbook1/files/f0", "/items/dbook1/files/piece"] {
        assert_eq!(read(&f, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, _, body) = ranged(&f, "/items/dbook1/files/f1", Some("bytes=0-1,5-9")).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(serde_json::from_slice::<Value>(&body.unwrap()).unwrap()["error"], example(&all, "refused-range")["error"]);
    switch(&f, "files", false).await;
    assert_eq!(read(&f, "/items/dbook1/files/f1").await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_servers_own_download_rule_is_asked_again_and_a_revoked_key_copies_nothing() {
    let (base, _) = servers().await;
    let mut state = household(&base);
    // Opry last heard Alex may download, and Sam's key has since been revoked.
    state.direct.accounts.get_mut("alex").unwrap().downloads = true;
    state.direct.accounts.get_mut("sam").unwrap().key = Key::from_value("revoked");
    let f = fixture_with(state);
    switch(&f, "files", true).await;
    f.app(Method::GET, "/items/dbook1/files?listener=alex", None, StatusCode::CONFLICT).await;
    assert!(!f.h.saved().direct.accounts["alex"].downloads, "what the server said was not kept");
    let away = f.app(Method::GET, "/items/dbook1/files?listener=sam", None, StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(away["error"], "unavailable");
}

#[tokio::test]
async fn songs_are_read_through_the_music_servers_download_call_and_a_range_it_ignores_is_cut_here() {
    let (base, asked) = servers().await;
    let f = fixture_with(household(&base));
    switch(&f, "files", true).await;
    let items = f.app(Method::GET, "/items?kind=music", None, StatusCode::OK).await;
    let album = items["items"].as_array().unwrap().iter().find(|item| item["id"] == "dalbum").unwrap();
    assert_eq!(album["files"], true);
    let listing = f.app(Method::GET, "/items/dalbum/files", None, StatusCode::OK).await;
    let kinds: Vec<(&str, f64)> =
        listing["files"].as_array().unwrap().iter().map(|p| (p["content_type"].as_str().unwrap(), p["start_seconds"].as_f64().unwrap())).collect();
    assert_eq!(kinds, [("audio/mpeg", 0.0), ("audio/flac", 30.0)], "originals keep their own type");
    let (status, headers, body) = read(&f, "/items/dalbum/files/f2").await;
    assert_eq!((status, body.unwrap().to_vec()), (StatusCode::OK, file(7, SONG_BYTES)));
    assert_eq!(headers[header::CONTENT_LENGTH].as_bytes(), SONG_BYTES.to_string().as_bytes());
    let (status, headers, body) = ranged(&f, "/items/dalbum/files/f1", Some("bytes=-100")).await;
    assert_eq!((status, body.unwrap().to_vec()), (StatusCode::PARTIAL_CONTENT, file(7, SONG_BYTES)[SONG_BYTES - 100..].to_vec()));
    assert_eq!(headers[header::CONTENT_RANGE].to_str().unwrap(), format!("bytes {}-{}/{SONG_BYTES}", SONG_BYTES - 100, SONG_BYTES - 1));
    let seen = asked.0.lock().unwrap().clone();
    assert!(seen.iter().any(|path| path.starts_with("/music/rest/download.view") && path.contains("id=s2")), "{seen:?}");
    assert!(seen.iter().all(|path| !path.contains("stream.view") && !path.contains("scrobble")), "a copy streamed past the download rule: {seen:?}");
}
