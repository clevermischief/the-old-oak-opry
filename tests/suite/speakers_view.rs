//! The speakers Opry has seen and what is playing now: names, the "Is this still ...?"
//! question, what each speaker is sent and why, how fast it reads, and ending its stream.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};

use crate::common::{Harness, loud, sound};
use crate::formats::{ask, call, door, gone, kind, read, stays};
use opry::trunk::RootState;

const SPEAKER: &str = "192.168.1.20";
const SAID: &str = "player/1.0";
const SECOND: Duration = Duration::from_secs(1);

async fn activity(door: &axum::Router) -> Value {
    call(door, Method::GET, "/api/v1/activity", Value::Null).await.1
}

async fn speakers(door: &axum::Router) -> Value {
    call(door, Method::GET, "/api/v1/speakers", Value::Null).await.1
}

fn name(door: &axum::Router, addr: &str, name: &str) -> impl Future<Output = (StatusCode, Value)> {
    let path = format!("/api/v1/speakers/{addr}");
    let body = json!({ "name": name });
    let door = door.clone();
    async move { call(&door, Method::PUT, &path, body).await }
}

#[tokio::test(start_paused = true)]
async fn shorter_browser_delay_is_a_reversible_setting_for_a_speakers_saved_format() {
    let h = Harness::new();
    let root = h.root("Tone");
    let (_, key) = h.branch(&root);
    let door = door(&h, SPEAKER);
    stays(&door, &format!("/s/{key}"), SAID).await;
    let speaker = format!("/api/v1/speakers/{SPEAKER}");
    let delay = format!("{speaker}/browser-delay");
    assert_eq!(call(&door, Method::PUT, &speaker, json!({"format": "wav"})).await.0, StatusCode::OK);
    assert!(speakers(&door).await["speakers"][0]["format"].get("short_browser_delay").is_none());
    let (status, page) = call(&door, Method::PUT, &delay, json!({"shorten": true})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["speakers"][0]["format"]["short_browser_delay"], true);
    let mut saved = serde_json::to_value(h.saved()).unwrap();
    assert_eq!(saved["speakers"][0]["format"]["short_browser_delay"], true);
    // Load the WAV-only spelling from the earlier desk build.
    let choice = saved["speakers"][0]["format"].as_object_mut().unwrap();
    let before = choice.remove("short_browser_delay").unwrap();
    choice.insert("short_wav".into(), before);
    let restored = Harness::from_state(serde_json::from_value(saved).unwrap());
    assert!(restored.trunk.speakers()[0].format.unwrap().short_browser_delay);
    let (status, page) = call(&door, Method::PUT, &delay, json!({"shorten": false})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page["speakers"][0]["format"].get("short_browser_delay").is_none());
    call(&door, Method::PUT, &speaker, json!({"format": "mp3_high"})).await;
    let (status, page) = call(&door, Method::PUT, &delay, json!({"shorten": true})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["speakers"][0]["format"]["short_browser_delay"], true);
    assert_eq!(kind(&ask(&door, Method::HEAD, &format!("/s/{key}"), SAID).await), "audio/mpeg");
    call(&door, Method::PUT, &speaker, json!({"format": "mp3"})).await;
    assert_ne!(call(&door, Method::PUT, &delay, json!({"shorten": true})).await.0, StatusCode::OK);
    call(&door, Method::PUT, &speaker, json!({"format": "flac"})).await;
    assert_ne!(call(&door, Method::PUT, &delay, json!({"shorten": true})).await.0, StatusCode::OK);
}

/// Feeds a root sound for as long as the test runs.
fn feed(h: &Harness, root: &str) -> tokio::task::JoinHandle<()> {
    let sink = h.trunk.sound_sink(root).unwrap();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        loop {
            tick.tick().await;
            sink.feed(&sound(3528));
        }
    })
}

