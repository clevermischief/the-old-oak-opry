use super::*;
use serde_json::json;

const PATH: &str = "/api/v1/addresses";

#[tokio::test(start_paused = true)]
async fn phone_privacy_does_not_change_another_listeners_address_or_visit() {
    let f = fixture("192.168.1.25");
    let (_, key) = f.h.branch(&f.h.root("Tone"));
    let response = f.door.clone().oneshot(Request::get(format!("/api/listen/{key}")).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let other = f.h.attach(&key);
    f.h.tick_after(Duration::from_secs(5));
    drop(response);
    f.h.tick_after(Duration::from_secs(4));
    assert!(f.h.trunk.activity().past.is_empty());
    drop(other);
    f.h.tick_after(Duration::from_secs(4));
    assert_eq!(f.h.trunk.activity().past.len(), 1);
    assert_eq!(f.ask(Method::HEAD, &format!("/s/{key}"), None).await.0, StatusCode::OK);
}

async fn inventory(f: &Fixture) -> Vec<Value> {
    let (status, _, body) = f.get(PATH).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice(&body).unwrap()
}

async fn replace(f: &Fixture, id: &Value, aliases: bool) -> StatusCode {
    let body = json!({"id":id, "confirm":true,"shared":true,"aliases":aliases}).to_string();
    f.ask(Method::POST, PATH, Some(("application/json", &body))).await.0
}

async fn retired(f: &Fixture, key: &str) {
    for url in [format!("/s/{key}"), format!("/s/{key}/1.mp3")] {
        for method in [Method::HEAD, Method::GET] {
            assert_eq!(f.ask(method, &url, None).await.0, StatusCode::NOT_FOUND);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn replacement_ends_a_live_body_and_retires_both_paths_across_restart() {
    let f = fixture("192.168.1.25");
    let (id, key) = f.h.branch(&f.h.root("Tone"));
    let path = format!("/s/{key}");
    let mut body = f.door.clone().oneshot(Request::get(&path).body(Body::empty()).unwrap()).await.unwrap().into_body();
    let rows = inventory(&f).await;
    assert!(!json!(rows).to_string().contains(&key));
    let branch = rows.iter().find(|row| row["kind"] == "branch").unwrap();
    assert_eq!(branch["active"], 1);
    let (_, other) = f.h.branch(&f.h.root("Other"));
    assert_eq!(replace(&f, &branch["id"], false).await, StatusCode::NO_CONTENT);
    assert!(body.frame().await.is_none());
    assert_eq!(replace(&f, &branch["id"], false).await, StatusCode::CONFLICT);
    retired(&f, &key).await;
    let saved = f.h.saved();
    let new = saved.branches.iter().find(|b| b.id == id).unwrap().key.reveal().to_owned();
    let next = with_trunk("192.168.1.25", Harness::from_state(saved));
    retired(&next, &key).await;
    for valid in [other, new] {
        assert_eq!(next.ask(Method::HEAD, &format!("/s/{valid}"), None).await.0, StatusCode::OK);
    }
}

#[tokio::test]
async fn failed_save_keeps_the_old_address_and_its_live_stream() {
    let f = fixture("192.168.1.25");
    let (_, key) = f.h.branch(&f.h.root("Tone"));
    let path = format!("/s/{key}");
    let body = f.door.clone().oneshot(Request::get(&path).body(Body::empty()).unwrap()).await.unwrap().into_body();
    let rows = inventory(&f).await;
    let id = &rows.iter().find(|row| row["kind"] == "branch").unwrap()["id"];
    f.h.writes_blocked.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(replace(&f, id, false).await.is_server_error());
    assert_eq!(f.ask(Method::HEAD, &path, None).await.0, StatusCode::OK);
    assert_eq!(inventory(&f).await, rows);
    f.h.writes_blocked.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(replace(&f, id, false).await, StatusCode::NO_CONTENT);
    drop(body);
}

#[tokio::test]
async fn sound_check_retires_the_legacy_alias_only_with_explicit_agreement() {
    let f = fixture("192.168.1.35");
    let rows = inventory(&f).await;
    let check = rows.iter().find(|row| row["kind"] == "check").unwrap();
    assert_eq!(replace(&f, &check["id"], false).await, StatusCode::BAD_REQUEST);
    assert_eq!(replace(&f, &check["id"], true).await, StatusCode::NO_CONTENT);
    let next = with_trunk("192.168.1.35", Harness::from_state(f.h.saved()));
    for key in ["test-remote-key", "test-check-key"] {
        assert_eq!(next.ask(Method::HEAD, &format!("/s/{key}/check.mp3"), None).await.0, StatusCode::NOT_FOUND);
    }
}
