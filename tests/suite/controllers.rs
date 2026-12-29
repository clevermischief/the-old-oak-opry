//! Speaker controllers, against a stand-in controller on a real local connection.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt;
use opry::api::{self, Door};
use opry::controllers::Added;
use opry::trunk::{BranchView, ControllerView, Snapshot};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL};

const CONTROLLER_KEY: &str = "issued-by-the-controller";

/// What the stand-in controller was asked, and what it answers.
#[derive(Default)]
struct Seen {
    calls: Vec<(String, String, String, Value)>, // method, path, authorization, body
    stream_url: Option<String>,
    play_refusal: Option<(StatusCode, &'static str)>,
}

struct Fixture {
    h: Harness,
    door: Router,
    seen: Arc<Mutex<Seen>>,
    base: String,
}

async fn fixture() -> Fixture {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let controller = Router::new().fallback(stand_in).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, controller).await });
    let h = Harness::new();
    let door = api::router(Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) });
    Fixture { h, door, seen, base }
}

/// Answers the speaker-controller contract, as a controller would.
async fn stand_in(State(seen): State<Arc<Mutex<Seen>>>, request: Request) -> Response {
    let (method, path) = (request.method().to_string(), request.uri().path().to_owned());
    let auth = request.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let raw = request.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let mut seen = seen.lock().unwrap();
    seen.calls.push((method.clone(), path.clone(), auth.clone(), body));
    if auth != format!("Bearer {CONTROLLER_KEY}") {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({"error": "unauthorized"}))).into_response();
    }
    match (method.as_str(), path.as_str()) {
        ("GET", "/api/v1/speakers") => {
            let playing = if seen.stream_url.is_some() { "stream" } else { "idle" };
            axum::Json(json!({"speakers": [
                {"id": "bedroom 1", "name": "Bedroom", "online": true, "playing": playing, "stream_url": seen.stream_url},
                {"id": "kitchen", "name": "Kitchen", "online": false, "playing": "idle", "stream_url": null},
            ]}))
            .into_response()
        }
        ("POST", "/api/v1/speakers/bedroom%201/play") => match seen.play_refusal {
            Some((status, word)) => (status, axum::Json(json!({"error": word}))).into_response(),
            None => axum::Json(json!({"result": "sent"})).into_response(),
        },
        ("POST", "/api/v1/speakers/bedroom%201/stop") => axum::Json(json!({"result": "sent"})).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

impl Fixture {
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Bytes) {
        let mut request = Request::builder().method(method).uri(path).header(header::AUTHORIZATION, format!("Bearer {API_KEY}"));
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let response = self.door.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        (status, response.into_body().collect().await.unwrap().to_bytes())
    }

    async fn json<T: serde::de::DeserializeOwned>(&self, method: Method, path: &str, body: Option<Value>, want: StatusCode) -> T {
        let (status, raw) = self.send(method, path, body).await;
        assert_eq!(status, want, "{}", String::from_utf8_lossy(&raw));
        serde_json::from_slice(&raw).unwrap()
    }

    async fn add_controller(&self) -> ControllerView {
        let body = json!({"name": "Players", "base": format!("{}/", self.base), "key": CONTROLLER_KEY});
        self.json::<Added>(Method::POST, "/v1/controllers", Some(body), StatusCode::CREATED).await.controller
    }

    /// A branch with the Bedroom speaker picked for it.
    async fn picked(&self) -> BranchView {
        let controller = self.add_controller().await;
        let root = self.h.root("Library books");
        let (branch, _) = self.h.branch(&root);
        let pick = json!({"controller": controller.id, "id": "bedroom 1", "name": "Bedroom"});
        self.json(Method::PUT, &format!("/v1/branches/{branch}/speaker"), Some(pick), StatusCode::OK).await
    }

    fn calls(&self) -> Vec<(String, String, String, Value)> {
        self.seen.lock().unwrap().calls.clone()
    }
}