#[tokio::test(start_paused = true)]
async fn a_speaker_is_named_and_its_name_goes_with_what_it_plays_and_its_visits() {
    let h = Harness::new();
    let root = h.root("Test tone");
    let (_, key) = h.branch(&root);
    let (_, token) = h.connect(&root, RootState::Paused);
    let (door, address) = (door(&h, SPEAKER), format!("/s/{key}"));

    // A caller that only looked, or hung up at once, is no speaker: a check leaves nothing behind.
    assert_eq!(ask(&door, Method::HEAD, &address, SAID).await.status(), StatusCode::OK);
    let mut glance = ask(&door, Method::GET, &address, SAID).await.into_body();
    read(&mut glance, 3528).await;
    gone(glance).await;
    tokio::time::sleep(4 * SECOND).await;
    assert_eq!(speakers(&door).await["speakers"], json!([]), "a check was listed as a speaker");
    // One that stayed is listed, ready to be named.
    stays(&door, &address, SAID).await;
    let list = speakers(&door).await;
    assert_eq!((&list["speakers"][0]["addr"], &list["speakers"][0]["said"], list["speakers"][0].get("name")), (&json!(SPEAKER), &json!([SAID]), None));
    assert_eq!(list["formats"].as_array().map(Vec::len), Some(4));
    assert_eq!(name(&door, "192.168.1.99", "Den").await.0, StatusCode::NOT_FOUND, "a speaker Opry never saw was named");
    let (status, list) = name(&door, SPEAKER, "  Kitchen   speaker ").await;
    assert_eq!((status, &list["speakers"][0]["name"]), (StatusCode::OK, &json!("Kitchen speaker")));
    assert_eq!(name(&door, SPEAKER, &"n".repeat(41)).await.0, StatusCode::BAD_REQUEST);

    let mut body = ask(&door, Method::GET, &address, SAID).await.into_body();
    read(&mut body, 3528).await;
    let now = activity(&door).await;
    let source = &now["playing"][0];
    assert_eq!(
        (&source["kind"], &source["name"], &source["state"], &source["sound"]),
        (&json!("tone"), &json!("Test tone"), &json!("paused"), &json!({"rate": 44100, "bits": 16, "channels": 2}))
    );
    let speaker = &source["speakers"][0];
    assert_eq!(
        (&speaker["name"], &speaker["from"], &speaker["taking"], &speaker["format"]),
        (&json!("Kitchen speaker"), &json!(SPEAKER), &json!("waiting"), &json!("mp3"))
    );
    assert!(speaker["listener"].is_u64() && speaker.get("fallback").is_none());
    assert_eq!(now["now"][0]["speaker"], "Kitchen speaker");

    h.tick_after(3 * SECOND);
    h.report(&root, token, RootState::Playing);
    assert_eq!(activity(&door).await["playing"][0]["speakers"][0]["taking"], "playing");
    // Renamed while it listens: the page shows the new name at once.
    name(&door, SPEAKER, "Kitchen").await;
    assert_eq!(activity(&door).await["playing"][0]["speakers"][0]["name"], "Kitchen");
    gone(body).await;
    h.tick_after(SECOND);
    let past = &activity(&door).await["past"][0];
    assert_eq!((&past["speaker"], &past["from"]), (&json!("Kitchen"), &json!(SPEAKER)), "the visit did not keep the speaker's name");
    // Renaming later does not rewrite what was kept.
    name(&door, SPEAKER, "Den").await;
    assert_eq!(activity(&door).await["past"][0]["speaker"], "Kitchen");
    // The name outlasts a restart, and another speaker may not take it.
    let again = Harness::from_state(h.saved());
    assert_eq!(again.trunk.speakers()[0].name, "Den");
    ask(&door, Method::HEAD, &address, SAID).await;
    stays(&self::door(&h, "192.168.1.21"), &address, "other").await;
    assert_eq!(name(&door, "192.168.1.21", "den").await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(start_paused = true)]
async fn a_new_self_name_at_a_named_address_is_asked_about_before_it_gets_the_name_or_format() {
    let h = Harness::new();
    let root = h.root("Test tone");
    let (_, key) = h.branch(&root);
    let (door, address) = (door(&h, SPEAKER), format!("/s/{key}"));
    stays(&door, &address, SAID).await;
    let (status, _) = call(&door, Method::PUT, &format!("/api/v1/speakers/{SPEAKER}"), json!({ "name": "Kitchen", "format": "flac" })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, SAID).await), "audio/flac");

    // The same address, named another way: a stranger until a parent says.
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, "player/2.0").await), "audio/mpeg");
    assert!(speakers(&door).await["speakers"][0].get("asking").is_none(), "a look alone raised the question");
    stays(&door, &address, "player/2.0").await;
    assert_eq!(speakers(&door).await["speakers"][0]["asking"], "player/2.0");
    let body = ask(&door, Method::GET, &address, "player/2.0").await.into_body();
    let speaker = &activity(&door).await["playing"][0]["speakers"][0];
    assert_eq!((speaker.get("name"), &speaker["asking"], &speaker["format"], &speaker["fallback"]), (None, &json!(true), &json!("mp3"), &json!("unconfirmed")));
    drop(body);

    let same = format!("/api/v1/speakers/{SPEAKER}/same");
    let (status, list) = call(&door, Method::POST, &same, json!({ "same": true })).await;
    assert_eq!((status, list["speakers"][0].get("asking"), &list["speakers"][0]["said"]), (StatusCode::OK, None, &json!([SAID, "player/2.0"])));
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, "player/2.0").await), "audio/flac");
    assert_eq!(call(&door, Method::POST, &same, json!({ "same": true })).await.0, StatusCode::CONFLICT, "answered a question nobody asked");

    // "No": the address is another device now. The old speaker's name and format go with it.
    stays(&door, &address, "tablet/9").await;
    let (_, list) = call(&door, Method::POST, &same, json!({ "same": false })).await;
    let entry = &list["speakers"][0];
    assert_eq!((entry.get("name"), entry.get("format"), &entry["said"]), (None, None, &json!(["tablet/9"])));
    assert_eq!(kind(&ask(&door, Method::HEAD, &address, SAID).await), "audio/mpeg");
}

