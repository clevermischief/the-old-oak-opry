//! Tests for SQLite `opry.db` migrations, fail-closed schema/corruption checks, legacy `state.json`
//! upgrade, and split `check_key` vs `remote_key`.

use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use opry::homenet;
use opry::net::Peer;
use opry::stamp::Stamp;
use opry::store::db::{CURRENT_SCHEMA_VERSION, Db};
use opry::store::{self, Store};
use opry::streamdoor;
use opry::trunk::{Options, Trunk};
use rusqlite::Connection;
use tower::ServiceExt;

use crate::common::{ManualClock, decoded, passthrough, timings};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("opry-m1-{tag}-{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn frozen_v2_state_upgrades_into_sqlite_and_preserves_stream_keys() {
    let dir = temp_dir("upgrade");
    let frozen = serde_json::json!({
        "version": 2,
        "api_key": "legacy-api-key",
        "roots_key": "legacy-roots-key",
        "remote_key": "legacy-remote-key",
        "roots": [
            { "id": "browser-trial", "name": "Browser", "kind": "browser", "enabled": true, "created_at": "2026-11-20T10:00:00Z" }
        ],
        "branches": [
            { "id": "b-keep", "root_id": "browser-trial", "label": "Bedtime Story", "key": "legacy-branch-key", "created_at": "2026-11-20T10:01:00Z" }
        ],
        "book_integrations": ["audible"],
        "activity": [
            { "branch_id": "b-keep", "label": "Bedtime Story", "source": "Browser", "from": "192.168.1.50", "speaker": "Bedroom", "began": "2026-11-22T18:00:00Z", "ended": "2026-11-22T18:10:00Z" }
        ]
    });
    fs::write(dir.join("state.json"), serde_json::to_vec_pretty(&frozen).unwrap()).unwrap();

    let (store, state) = Store::open(&dir).unwrap();
    assert!(!state.check_key.is_unset(), "check_key must be generated on open");
    assert!(!state.check_key.matches(state.remote_key.reveal()), "check_key must be distinct from remote_key");
    assert_eq!(state.branches[0].key.reveal(), "legacy-branch-key", "existing stream key must never change");

    let db = Arc::new(Db::open(&dir).unwrap());
    assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    let clock = Arc::new(ManualClock::default());
    let save_store = store.clone();
    let trunk = Trunk::new_with_db(
        Options {
            state,
            save: Box::new(move |s| save_store.save(s)),
            encoder: passthrough(),
            decoder: decoded(),
            timings: timings(),
            public_url: "https://opry.test".into(),
            clock: clock.clone(),
            activity_days: 30,
            browser_streams: 4,
        },
        db.clone(),
    );
    // Legacy visit was migrated into SQLite and is visible on Activity.
    let visits = db.list_visits(100).unwrap();
    assert_eq!(visits.len(), 1);
    assert_eq!(visits[0].visit.branch_id, "b-keep");
    assert_eq!(visits[0].visit.label, "Bedtime Story");
    assert!(trunk.sound_check().address.contains("/check.mp3"));
    assert!(!trunk.sound_check().address.contains("legacy-remote-key"), "sound_check address must use check_key, not remote_key");

    // Online SQLite backup succeeds and preserves migrated data.
    let backup = dir.join("backup.db");
    db.backup_to(&backup).unwrap();
    let conn = Connection::open(&backup).unwrap();
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM activity_visits", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_and_future_schema_databases_fail_closed() {
    let corrupt_dir = temp_dir("corrupt");
    fs::write(corrupt_dir.join("opry.db"), b"this is definitely not a sqlite database file").unwrap();
    assert!(Db::open(&corrupt_dir).is_err(), "corrupt opry.db must fail closed");
    let _ = fs::remove_dir_all(&corrupt_dir);

    let future_dir = temp_dir("future");
    {
        let conn = Connection::open(future_dir.join("opry.db")).unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
    }
    let err = Db::open(&future_dir).err().expect("future schema version must fail closed");
    assert!(err.to_string().contains("newer than this version"), "unexpected error: {err}");
    let _ = fs::remove_dir_all(&future_dir);
}