#[tokio::test]
async fn a_controller_is_added_only_once_it_answers_and_its_key_never_comes_back() {
    let f = fixture().await;
    let wrong = json!({"name": "Players", "base": f.base, "key": "not-the-key"});
    let (status, raw) = f.send(Method::POST, "/v1/controllers", Some(wrong)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{}", String::from_utf8_lossy(&raw));
    assert!(f.h.trunk.controllers().is_empty(), "a controller that refused the key was kept");

    let body = json!({"name": "Players", "base": f.base, "key": CONTROLLER_KEY});
    let added: Added = f.json(Method::POST, "/v1/controllers", Some(body), StatusCode::CREATED).await;
    assert_eq!(added.speakers.iter().map(|s| (s.name.as_str(), s.online, s.ours)).collect::<Vec<_>>(), [("Bedroom", true, false), ("Kitchen", false, false)]);
    assert_eq!(f.h.saved().controllers[0].key.reveal(), CONTROLLER_KEY, "the key was not saved");

    for path in ["/v1/controllers", "/v1/roots", &format!("/v1/controllers/{}/speakers", added.controller.id)] {
        let (status, raw) = f.send(Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!String::from_utf8_lossy(&raw).contains(CONTROLLER_KEY), "{path} gave the controller's key away");
    }
    let snapshot: Snapshot = f.json(Method::GET, "/v1/roots", None, StatusCode::OK).await;
    assert_eq!(snapshot.controllers, [added.controller]);
}

#[tokio::test]
async fn play_sends_the_address_to_the_picked_speaker_with_the_controllers_key() {
    let f = fixture().await;
    let branch = f.picked().await;
    assert_eq!(branch.speaker.as_ref().map(|s| s.name.as_str()), Some("Bedroom"));

    let (status, _) = f.send(Method::POST, &format!("/v1/branches/{}/speaker/play", branch.id), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let last = f.calls().pop().unwrap();
    assert_eq!((last.0.as_str(), last.1.as_str(), last.2.as_str()), ("POST", "/api/v1/speakers/bedroom%201/play", "Bearer issued-by-the-controller"));
    assert_eq!(last.3, json!({"stream_url": branch.address}));
}

#[tokio::test]
async fn a_refusal_reaches_the_parent_in_plain_words() {
    let f = fixture().await;
    let branch = f.picked().await;
    let play = format!("/v1/branches/{}/speaker/play", branch.id);
    f.seen.lock().unwrap().play_refusal = Some((StatusCode::CONFLICT, "offline"));
    let problem: Value = f.json(Method::POST, &play, None, StatusCode::CONFLICT).await;
    assert_eq!(problem["error"], "the speaker is asleep or offline");

    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gone = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let body = json!({"name": "Away", "base": gone, "key": CONTROLLER_KEY});
    let problem: Value = f.json(Method::POST, "/v1/controllers", Some(body), StatusCode::BAD_GATEWAY).await;
    assert_eq!(problem["error"], "the speaker controller did not answer");
    let words = problem.to_string();
    assert!(!words.contains(CONTROLLER_KEY) && !words.contains(&branch.address), "an error carried a secret: {words}");
}

#[tokio::test]
async fn stop_leaves_a_speaker_alone_unless_it_plays_opry() {
    let f = fixture().await;
    let branch = f.picked().await;
    let stop = format!("/v1/branches/{}/speaker/stop", branch.id);
    f.seen.lock().unwrap().stream_url = Some("http://elsewhere.test/radio".to_owned());
    let (status, _) = f.send(Method::POST, &stop, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!f.calls().iter().any(|c| c.1.ends_with("/stop")), "a speaker playing something else was stopped");

    f.seen.lock().unwrap().stream_url = Some(format!("{}/1.mp3", branch.address));
    let (status, _) = f.send(Method::POST, &stop, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(f.calls().last().is_some_and(|c| c.1 == "/api/v1/speakers/bedroom%201/stop"), "the speaker was not stopped");
}

#[tokio::test]
async fn removing_a_controller_clears_its_speakers_and_bad_input_is_refused_without_a_call() {
    let f = fixture().await;
    let branch = f.picked().await;
    let calls = f.calls().len();
    for (name, path, body) in [
        ("an https address", "/v1/controllers", json!({"name": "x", "base": "https://players.home/api", "key": "k"})),
        ("no key", "/v1/controllers", json!({"name": "x", "base": f.base, "key": " "})),
        ("an unknown field", "/v1/controllers", json!({"name": "x", "base": f.base, "key": "k", "push": true})),
    ] {
        let (status, _) = f.send(Method::POST, path, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");
    }
    let unknown = json!({"controller": "cnobody", "id": "x", "name": "x"});
    assert_eq!(f.send(Method::PUT, &format!("/v1/branches/{}/speaker", branch.id), Some(unknown)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(f.calls().len(), calls, "bad input reached the controller");

    let controller = f.h.trunk.controllers()[0].id.clone();
    assert_eq!(f.send(Method::DELETE, &format!("/v1/controllers/{controller}"), None).await.0, StatusCode::NO_CONTENT);
    assert!(f.h.saved().controllers.is_empty() && f.h.saved().branches[0].speaker.is_none(), "the controller or its pick stayed");
    assert_eq!(f.send(Method::POST, &format!("/v1/branches/{}/speaker/play", branch.id), None).await.0, StatusCode::CONFLICT);
}
