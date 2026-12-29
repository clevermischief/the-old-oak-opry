//! What each speaker is sent: the sound check, and a checked speaker's own stream.

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use opry::api::Door;
use opry::encode::Format;
use opry::frontdoor;
use opry::homenet::{self, Policy};
use opry::net::Peer;
use opry::store::Proof;
use opry::trunk::{Command, RootState};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{Harness, PUBLIC_URL, loud, sound};

const SPEAKER: &str = "192.168.1.20";
const SAID: &str = "player/1.0";
const CHECK: &str = "/s/test-check-key/check.mp3";
/// What a speaker's own stream leads with, and the quiet ahead of the check's first signal.
const LEAD: usize = 17_640;
const SETTLE: usize = 70_560;
const SIGNAL: usize = 211_680;
static MUSIC: &[u8] = include_bytes!("../../sound/check.pcm");

/// The front door as a caller at `peer` sees it.
pub(crate) fn door(h: &Harness, peer: &str) -> Router {
    let door = Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) };
    let peer: SocketAddr = format!("{peer}:5000").parse().unwrap();
    let home = Policy { trusted: Vec::new(), home: homenet::default_home() };
    frontdoor::router(h.trunk.clone(), home, door).layer(MockConnectInfo(Peer(peer)))
}

/// One request as a speaker that names itself `said`.
pub(crate) async fn ask(door: &Router, method: Method, path: &str, said: &str) -> Response {
    let request = Request::builder().method(method).uri(path).header(header::USER_AGENT, said);
    door.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}

/// One call from the sound check's page.
pub(crate) async fn call(door: &Router, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
    let response = door.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let raw = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

async fn page(door: &Router) -> Value {
    call(door, Method::GET, "/api/v1/soundcheck", Value::Null).await.1
}

pub(crate) fn kind(response: &Response) -> &str {
    response.headers()[header::CONTENT_TYPE].to_str().unwrap()
}

/// Reads a stream until it has given `n` bytes.
pub(crate) async fn read(body: &mut Body, n: usize) -> Vec<u8> {
    let mut heard = Vec::new();
    while heard.len() < n {
        heard.extend_from_slice(body.frame().await.expect("the stream ended").unwrap().data_ref().unwrap());
    }
    heard
}

/// A caller that stays on an address long enough to count as a speaker, then leaves.
pub(crate) async fn stays(door: &Router, path: &str, said: &str) {
    let body = ask(door, Method::GET, path, said).await.into_body();
    tokio::time::sleep(Duration::from_millis(3100)).await;
    gone(body).await;
}

/// Lets the door notice that a speaker has gone.
pub(crate) async fn gone(body: Body) {
    drop(body);
    tokio::time::sleep(Duration::from_millis(50)).await;
}

/// A speaker that has been seen at the check address and given a format by hand.
async fn chosen(h: &Harness, door: &Router, format: Format) {
    assert_eq!(ask(door, Method::HEAD, CHECK, SAID).await.status(), StatusCode::OK);
    let (status, _) = call(door, Method::PUT, &format!("/api/v1/speakers/{SPEAKER}"), json!({ "format": format })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h.trunk.format_for(SPEAKER.parse().unwrap(), SAID), format);
}

#[tokio::test(start_paused = true)]
async fn a_speaker_keeps_mp3_until_its_check_is_heard() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (door, address) = (door(&h, SPEAKER), format!("/s/{key}"));

    let looked = ask(&door, Method::HEAD, CHECK, SAID).await;
    assert_eq!((looked.status(), kind(&looked)), (StatusCode::OK, "audio/flac"));
    assert!(looked.headers().get(header::CONTENT_LENGTH).is_none(), "HEAD must not give a length");
    assert_eq!(h.encoders_started.load(Ordering::Relaxed), 0, "a HEAD started an encoder");

    let playing = ask(&door, Method::GET, CHECK, SAID).await;
    assert_eq!((playing.status(), kind(&playing)), (StatusCode::OK, "audio/flac"));
    let mut body = playing.into_body();
    let heard = read(&mut body, LEAD + SETTLE + SIGNAL / 3).await;
    assert!(!loud(&heard[..LEAD + SETTLE]) && loud(&heard[LEAD + SETTLE..]), "the check does not open with quiet and then its signal");

    let view = page(&door).await;
    assert_eq!(view["address"], format!("{PUBLIC_URL}{CHECK}"));
    assert_eq!(view["formats"][0], json!({ "id": "flac", "name": "Lossless (FLAC)", "tones": [1050, 1650] }));
    assert_eq!(view["checks"][0], json!({ "addr": SPEAKER, "format": "flac", "step": 1, "of": 4, "stage": "playing", "connected": true }));
    assert_eq!(view["speakers"], json!([]));
    // Staying is not being heard: nothing is kept, and the speaker still gets what every speaker plays.
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, SAID).await), "audio/mpeg");
    assert!(h.saved().speakers.iter().all(|s| s.format.is_none()));

    // A phone hears only the step that is playing.
    assert_eq!(call(&door, Method::POST, "/api/v1/soundcheck/heard", json!({ "format": "wav" })).await.0, StatusCode::CONFLICT);
    let (status, view) = call(&door, Method::POST, "/api/v1/soundcheck/heard", json!({ "format": "flac" })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&view["checks"][0]["stage"], &view["speakers"][0]["format"], &view["speakers"][0]["proof"]),
        (&json!("passed"), &json!("flac"), &json!("heard"))
    );
    let kept = h.saved().speakers;
    let format = kept[0].format.unwrap();
    assert_eq!(
        (kept.len(), kept[0].addr.as_str(), format.format, format.proof, kept[0].said.as_slice()),
        (1, SPEAKER, Format::Flac, Proof::Heard, [SAID.to_owned()].as_slice())
    );

    // The format follows the speaker's address and how it named itself, on HEAD and GET alike.
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, SAID).await), "audio/flac");
    assert_eq!(kind(&ask(&door, Method::GET, &address, SAID).await), "audio/flac");
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, "another device").await), "audio/mpeg");
    assert_eq!(kind(&ask(&self::door(&h, "192.168.1.21"), Method::HEAD, &address, SAID).await), "audio/mpeg");
    // And it outlasts a restart.
    let again = Harness::from_state(h.saved());
    assert_eq!(again.trunk.format_for(SPEAKER.parse().unwrap(), SAID), Format::Flac);
    assert_eq!(again.trunk.format_for(SPEAKER.parse().unwrap(), "another device"), Format::Mp3);
}