#[tokio::test]
async fn check_key_opens_sound_check_but_never_remote_stream_and_legacy_alias_still_works() {
    let h = crate::common::Harness::new();
    let check_url = h.trunk.sound_check().address;
    assert_eq!(check_url, "https://opry.test/s/test-check-key/check.mp3");

    let home = homenet::Policy { trusted: Vec::new(), home: homenet::default_home() };
    let door = streamdoor::router(h.trunk.clone(), home);
    let req = |path: &str| {
        let mut r = Request::builder().method(Method::HEAD).uri(path).body(Body::empty()).unwrap();
        r.extensions_mut().insert(axum::extract::ConnectInfo(Peer(SocketAddr::from(([192, 168, 1, 20], 4000)))));
        r
    };

    // Dedicated check_key opens check.mp3.
    let res = door.clone().oneshot(req("/s/test-check-key/check.mp3")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Legacy remote_key alias still opens check.mp3.
    let res = door.clone().oneshot(req("/s/test-remote-key/check.mp3")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Counterexample: check_key MUST NOT open remote control stream (resume.mp3).
    let res = door.clone().oneshot(req("/s/test-check-key/resume.mp3")).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND, "check_key must never open resume.mp3");

    // Remote key still opens resume.mp3.
    let res = door.clone().oneshot(req("/s/test-remote-key/resume.mp3")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[test]
fn activity_zero_days_purges_sqlite_visits() {
    let dir = temp_dir("zero-days");
    let db = Db::open(&dir).unwrap();
    let v = store::Visit {
        branch_id: "b1".into(),
        label: "Story".into(),
        source: "Tone".into(),
        from: "192.168.1.9".into(),
        speaker: "Kitchen".into(),
        began: Stamp(100),
        ended: Stamp(200),
    };
    db.insert_visit(&v, None).unwrap();
    assert_eq!(db.list_visits(100).unwrap().len(), 1);
    db.prune_visits(0, Stamp(300), 1000).unwrap();
    assert!(db.list_visits(100).unwrap().is_empty(), "activity_days=0 must keep zero rows in opry.db");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_download_is_one_row_from_asking_to_its_end_and_leaves_with_the_history() {
    use opry::store::db::{Download, DownloadState as S};
    let dir = std::env::temp_dir().join(format!("opry-downloads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let row = |app: &str, item: &str, state, at| Download {
        app_id: app.into(),
        app: "Preset manager".into(),
        item: item.into(),
        title: "Amber".into(),
        source: "Shelf".into(),
        state,
        asked: Stamp(at),
        changed: Stamp(at),
    };
    let states = |db: &Db| db.list_downloads(10).unwrap().into_iter().map(|d| (d.item, d.state, d.asked.0, d.changed.0)).collect::<Vec<_>>();
    {
        let db = Db::open(&dir).unwrap();
        // It waited two hours for its turn and is still the same request.
        for (state, at) in [(S::Waiting, 100), (S::Downloading, 7300), (S::Done, 7400)] {
            db.note_download(&row("a", "one", state, at)).unwrap();
        }
        assert_eq!(states(&db), [("one".into(), S::Done, 100, 7400)]);
        // Another app, or the same one much later, is another request.
        db.note_download(&row("b", "one", S::Done, 7500)).unwrap();
        db.note_download(&row("a", "one", S::Done, 99_999)).unwrap();
        db.note_download(&row("a", "two", S::Downloading, 100_000)).unwrap();
        assert_eq!(states(&db).len(), 4);
    }
    // What a restart cut off does not stay "downloading", and the schema version has not moved.
    let db = Db::open(&dir).unwrap();
    assert_eq!(states(&db)[0], ("two".into(), S::Stopped, 100_000, 100_000));
    assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    db.prune_visits(1, Stamp(99_999 + 86_400), 1000).unwrap();
    assert_eq!(states(&db).len(), 2, "older ones leave with the visits");
    db.prune_visits(0, Stamp(100_001), 1000).unwrap();
    assert!(states(&db).is_empty());
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