#[tokio::test(start_paused = true)]
async fn the_view_shows_what_each_speaker_is_sent_and_how_fast_it_reads_and_can_end_a_stream() {
    // Loopback skips reverse DNS while both readers are idle during the Activity request.
    // With paused time, resolver timeouts can otherwise fill the shared listener's queue.
    let (kitchen_ip, den_ip) = ("127.0.0.20", "127.0.0.21");
    let h = Harness::new();
    let root = h.root("Test tone");
    let (_, key) = h.branch(&root);
    let (_, token) = h.connect(&root, RootState::Playing);
    let (kitchen, den, address) = (door(&h, kitchen_ip), door(&h, den_ip), format!("/s/{key}"));
    stays(&kitchen, &address, SAID).await;
    call(&kitchen, Method::PUT, &format!("/api/v1/speakers/{kitchen_ip}"), json!({ "format": "wav" })).await;
    let feeding = feed(&h, &root);

    let (mut own, mut usual) = (ask(&kitchen, Method::GET, &address, SAID).await.into_body(), ask(&den, Method::GET, &address, SAID).await.into_body());
    h.tick_after(3 * SECOND);
    h.report(&root, token, RootState::Playing);
    let (a, b) = tokio::join!(read(&mut own, 2 * 176_400), read(&mut usual, 2 * 176_400));
    assert!(loud(&a) && loud(&b));
    h.tick_after(2 * SECOND);
    let speakers = activity(&kitchen).await["playing"][0]["speakers"].clone();
    let by = |from: &str| speakers.as_array().unwrap().iter().find(|s| s["from"] == from).cloned().unwrap();
    let (wav, mp3) = (by(kitchen_ip), by(den_ip));
    assert_eq!((&wav["format"], &mp3["format"]), (&json!("wav"), &json!("mp3")));
    // Both read two seconds' worth in the two seconds measured: the test encoder passes raw sound.
    for speaker in [&wav, &mp3] {
        let kbps = speaker["kbps"].as_u64().unwrap();
        assert!((1300..1700).contains(&kbps), "{} read at {kbps} kbit/s", speaker["from"]);
    }

    // A parent ends one speaker's stream; the other plays on.
    let id = wav["listener"].as_u64().unwrap();
    let ended = call(&kitchen, Method::POST, &format!("/api/v1/listeners/{id}/disconnect"), Value::Null).await;
    assert_eq!(ended.0, StatusCode::NO_CONTENT);
    // What was already on its way may still arrive, then the stream ends. A stream that goes on
    // is caught after four seconds' worth rather than read for ever.
    let mut left = 0;
    while left < 4 * 176_400 {
        let Ok(Some(Ok(frame))) = tokio::time::timeout(5 * SECOND, own.frame()).await else { break };
        left += frame.data_ref().map_or(0, |d| d.len());
    }
    assert!(left < 4 * 176_400, "the stream went on after it was ended: {left} bytes");
    assert_eq!(activity(&kitchen).await["playing"][0]["speakers"].as_array().map(Vec::len), Some(1));
    assert!(loud(&read(&mut usual, 176_400).await), "the other speaker was cut off");
    assert_eq!(call(&kitchen, Method::POST, &format!("/api/v1/listeners/{id}/disconnect"), Value::Null).await.0, StatusCode::NOT_FOUND);
    feeding.abort();
}

#[tokio::test(start_paused = true)]
async fn the_sound_check_shows_as_a_source_of_its_own() {
    let h = Harness::new();
    let door = door(&h, SPEAKER);
    let mut body: Body = ask(&door, Method::GET, "/s/test-remote-key/check.mp3", SAID).await.into_body();
    read(&mut body, 3528).await;
    let check = &activity(&door).await["playing"][0];
    assert_eq!((&check["kind"], &check["name"], check.get("root_id")), (&json!("check"), &json!("Sound check"), None));
    let speaker = &check["speakers"][0];
    assert_eq!((&speaker["taking"], &speaker["format"], &speaker["step"], speaker.get("listener")), (&json!("checking"), &json!("flac"), &json!(1), None));
    gone(body).await;
    assert_eq!(activity(&door).await["playing"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn with_no_history_unnamed_speakers_are_not_written_down() {
    let h = Harness::new();
    let root = h.root("Test tone");
    let (_, key) = h.branch(&root);
    let door = door(&h, SPEAKER);
    stays(&door, &format!("/s/{key}"), SAID).await;
    h.tick_after(SECOND);
    assert_eq!(h.saved().speakers.len(), 1, "a speaker seen with history kept was not written down");
    assert!(h.saved().speakers[0].seen.is_some());

    call(&door, Method::PUT, "/api/v1/activity", json!({ "days": 0 })).await;
    h.tick_after(SECOND);
    assert!(h.saved().speakers.is_empty(), "an unnamed speaker was kept with no history");
    assert_eq!(speakers(&door).await["speakers"].as_array().map(Vec::len), Some(1), "the page lost the speaker it was about to name");
    name(&door, SPEAKER, "Kitchen").await;
    let kept = h.saved().speakers;
    assert_eq!((kept.len(), kept[0].name.as_str(), kept[0].seen), (1, "Kitchen", None), "when it was seen was written down with no history");
}
