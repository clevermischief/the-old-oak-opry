//! What is playing, for a connected app a parent allowed to see it, checked against the
//! playback-sessions contract's own examples. A session with sound in it needs a library
//! server: `scripts/check_chapters.py` plays one and reads the report.

use super::*;

/// The contract's worked exchanges, as this repository's copy has them.
fn session_examples() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("contracts/playback-sessions/examples.json");
    let raw = std::fs::read(path).unwrap();
    // The copy this build was written against. A new copy is taken up here on purpose.
    let sum = raw.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3));
    assert_eq!(sum, PINNED, "contracts/playback-sessions/examples.json changed: check the door against it, then record its new sum here");
    serde_json::from_slice(&raw).unwrap()
}
const PINNED: u64 = 0x2fad_2285_09cc_d570;

#[tokio::test]
async fn what_is_playing_is_a_grant_of_its_own_that_a_parent_turns_on() {
    let (f, all) = (fixture(), session_examples());

    // An app that reads the catalog is told the profile exists, and is refused its one call.
    let connection = f.app(Method::GET, "/connection", None, StatusCode::OK).await;
    assert_eq!(connection["grants"], json!(["catalog"]));
    assert_eq!(connection["profiles"][1], json!({"id": "playback-sessions", "major": 1, "features": ["rate", "transport"]}));
    let refusal = f.app(Method::GET, "/sessions", None, StatusCode::FORBIDDEN).await;
    assert_eq!(refusal["error"], example(&all, "refused-not-granted")["error"]);
    f.app(Method::GET, "/items", None, StatusCode::OK).await;

    // A parent turns it on in Settings. The key stays the same.
    let app = f.h.trunk.apps().remove(0);
    assert!(!app.sessions, "a new app could see what is playing");
    let change = json!({"label": app.label, "sessions": true});
    let raw = f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(change), StatusCode::OK).await;
    assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()["sessions"], true);
    assert!(f.h.saved().apps[0].sessions, "the grant was not kept");

    let connection = f.app(Method::GET, "/connection", None, StatusCode::OK).await;
    fits(&example(&all, "connection"), &connection, "connection");
    assert_eq!(connection["grants"], example(&all, "connection")["grants"]);
    // Nobody is listening: the answer has the contract's shape and no session in it.
    let playing = f.app(Method::GET, "/sessions", None, StatusCode::OK).await;
    assert_eq!(playing, example(&all, "sessions-none"));

    // A change that does not name the grant leaves it as it was. A parent turns it off by name.
    f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(json!({"label": "Preset manager"})), StatusCode::OK).await;
    f.app(Method::GET, "/sessions", None, StatusCode::OK).await;
    f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(json!({"label": "Preset manager", "sessions": false})), StatusCode::OK).await;
    f.app(Method::GET, "/sessions", None, StatusCode::FORBIDDEN).await;
    assert!(!f.h.saved().apps[0].sessions);

    // An app can be added with the grant already on.
    let body = json!({"label": "Wall display", "sessions": true});
    let added: Added = serde_json::from_slice(&f.admin(Method::POST, "/v1/apps", Some(body), StatusCode::CREATED).await).unwrap();
    assert!(added.app.sessions);
    let (status, _) = f.send(Some(&added.key), Method::GET, "/apps/v1/sessions", None).await;
    assert_eq!(status, StatusCode::OK);

    for key in [None, Some(API_KEY), Some("not-a-key")] {
        let (status, raw) = f.send(key, Method::GET, "/apps/v1/sessions", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{key:?}");
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()["error"], example(&all, "refused-wrong-key")["error"]);
    }
}

#[tokio::test]
async fn changing_the_speed_is_a_grant_of_its_own_and_a_session_must_be_one_the_key_sees() {
    let (f, all) = (fixture(), session_examples());
    let app = f.h.trunk.apps().remove(0);
    assert!(!app.controls, "a new app could change the speed");
    let speed = json!({"rate": 1.25});

    // Without the grant the command is refused, whatever the session.
    let refusal = f.app(Method::POST, "/sessions/session-6/rate", Some(speed.clone()), StatusCode::FORBIDDEN).await;
    assert_eq!(refusal["error"], example(&all, "refused-not-granted")["error"]);

    // A parent turns it on. Seeing what is playing stays a grant apart.
    let change = json!({"label": app.label, "controls": true});
    let raw = f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(change), StatusCode::OK).await;
    assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()["controls"], true);
    assert!(f.h.saved().apps[0].controls, "the grant was not kept");
    assert!(!f.h.saved().apps[0].sessions);
    let connection = f.app(Method::GET, "/connection", None, StatusCode::OK).await;
    assert_eq!(connection["grants"], json!(["catalog", "controls"]));

    // Nobody is listening, so there is no session to change. A body that is no speed is refused first.
    let gone = f.app(Method::POST, "/sessions/session-6/rate", Some(speed), StatusCode::NOT_FOUND).await;
    assert_eq!(gone["error"], "not_found");
    for body in [json!({}), json!({"rate": "fast"}), json!({"rate": 0}), json!({"rate": -1}), json!({"rate": 1, "and": 2})] {
        let refused = f.app(Method::POST, "/sessions/session-6/rate", Some(body.clone()), StatusCode::BAD_REQUEST).await;
        assert_eq!(refused["error"], "invalid", "{body}");
    }

    // The media controls take the same grant, and each its own body.
    for control in ["play", "pause", "previous", "next"] {
        let gone = f.app(Method::POST, &format!("/sessions/session-6/{control}"), Some(json!({})), StatusCode::NOT_FOUND).await;
        assert_eq!(gone["error"], "not_found", "{control}");
        f.app(Method::POST, &format!("/sessions/session-6/{control}"), Some(json!({"seconds": 30})), StatusCode::BAD_REQUEST).await;
    }
    f.app(Method::POST, "/sessions/session-6/skip", Some(json!({"seconds": 30})), StatusCode::NOT_FOUND).await;
    let odd = f.app(Method::POST, "/sessions/session-6/skip", Some(json!({"seconds": 45})), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(odd["error"], example(&all, "skip-unsupported")["error"]);
    assert_eq!(f.app(Method::POST, "/sessions/session-6/eject", Some(json!({})), StatusCode::NOT_FOUND).await["error"], "not_found");

    // The contract's refusals for the command are the door's.
    for (name, error) in [("rate-unsupported", "rate_unsupported"), ("rate-not-offered", "not_offered")] {
        assert_eq!(example(&all, name)["error"], error);
    }
    f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(json!({"label": "Preset manager", "controls": false})), StatusCode::OK).await;
    f.app(Method::POST, "/sessions/session-6/pause", Some(json!({})), StatusCode::FORBIDDEN).await;
    f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(json!({"label": "Preset manager", "controls": true})), StatusCode::OK).await;
    f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(json!({"label": "Preset manager", "controls": false})), StatusCode::OK).await;
    f.app(Method::POST, "/sessions/session-6/rate", Some(json!({"rate": 1.25})), StatusCode::FORBIDDEN).await;
}
