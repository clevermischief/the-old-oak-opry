//! Listening reports through the catalog door, written at stand-in library and music
//! servers that keep progress as the library server was seen to keep it: a synced session
//! moves progress only when it is newer than the server's own last update, which the server
//! stamps with its own clock. `scripts/check_files.py` writes them to real servers.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::Uri;
use axum::response::{IntoResponse, Response};

use super::copies::household;
use super::files::{report_examples, switch};
use super::*;

/// The server's clock, later than every report here.
const SERVER_NOW: i64 = 1_900_000_000_000;

#[derive(Default)]
struct Server {
    progress: Option<Value>,
    sessions: Vec<Value>,
    patches: Vec<Value>,
    scrobbles: Vec<String>,
    clock: i64,
    /// Reads of the place still to be refused, as a slow server's may be just after a write.
    lagging: usize,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Server>>);

impl Server {
    fn stamp(&mut self) -> i64 {
        self.clock += 1;
        SERVER_NOW + self.clock
    }

    fn sync(&mut self, session: &Value) -> bool {
        let newer = self.progress.as_ref().is_none_or(|p| session["updatedAt"].as_i64().unwrap() >= p["lastUpdate"].as_i64().unwrap());
        if newer {
            let last = self.stamp();
            self.progress = Some(json!({"currentTime": session["currentTime"], "isFinished": false, "lastUpdate": last}));
        }
        let id = session["id"].clone();
        self.sessions.retain(|kept| kept["id"] != id);
        self.sessions.push(session.clone());
        newer
    }
}

