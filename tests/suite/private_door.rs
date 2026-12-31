//! The private door.

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use opry::api::{self, Door, Info};
use opry::store::Kind;
use opry::trunk::{BranchView, Hint, RootView, Snapshot};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL, ROOTS_KEY, key_of};

struct Fixture {
    h: Harness,
    door: Router,
}

fn fixture() -> Fixture {
    let h = Harness::new();
    let door = api::router(Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) });
    Fixture { h, door }
}

/// One request: the key to send (if any), and a JSON body (if any).
struct Ask<'a> {
    key: Option<&'a str>,
    method: Method,
    path: &'a str,
    body: Option<&'a str>,
    content_type: &'a str,
}

fn ask<'a>(method: Method, path: &'a str, body: Option<&'a str>) -> Ask<'a> {
    Ask { key: Some(API_KEY), method, path, body, content_type: "application/json" }
}

impl Fixture {
    async fn send(&self, ask: Ask<'_>) -> (StatusCode, Vec<u8>) {
        let mut request = Request::builder().method(ask.method).uri(ask.path);
        if let Some(key) = ask.key {
            request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
        }
        if ask.body.is_some() {
            request = request.header(header::CONTENT_TYPE, ask.content_type);
        }
        let body = ask.body.map_or_else(Body::empty, |b| Body::from(b.to_owned()));
        let response = self.door.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        (status, response.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    async fn json<T: DeserializeOwned>(&self, ask: Ask<'_>, want: StatusCode) -> T {
        let (status, raw) = self.send(ask).await;
        assert_eq!(status, want, "{}", String::from_utf8_lossy(&raw));
        serde_json::from_slice(&raw).unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn every_call_needs_the_key() {
    let f = fixture();
    for path in ["/v1/info", "/v1/roots", "/v1/events", "/v1/nothing-here"] {
        for key in [None, Some("nope"), Some(ROOTS_KEY)] {
            let (status, _) = f.send(Ask { key, ..ask(Method::GET, path, None) }).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} with key {key:?}");
        }
    }
    let (status, _) = f.send(Ask { key: None, ..ask(Method::POST, "/v1/roots", Some(r#"{"name":"x","kind":"tone"}"#)) }).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(f.h.trunk.snapshot().roots.is_empty(), "a call without the key made a root");
}

#[tokio::test(start_paused = true)]
async fn info_names_the_format_and_only_kinds_of_arrival() {
    let f = fixture();
    let info: Info = f.json(ask(Method::GET, "/v1/info", None), StatusCode::OK).await;
    assert_eq!((info.version.as_str(), info.public_url.as_str(), info.format.content_type.as_str()), ("test", PUBLIC_URL, "audio/mpeg"));
    assert_eq!((info.format.rate, info.format.channels, info.format.bit_rate_kbps), (44_100, 2, 128));
    assert_eq!(info.kinds, [Kind::Receiver, Kind::Browser, Kind::Tone]);
}

#[tokio::test(start_paused = true)]
async fn roots_and_branches_through_the_door() {
    let f = fixture();

    let root: RootView = f.json(ask(Method::POST, "/v1/roots", Some(r#"{"name":"Library books","kind":"browser"}"#)), StatusCode::CREATED).await;
    let branches = format!("/v1/roots/{}/branches", root.id);
    let branch: BranchView = f.json(ask(Method::POST, &branches, Some(r#"{"label":"Library card"}"#)), StatusCode::CREATED).await;
    let key = key_of(&branch.address);
    assert!(f.h.trunk.has_key(&key), "the address in the answer does not work");

    let root_path = format!("/v1/roots/{}", root.id);
    let changed: RootView = f.json(ask(Method::PATCH, &root_path, Some(r#"{"name":"Books","enabled":false}"#)), StatusCode::OK).await;
    assert!(changed.name == "Books" && !changed.enabled);
    let listening = format!("/v1/branches/{}/listening", branch.id);
    assert_eq!(f.send(ask(Method::PUT, &listening, Some(r#"{"state":"playing","speaker":"Bedroom"}"#))).await.0, StatusCode::NO_CONTENT);
    let snapshot: Snapshot = f.json(ask(Method::GET, "/v1/roots", None), StatusCode::OK).await;
    let report = snapshot.roots[0].branches[0].report.clone().unwrap();
    assert_eq!((report.state, report.speaker.as_str(), report.at.to_string().as_str()), (Hint::Playing, "Bedroom", "2026-11-23T12:00:00Z"));

    assert_eq!(f.send(ask(Method::DELETE, &format!("/v1/branches/{}", branch.id), None)).await.0, StatusCode::NO_CONTENT);
    assert!(!f.h.trunk.has_key(&key), "the key still works after its branch was removed");
    assert_eq!(f.send(ask(Method::DELETE, &root_path, None)).await.0, StatusCode::NO_CONTENT);
    assert!(f.h.trunk.snapshot().roots.is_empty());
}

#[tokio::test(start_paused = true)]
async fn problems_get_plain_answers() {
    let f = fixture();
    let root = f.h.root("Library books");
    let (branch, _) = f.h.branch(&root);
    let listening = format!("/v1/branches/{branch}/listening");
    let command = format!("/v1/roots/{root}/command");
    for (name, method, path, body, want) in [
        ("a root with a service for a kind", Method::POST, "/v1/roots", Some(r#"{"name":"Music","kind":"someservice"}"#), StatusCode::BAD_REQUEST),
        ("an unknown field", Method::POST, "/v1/roots", Some(r#"{"name":"x","kind":"tone","record":true}"#), StatusCode::BAD_REQUEST),
        ("not JSON", Method::POST, "/v1/roots", Some("name=x"), StatusCode::BAD_REQUEST),
        ("a branch on no root", Method::POST, "/v1/roots/nobody/branches", Some("{}"), StatusCode::NOT_FOUND),
        ("listening on no branch", Method::PUT, "/v1/branches/nobody/listening", Some(r#"{"state":"playing"}"#), StatusCode::NOT_FOUND),
        ("a hint that is not one", Method::PUT, listening.as_str(), Some(r#"{"state":"loud"}"#), StatusCode::BAD_REQUEST),
        ("a command that is not one", Method::POST, command.as_str(), Some(r#"{"cmd":"rewind"}"#), StatusCode::BAD_REQUEST),
        ("a command to a root that is not running", Method::POST, command.as_str(), Some(r#"{"cmd":"pause"}"#), StatusCode::CONFLICT),
        ("removing no root", Method::DELETE, "/v1/roots/nobody", None, StatusCode::NOT_FOUND),
    ] {
        let problem: Value = f.json(ask(method, path, body), want).await;
        assert!(problem["error"].as_str().is_some_and(|words| !words.is_empty()), "{name}: no words in the answer");
    }
    assert_eq!(f.send(ask(Method::GET, "/v1/recordings", None)).await.0, StatusCode::NOT_FOUND, "a path that is not there");
}

#[tokio::test(start_paused = true)]
async fn a_body_must_say_it_is_json_and_be_small() {
    let f = fixture();
    let plain = Ask { content_type: "text/plain", ..ask(Method::POST, "/v1/roots", Some(r#"{"name":"x","kind":"tone"}"#)) };
    assert_eq!(f.send(plain).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE, "what a web page can send without asking");

    let huge = format!(r#"{{"name":"{}","kind":"tone"}}"#, "x".repeat(100_000));
    let (status, _) = f.send(ask(Method::POST, "/v1/roots", Some(&huge))).await;
    assert!(status.is_client_error(), "a 100 kB body got {status}");
    assert!(f.h.trunk.snapshot().roots.is_empty());
}

#[tokio::test(start_paused = true)]
async fn events_send_the_state_at_once_and_after_every_change() {
    let f = fixture();
    let request = Request::builder().uri("/v1/events").header(header::AUTHORIZATION, format!("Bearer {API_KEY}")).body(Body::empty()).unwrap();
    let response = f.door.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/event-stream");
    let mut body = response.into_body();
    let mut next_state = async || -> Option<Snapshot> {
        // The next state event; keep-alive comments are skipped.
        loop {
            let frame = body.frame().await?.unwrap();
            let text = String::from_utf8(frame.data_ref()?.to_vec()).unwrap();
            if let Some(data) = text.lines().find_map(|line| line.strip_prefix("data: ")) {
                assert!(text.starts_with("event: state\n"), "an event that is not a state: {text}");
                return Some(serde_json::from_str(data).unwrap());
            }
        }
    };

    assert!(next_state().await.unwrap().roots.is_empty(), "the first event should be the state as it is");
    let root = f.h.root("Library books");
    let second = next_state().await.unwrap();
    assert_eq!((second.roots.len(), second.roots[0].id.as_str()), (1, root.as_str()));

    f.h.trunk.close();
    assert!(next_state().await.is_none(), "the event stream should end when the trunk closes");
}

/// A published private door answers the home network and Opry's own machine, and nobody else,
/// even with the right key.
#[tokio::test]
async fn the_private_door_answers_only_the_home_and_its_own_machine() {
    let home = opry::homenet::Policy { trusted: Vec::new(), home: opry::homenet::parse_prefixes("192.168.1.0/24").unwrap() };
    let door = opry::frontdoor::private_for_home(fixture().door, &home);
    let call = async |from: &str, path: &str, forwarded: bool| {
        let peer: std::net::SocketAddr = from.parse().unwrap();
        let mut request = Request::builder().uri(path).header(header::AUTHORIZATION, format!("Bearer {API_KEY}"));
        if forwarded {
            request = request.header("x-forwarded-for", "192.168.1.20");
        }
        let mut request = request.body(Body::empty()).unwrap();
        request.extensions_mut().insert(axum::extract::ConnectInfo(opry::net::Peer(peer)));
        door.clone().oneshot(request).await.unwrap().status()
    };
    for from in ["192.168.1.20:5000", "127.0.0.1:5000", "[::1]:5000"] {
        assert_eq!(call(from, "/v1/info", false).await, StatusCode::OK, "{from}");
        // The catalog door is reached, and this key does not open it.
        assert_eq!(call(from, "/apps/v1/connection", false).await, StatusCode::UNAUTHORIZED, "{from}");
    }
    for from in ["203.0.113.9:5000", "192.168.2.20:5000", "172.18.0.3:5000"] {
        assert_eq!(call(from, "/v1/info", false).await, StatusCode::NOT_FOUND, "{from}");
        assert_eq!(call(from, "/apps/v1/connection", false).await, StatusCode::NOT_FOUND, "{from}");
    }
    assert_eq!(call("192.168.1.20:5000", "/v1/info", true).await, StatusCode::NOT_FOUND, "a proxy nobody trusts");
}