#[tokio::test(start_paused = true)]
async fn the_check_steps_down_when_a_speaker_keeps_leaving_early() {
    let h = Harness::new();
    let door = door(&h, SPEAKER);
    let stage = |view: &Value| (view["checks"][0]["format"].clone(), view["checks"][0]["stage"].clone());

    // One early leave may be a speaker looking before it plays: the step is tried again.
    gone(ask(&door, Method::GET, CHECK, SAID).await.into_body()).await;
    assert_eq!(stage(&page(&door).await), (json!("flac"), json!("left_early")));
    let second = ask(&door, Method::GET, CHECK, SAID).await;
    assert_eq!(kind(&second), "audio/flac");
    gone(second.into_body()).await;
    assert_eq!(stage(&page(&door).await), (json!("wav"), json!("waiting")));
    assert_eq!(kind(&ask(&door, Method::HEAD, CHECK, SAID).await), "audio/wav");

    // A speaker that was stopped after a while did not refuse: only a person can say.
    let third = ask(&door, Method::GET, CHECK, SAID).await;
    assert_eq!(kind(&third), "audio/wav");
    h.clock.add(Duration::from_secs(9));
    gone(third.into_body()).await;
    assert_eq!(stage(&page(&door).await), (json!("wav"), json!("unanswered")));
    let answer = format!("/api/v1/soundcheck/speakers/{SPEAKER}/answer");
    let (status, view) = call(&door, Method::POST, &answer, json!({ "heard": false })).await;
    assert_eq!((status, stage(&view)), (StatusCode::OK, (json!("mp3_high"), json!("waiting"))));
    assert_eq!(call(&door, Method::POST, &answer, json!({ "heard": true })).await.0, StatusCode::CONFLICT, "a step nobody played was kept");

    let fourth = ask(&door, Method::GET, CHECK, SAID).await;
    assert_eq!(kind(&fourth), "audio/mpeg");
    let (status, view) = call(&door, Method::POST, &answer, json!({ "heard": true })).await;
    assert_eq!((status, &view["speakers"][0]["format"], &view["speakers"][0]["proof"]), (StatusCode::OK, &json!("mp3_high"), &json!("told")));
    drop(fourth);

    let speaker = format!("/api/v1/speakers/{SPEAKER}");
    let (status, view) = call(&door, Method::DELETE, &speaker, Value::Null).await;
    assert_eq!((status, &view["speakers"], &page(&door).await["checks"]), (StatusCode::OK, &json!([]), &json!([])));
    assert!(h.saved().speakers.is_empty());
    assert_eq!(call(&door, Method::DELETE, &speaker, Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&door, Method::DELETE, "/api/v1/speakers/kitchen", Value::Null).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(start_paused = true)]
async fn the_check_plays_the_whole_excerpt_and_then_waits_for_an_answer() {
    let h = Harness::new();
    let door = door(&h, SPEAKER);
    let mut body = ask(&door, Method::GET, CHECK, SAID).await.into_body();
    // No voice is ready in a test, so the excerpt follows the first signal directly.
    let before = LEAD + SETTLE + SIGNAL;
    let heard = read(&mut body, before + MUSIC.len() + SIGNAL + 3528).await;
    assert!(heard[before..before + MUSIC.len()] == *MUSIC, "the excerpt did not come through sample for sample");
    assert!(loud(&heard[before + MUSIC.len()..before + MUSIC.len() + SIGNAL / 3]), "the signal does not sound again after the excerpt");
    // The trunk's clock has not moved, yet this is not leaving early: the excerpt went out whole.
    gone(body).await;
    assert_eq!(page(&door).await["checks"][0]["stage"], "unanswered");
}

#[tokio::test(start_paused = true)]
async fn a_checked_speaker_gets_the_roots_samples_in_a_stream_of_its_own() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, token) = h.connect(&root, RootState::Paused);
    let (door, address) = (door(&h, SPEAKER), format!("/s/{key}"));
    chosen(&h, &door, Format::Wav).await;

    let response = ask(&door, Method::GET, &address, SAID).await;
    assert_eq!((response.status(), kind(&response)), (StatusCode::OK, "audio/wav"));
    assert!(response.headers().get(header::CONTENT_LENGTH).is_none(), "a stream has no length");
    assert_eq!(h.encoders_started.load(Ordering::Relaxed), 1, "the speaker's own encoder, and no shared one");
    let mut body = response.into_body();
    assert!(!loud(&read(&mut body, LEAD + 35_280).await), "a paused root's stream is not silence");
    assert!(h.trunk.snapshot().roots[0].branches[0].listener && ctl.sent().is_empty());

    // The rules treat it as any other listener: it starts the root once it has stayed.
    h.tick_after(Duration::from_secs(3));
    assert_eq!(ctl.sent(), [Command::Play]);
    h.report(&root, token, RootState::Playing);
    let sink = h.trunk.sound_sink(&root).unwrap();
    let feeding = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        loop {
            tick.tick().await;
            sink.feed(&sound(3528));
        }
    });
    let heard = read(&mut body, 176_400).await;
    let frames = heard.as_chunks::<4>().0;
    let exact = frames.iter().filter(|frame| **frame == [0x11, 0x22, 0x33, 0x44]).count();
    assert!(exact > 20_000, "only {exact} of {} frames are the root's own", frames.len());
    assert!(frames.iter().all(|frame| *frame == [0x11, 0x22, 0x33, 0x44] || *frame == [0; 4]), "the stream holds something the root never sent");

    // A speaker nobody checked shares the usual stream on the same address.
    let other = self::door(&h, "192.168.1.21");
    let usual = ask(&other, Method::GET, &address, SAID).await;
    assert_eq!(kind(&usual), "audio/mpeg");
    assert_eq!(h.encoders_started.load(Ordering::Relaxed), 2);
    let mut usual = usual.into_body();
    assert!(loud(&read(&mut usual, 35_280).await));
    let draining = tokio::spawn(async move { while usual.frame().await.is_some() {} });
    // The shared stream is not also queued for the speaker that has its own. Were it, that queue
    // would fill while the speaker is slow to read, and the speaker would be let go.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(loud(&read(&mut body, 352_800).await));
    assert_eq!(h.trunk.activity().now.len(), 2);
    gone(body).await;
    assert!(h.trunk.snapshot().roots[0].branches[0].listener, "the other speaker was let go with it");
    assert_eq!(h.trunk.activity().now.len(), 1);
    draining.abort();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!h.trunk.snapshot().roots[0].branches[0].listener);
    feeding.abort();
}

#[tokio::test(start_paused = true)]
async fn a_speaker_that_keeps_leaving_at_once_goes_back_to_mp3() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (door, address) = (door(&h, SPEAKER), format!("/s/{key}"));
    chosen(&h, &door, Format::Flac).await;

    for _ in 0..3 {
        gone(ask(&door, Method::GET, &address, SAID).await.into_body()).await;
    }
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, SAID).await), "audio/flac", "three short stays were enough");
    gone(ask(&door, Method::GET, &address, SAID).await.into_body()).await;
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, SAID).await), "audio/mpeg");
    h.tick_after(Duration::from_secs(1));
    assert!(h.saved().speakers[0].format.unwrap().lapsed.is_some(), "the lapse was not saved");
    assert!(page(&door).await["speakers"][0]["lapsed"].is_string());
    // A parent choosing again puts it back.
    chosen(&h, &door, Format::Flac).await;
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, SAID).await), "audio/flac");
}