async fn serve(State(shared): State<Shared>, method: Method, uri: Uri, body: axum::body::Bytes) -> Response {
    let mut server = shared.0.lock().unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match (method.as_str(), uri.path()) {
        ("GET", "/books/api/items/i1") => axum::Json(json!({"media": {"duration": 40}})).into_response(),
        ("GET", "/books/api/me/progress/i1") if server.lagging > 0 && server.progress.is_some() => {
            server.lagging -= 1;
            StatusCode::NOT_FOUND.into_response()
        }
        ("GET", "/books/api/me/progress/i1") => {
            server.progress.clone().map_or_else(|| StatusCode::NOT_FOUND.into_response(), |p| axum::Json(p).into_response())
        }
        ("PATCH", "/books/api/me/progress/i1") => {
            server.patches.push(body.clone());
            let last = server.stamp();
            let progress = server.progress.get_or_insert_with(|| json!({}));
            for (key, value) in body.as_object().unwrap() {
                progress[key] = value.clone();
            }
            progress["lastUpdate"] = json!(last);
            "OK".into_response()
        }
        ("POST", "/books/api/session/local-all") => {
            let session = &body["sessions"][0];
            let synced = server.sync(session);
            axum::Json(json!({"results": [{"id": session["id"], "success": true, "progressSynced": synced}]})).into_response()
        }
        ("GET", "/music/rest/getAlbum.view") => {
            axum::Json(json!({"subsonic-response": {"status": "ok", "album": {"id": "al1", "name": "Harbour Songs", "songCount": 2, "song": [
            {"id": "s1", "title": "Tide", "duration": 30}, {"id": "s2", "title": "Gull", "duration": 40}]}}}))
            .into_response()
        }
        ("GET", "/music/rest/scrobble.view") => {
            let plain: Vec<&str> = uri.query().unwrap_or_default().split('&').filter(|pair| !pair.starts_with("apiKey=")).collect();
            server.scrobbles.push(plain.join("&"));
            axum::Json(json!({"subsonic-response": {"status": "ok"}})).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn servers() -> (String, Shared) {
    let shared = Shared::default();
    let router = axum::Router::new().fallback(serve).with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://{address}"), shared)
}

/// A report from the contract's own shape, for Sam.
fn report(id: &str, (started, ended): (&str, &str), (from, to): (f64, f64), finished: bool) -> Value {
    json!({"id": id, "listener": "sam", "started_at": started, "ended_at": ended, "from_seconds": from, "to_seconds": to,
        "heard_seconds": to - from, "finished_parts": [], "finished": finished, "inferred": false})
}

/// Waits until the stand-in has been written `n` sessions or scrobbles.
async fn written(shared: &Shared, n: usize) -> Server {
    for _ in 0..200 {
        {
            let server = shared.0.lock().unwrap();
            if server.sessions.len() + server.scrobbles.len() >= n {
                let s = &*server;
                return Server {
                    progress: s.progress.clone(),
                    sessions: s.sessions.clone(),
                    patches: s.patches.clone(),
                    scrobbles: s.scrobbles.clone(),
                    clock: s.clock,
                    lagging: s.lagging,
                };
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the report was never written");
}

#[tokio::test]
async fn reports_answer_in_the_contracts_shapes() {
    let (base, _) = servers().await;
    let (f, all) = (fixture_with(household(&base)), report_examples());
    let exchange = |name: &str| all["exchanges"].as_array().unwrap().iter().find(|e| e["name"] == name).unwrap()["request"]["body"].clone();
    let with_sam = |name: &str| {
        let mut body = exchange(name);
        body["listener"] = json!("sam");
        body
    };
    let refused = f.app(Method::POST, "/items/dbook1/listening", Some(exchange("refused-no-listening-grant")), StatusCode::FORBIDDEN).await;
    assert_eq!(refused["error"], "not_granted");
    switch(&f, "listening", true).await;
    // The examples' book is longer than the stand-in's; these positions fit inside 40 seconds.
    let mut first = with_sam("report");
    (first["from_seconds"], first["to_seconds"], first["heard_seconds"]) = (json!(1.5), json!(20.0), json!(18.5));
    assert_eq!(f.app(Method::POST, "/items/dbook1/listening", Some(first.clone()), StatusCode::ACCEPTED).await, json!({"accepted": true}));
    assert_eq!(f.app(Method::POST, "/items/dbook1/listening", Some(first), StatusCode::OK).await, json!({"accepted": true}), "a repeat does nothing");
    let refused = f.app(Method::POST, "/items/dbook1/listening", Some(exchange("refused-unknown-listener")), StatusCode::CONFLICT).await;
    assert_eq!(refused["error"], "listener_unavailable");
    let refused = f.app(Method::POST, "/items/dbook1/listening", Some(with_sam("refused-times-out-of-order")), StatusCode::BAD_REQUEST).await;
    assert_eq!(refused["error"], "invalid");
    f.app(Method::POST, "/items/dbook1/listening", Some(with_sam("report")), StatusCode::BAD_REQUEST).await;
    f.app(
        Method::POST,
        "/items/dbook1/listening",
        Some(report("r-past", ("2026-12-05T18:00:00Z", "2026-12-05T18:10:00Z"), (0.0, 400.0), false)),
        StatusCode::BAD_REQUEST,
    )
    .await;
    f.app(Method::POST, "/items/btitle1/listening", Some(with_sam("report")), StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn a_report_is_a_listening_session_at_the_library_server_and_moves_progress_only_forward_and_when_newer() {
    let (base, shared) = servers().await;
    let f = fixture_with(household(&base));
    switch(&f, "listening", true).await;
    let send = |body: Value| f.app(Method::POST, "/items/dbook1/listening", Some(body), StatusCode::ACCEPTED);

    send(report("r1", ("2026-12-05T18:00:00Z", "2026-12-05T18:00:15Z"), (5.0, 20.0), false)).await;
    let server = written(&shared, 1).await;
    let session = &server.sessions[0];
    assert_eq!((session["timeListening"].as_f64(), session["startTime"].as_f64(), session["currentTime"].as_f64()), (Some(15.0), Some(5.0), Some(20.0)));
    assert_eq!((session["startedAt"].as_i64(), session["updatedAt"].as_i64()), (Some(1_796_493_600_000), Some(1_796_493_615_000)));
    assert_eq!(
        (session["date"].as_str(), session["dayOfWeek"].as_str(), session["libraryItemId"].as_str()),
        (Some("2026-12-05"), Some("Saturday"), Some("i1"))
    );
    assert_eq!(server.progress.as_ref().unwrap()["currentTime"], 20.0);

    // Sent later but heard earlier: its listening counts, the place stays.
    send(report("r0", ("2026-12-05T17:00:00Z", "2026-12-05T17:00:30Z"), (0.0, 30.0), false)).await;
    let server = written(&shared, 2).await;
    assert_eq!(server.progress.as_ref().unwrap()["currentTime"], 20.0, "an older report moved the place");

    // Newer, but behind: the place is not moved back.
    send(report("r2", ("2026-12-05T19:00:00Z", "2026-12-05T19:00:05Z"), (5.0, 10.0), false)).await;
    let server = written(&shared, 3).await;
    assert_eq!(server.progress.as_ref().unwrap()["currentTime"], 20.0, "a report moved the place back");

    // Newer and further, though the server stamped its last update later than the report:
    // that update was Opry's own write, of a report that ended before this one.
    send(report("r3", ("2026-12-05T20:00:00Z", "2026-12-05T20:00:10Z"), (20.0, 40.0), true)).await;
    let server = written(&shared, 4).await;
    for _ in 0..100 {
        if shared.0.lock().unwrap().progress.as_ref().is_some_and(|p| p["isFinished"] == true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let progress = shared.0.lock().unwrap().progress.clone().unwrap();
    assert_eq!((&progress["currentTime"], &progress["isFinished"]), (&json!(40.0), &json!(true)), "{:?}", server.patches);
}

#[tokio::test]
async fn a_finished_song_is_scrobbled_and_a_partly_heard_one_is_not() {
    let (base, shared) = servers().await;
    let mut state = household(&base);
    state.direct.books.get_mut("dalbum").unwrap().details.seconds = Some(70);
    let f = fixture_with(state);
    switch(&f, "listening", true).await;
    let mut body = report("m1", ("2026-12-05T18:00:00Z", "2026-12-05T18:01:00Z"), (0.0, 50.0), false);
    (body["listener"], body["finished_parts"], body["inferred"]) = (json!("tunes"), json!([1]), json!(true));
    f.app(Method::POST, "/items/dalbum/listening", Some(body), StatusCode::ACCEPTED).await;
    let server = written(&shared, 1).await;
    assert_eq!(server.scrobbles.len(), 1, "{:?}", server.scrobbles);
    let scrobble = &server.scrobbles[0];
    assert!(scrobble.contains("id=s1") && scrobble.contains("submission=true") && scrobble.contains("time=1796493630000"), "{scrobble}");
}

/// As in real listening: credits, then into the next chapter, two reports about 15 seconds apart. The
/// server stamps Opry's first write with its own clock, later than the second report's end,
/// and a slow server does not yet show that write when Opry reads it back.
#[tokio::test]
async fn a_second_report_moves_the_place_on_past_opry_s_own_first_write() {
    let (base, shared) = servers().await;
    let f = fixture_with(household(&base));
    switch(&f, "listening", true).await;
    let send = |body: Value| f.app(Method::POST, "/items/dbook1/listening", Some(body), StatusCode::ACCEPTED);
    shared.0.lock().unwrap().lagging = 1;
    send(report("p1", ("2026-12-05T23:15:27Z", "2026-12-05T23:15:43Z"), (0.0, 16.0), false)).await;
    let first = written(&shared, 1).await.progress.unwrap();
    assert_eq!(first["currentTime"], 16.0);
    send(report("p2", ("2026-12-05T23:15:44Z", "2026-12-05T23:16:09Z"), (16.0, 35.0), false)).await;
    let server = written(&shared, 2).await;
    let place = server.progress.unwrap();
    assert_eq!(place["currentTime"], 35.0, "the second report was refused for Opry's own first write");
    // The server's own sync took it: the session is stamped just after the server's last update.
    assert!(server.sessions[1]["updatedAt"].as_i64().unwrap() > first["lastUpdate"].as_i64().unwrap());

    // Another device moves the place after Opry's write: a report that ended before stays out.
    {
        let mut server = shared.0.lock().unwrap();
        let last = server.stamp();
        server.progress = Some(json!({"currentTime": 30.0, "isFinished": false, "lastUpdate": last}));
    }
    send(report("p3", ("2026-12-05T23:16:10Z", "2026-12-05T23:16:20Z"), (35.0, 40.0), false)).await;
    let server = written(&shared, 3).await;
    assert_eq!(server.progress.unwrap()["currentTime"], 30.0, "a report overwrote another device's newer place");
}
