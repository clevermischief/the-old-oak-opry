//! The door speakers use.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use opry::homenet::{self, Policy};
use opry::net::Peer;
use opry::streamdoor;
use opry::trunk::RootState;
use tower::ServiceExt;

use crate::common::{Harness, Recorder, loud};

struct Fixture {
    h: Harness,
    door: Router,
    path: String,
    ctl: Recorder,
}

/// A door that sees every caller as coming from `peer`.
fn fixture(policy: Policy, peer: &str) -> Fixture {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Paused);
    let peer: SocketAddr = format!("{peer}:5000").parse().unwrap();
    let door = streamdoor::router(h.trunk.clone(), policy).layer(MockConnectInfo(Peer(peer)));
    Fixture { h, door, path: format!("/s/{key}"), ctl }
}

fn home() -> Policy {
    Policy { trusted: Vec::new(), home: homenet::default_home() }
}

impl Fixture {
    async fn ask(&self, method: Method, path: &str, forwarded_for: Option<&str>) -> Response {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(value) = forwarded_for {
            request = request.header("x-forwarded-for", value);
        }
        self.door.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
    }

    fn listening(&self) -> bool {
        self.h.trunk.snapshot().roots[0].branches[0].listener
    }
}

#[tokio::test(start_paused = true)]
async fn head_answers_and_starts_nothing() {
    let f = fixture(home(), "192.168.1.20");

    let response = f.ask(Method::HEAD, &f.path, None).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/mpeg");
    // A speaker reads a length of 0 as an empty stream and never asks for it.
    assert!(response.headers().get(header::CONTENT_LENGTH).is_none(), "HEAD must not give a length: {:?}", response.headers());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!f.listening() && f.ctl.sent().is_empty(), "a HEAD started something");
}

#[tokio::test(start_paused = true)]
async fn get_streams_at_once_and_never_starts_the_root() {
    let f = fixture(home(), "192.168.1.20");

    let response = f.ask(Method::GET, &f.path, None).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert!(response.headers().get(header::CONTENT_LENGTH).is_none(), "a stream has no length");
    let mut body = response.into_body();
    let mut heard = Vec::new();
    while heard.len() < 8192 {
        heard.extend_from_slice(body.frame().await.unwrap().unwrap().data_ref().unwrap());
    }
    assert!(!loud(&heard), "a paused root's stream is not silence");
    assert!(f.listening(), "the trunk does not show the listener");
    assert!(f.ctl.sent().is_empty(), "a GET sent {:?} to the root", f.ctl.sent());

    drop(body); // the speaker goes away
    assert!(!f.listening(), "the listener stayed after the speaker left");
}

#[tokio::test(start_paused = true)]
async fn wrong_addresses_all_look_the_same() {
    let f = fixture(home(), "192.168.1.20");
    let base = f.path.clone();
    for (name, path) in [
        ("a wrong key", "/s/notthekey".to_owned()),
        ("a wrong key, long form", "/s/not-the-key/1.mp3".to_owned()),
        ("a wrong chapter", format!("{base}/2.mp3")),
        ("a wrong name", format!("{base}/1.ogg")),
        ("a short key with more after it", format!("{base}/extra")),
        ("another path", "/v1/roots".to_owned()),
    ] {
        assert_eq!(f.ask(Method::GET, &path, None).await.status(), StatusCode::NOT_FOUND, "{name}");
    }
    assert_eq!(f.ask(Method::POST, &f.path, None).await.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(!f.listening(), "a refused request left a listener");
}

#[tokio::test(start_paused = true)]
async fn callers_from_outside_the_home_get_nothing() {
    let lan = homenet::parse_prefixes("192.168.0.0/16").unwrap();
    let proxy = homenet::parse_prefixes("172.18.0.2").unwrap();

    // The caller's own address is not a home address.
    let f = fixture(Policy { trusted: Vec::new(), home: lan.clone() }, "203.0.113.9");
    for method in [Method::GET, Method::HEAD] {
        assert_eq!(f.ask(method, &f.path, None).await.status(), StatusCode::NOT_FOUND);
    }
    assert!(!f.listening() && f.ctl.sent().is_empty(), "a refused caller started something");

    // The proxy reports an address from the internet, then one from home.
    let f = fixture(Policy { trusted: proxy, home: lan }, "172.18.0.2");
    assert_eq!(f.ask(Method::GET, &f.path, Some("203.0.113.9")).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(f.ask(Method::HEAD, &f.path, Some("192.168.1.20")).await.status(), StatusCode::OK);

    // A proxy nobody vouched for.
    let f = fixture(home(), "192.168.1.9");
    assert_eq!(f.ask(Method::GET, &f.path, Some("192.168.1.20")).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test(start_paused = true)]
async fn an_old_long_address_keeps_working_in_both_forms() {
    let h = Harness::new();
    let root = h.root("Library books");
    let mut state = h.saved();
    state.branches.push(opry::store::Branch {
        id: "bold".into(),
        root_id: root.clone(),
        label: "an older preset".into(),
        key: opry::secret::Key::from_value("JDRsP8siibmQ657HptjnNuePxLWsGGIb9GuZKBe3Apw"),
        created_at: opry::stamp::Stamp(0),
        speaker: None,
        book: None,
    });
    let again = Harness::from_state(state);
    let peer: SocketAddr = "192.168.1.20:5000".parse().unwrap();
    let door = streamdoor::router(again.trunk.clone(), home()).layer(MockConnectInfo(Peer(peer)));
    for path in ["/s/JDRsP8siibmQ657HptjnNuePxLWsGGIb9GuZKBe3Apw/1.mp3", "/s/JDRsP8siibmQ657HptjnNuePxLWsGGIb9GuZKBe3Apw"] {
        let request = Request::builder().method(Method::HEAD).uri(path).body(Body::empty()).unwrap();
        assert_eq!(door.clone().oneshot(request).await.unwrap().status(), StatusCode::OK, "{path}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_caller_that_keeps_guessing_is_turned_away_even_with_the_right_key() {
    let f = fixture(home(), "192.168.1.20");
    for n in 0..20 {
        assert_eq!(f.ask(Method::HEAD, &format!("/s/guess{n:03}"), None).await.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(f.ask(Method::HEAD, &f.path, None).await.status(), StatusCode::NOT_FOUND, "the guesser still got through");
}
