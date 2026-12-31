//! Tests for Admin 24h / 7d / 30d System Usage stats accuracy, SuperAdmin-only access,
//! and independence from `OPRY_ACTIVITY_DAYS=0`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use opry::api::Door;
use opry::auth::AuthService;
use opry::config::RuntimeEnv;
use opry::frontdoor::{self, AuthPolicy};
use opry::homenet::{self, Policy};
use opry::metrics::{Collector, sampler};
use opry::net::Peer;
use opry::secret::Key;
use opry::stamp::Stamp;
use opry::store::db::{CredentialKind, DEFAULT_GROUP_ID, GroupRole, MetricBucket, MetricRow, UserRecord};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL};

async fn req_json(router: &axum::Router, cookie: &str, uri: &str) -> (StatusCode, Value) {
    let lan: SocketAddr = "192.168.1.77:5000".parse().unwrap();
    let mut req = Request::builder().method(Method::GET).uri(uri).header(COOKIE, cookie).body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo(Peer(lan)));
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let raw = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

async fn login(router: &axum::Router, username: &str, secret: &str) -> String {
    let lan: SocketAddr = "192.168.1.77:5000".parse().unwrap();
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"username": username, "secret": secret}).to_string()))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo(Peer(lan)));
    let res = router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.headers()[SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_owned()
}

/// A household with a super admin and a group admin, both signed in: the door and their two cookies.
async fn household(h: &Harness, now: Stamp) -> (axum::Router, String, String) {
    let db = h.trunk.db();
    let auth = Arc::new(AuthService::new(db.clone(), RuntimeEnv::Development, Vec::new(), None, None));
    let hash = opry::auth::password::hash_secret("pass-123456").unwrap();
    for (id, name, super_admin, role) in [("u_sup", "sup", true, GroupRole::GroupAdmin), ("u_gadm", "gadm", false, GroupRole::GroupAdmin)] {
        db.insert_user(&UserRecord {
            id: id.into(),
            username: name.into(),
            display_name: name.into(),
            email: None,
            email_verified: false,
            is_super_admin: super_admin,
            credential_kind: CredentialKind::Password,
            credential_hash: Some(hash.clone()),
            external_provider: None,
            external_subject: None,
            disabled: false,
            failed_attempts: 0,
            locked_until: None,
            created_at: now,
            updated_at: now,
        })
        .unwrap();
        db.set_membership(id, DEFAULT_GROUP_ID, role).unwrap();
    }

    let home = Policy { trusted: Vec::new(), home: homenet::default_home() };
    let door = Door { trunk: h.trunk.clone(), version: "test".into(), public_url: PUBLIC_URL.into(), keep_alive: Duration::from_secs(20) };
    let router = frontdoor::with_auth(h.trunk.clone(), home, door, None, AuthPolicy::RequiredWithService { api_key: Key::from_value(API_KEY), auth });

    let sup_cookie = login(&router, "sup", "pass-123456").await;
    let gadm_cookie = login(&router, "gadm", "pass-123456").await;
    (router, sup_cookie, gadm_cookie)
}

/// Sends a super admin's choice of whether usage is recorded.
async fn choose(router: &axum::Router, cookie: &str, enabled: bool) -> (StatusCode, Value) {
    let lan: SocketAddr = "192.168.1.77:5000".parse().unwrap();
    let body = Body::from(json!({ "enabled": enabled }).to_string());
    let mut req =
        Request::builder().method(Method::PUT).uri("/api/v1/stats").header(COOKIE, cookie).header(header::CONTENT_TYPE, "application/json").body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo(Peer(lan)));
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let raw = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

#[tokio::test]
async fn stats_reports_exact_median_p95_peak_across_windows_and_refuses_non_admins() {
    let h = Harness::keeping(opry::store::State { version: 2, api_key: Key::from_value(API_KEY), ..Default::default() }, 0);
    let db = h.trunk.db();
    let now = Stamp::now();

    // Seed 10 known synthetic rows across all three buckets.
    for (bucket, step) in [(MetricBucket::OneMinute, 60), (MetricBucket::FifteenMinutes, 900), (MetricBucket::OneHour, 3600)] {
        for i in 1..=10 {
            let row = MetricRow {
                ts: now.0 - (11 - i) * step,
                active_streams: i as f64,
                active_listeners: (i * 2) as f64,
                tx_bytes_per_sec: (i as f64) * 12_500.0, // 100..1000 kbps
                browser_lanes_used: (i % 4) as f64,
                ffmpeg_procs: i as f64,
                dropped_pcm_bytes: 0.0,
                rss_bytes: Some((i as f64) * 10.0 * 1024.0 * 1024.0), // 10..100 MiB
                cpu_pct: Some(i as f64 * 5.0),                        // 5..50 %
                http_req_rate: i as f64,
                http_err_5xx: 0.0,
                http_p95_ms: i as f64 * 10.0,
                auth_failures: 0.0,
                auth_lockouts: 0.0,
            };
            db.upsert_metric(bucket, &row).unwrap();
        }
    }

    let (router, sup_cookie, gadm_cookie) = household(&h, now).await;

    // Non-SuperAdmin (even GroupAdmin!) gets 403 Forbidden.
    assert_eq!(req_json(&router, &gadm_cookie, "/api/v1/stats?window=24h").await.0, StatusCode::FORBIDDEN);

    // Invalid window returns 400 Bad Request.
    assert_eq!(req_json(&router, &sup_cookie, "/api/v1/stats?window=99y").await.0, StatusCode::BAD_REQUEST);

    // Exact median (5.5 / 550 / 55), p95 (9.55 / 955 / 95.5), and peak (10 / 1000 / 100) across 24h, 7d, 30d.
    for window in ["24h", "7d", "30d"] {
        let (st, report) = req_json(&router, &sup_cookie, &format!("/api/v1/stats?window={window}")).await;
        assert_eq!((st, report["window"].as_str(), report["samples"].as_u64()), (StatusCode::OK, Some(window), Some(10)));
        assert_eq!(report["active_streams"]["median"].as_f64(), Some(5.5));
        assert_eq!(report["active_streams"]["p95"].as_f64(), Some(9.55));
        assert_eq!(report["active_streams"]["peak"].as_f64(), Some(10.0));
        assert_eq!(report["tx_kbps"]["median"].as_f64(), Some(550.0));
        assert_eq!(report["tx_kbps"]["peak"].as_f64(), Some(1000.0));
        assert_eq!(report["rss_mb"]["median"].as_f64(), Some(55.0));
        assert_eq!(report["http_p95_ms"]["p95"].as_f64(), Some(95.5));
    }

    // Metrics sampler continues working even when activity_days == 0!
    let collector = Collector::default();
    collector.record_http(200, 12.5);
    collector.record_http(503, 45.0);
    sampler::sample_once(&h.trunk, &collector, Stamp(now.0 + 60));
    assert!(!db.query_metrics(MetricBucket::OneMinute, now.0).unwrap().is_empty());
    assert!(h.trunk.activity().past.is_empty(), "activity_days=0 still stores zero listening visits");
}

/// One sample row at a time, as the sampler would have written it.
fn sample(ts: i64) -> MetricRow {
    MetricRow {
        ts,
        active_streams: 1.0,
        active_listeners: 1.0,
        tx_bytes_per_sec: 16_000.0,
        browser_lanes_used: 0.0,
        ffmpeg_procs: 1.0,
        dropped_pcm_bytes: 0.0,
        rss_bytes: None,
        cpu_pct: None,
        http_req_rate: 1.0,
        http_err_5xx: 0.0,
        http_p95_ms: 10.0,
        auth_failures: 0.0,
        auth_lockouts: 0.0,
    }
}

#[tokio::test]
async fn a_super_admin_turns_usage_off_which_erases_it_and_on_again() {
    let h = Harness::keeping(opry::store::State { version: 2, api_key: Key::from_value(API_KEY), ..Default::default() }, 0);
    let db = h.trunk.db();
    let now = Stamp::now();
    for bucket in [MetricBucket::OneMinute, MetricBucket::FifteenMinutes, MetricBucket::OneHour] {
        db.upsert_metric(bucket, &sample(now.0 - 120)).unwrap();
    }
    let (router, sup_cookie, gadm_cookie) = household(&h, now).await;
    assert_eq!(opry::metrics::chosen(db), None, "nobody has chosen yet, so the installation's setting stands");

    // Anyone but a super admin is refused, and nothing changes.
    assert_eq!(choose(&router, &gadm_cookie, false).await.0, StatusCode::FORBIDDEN);
    let (_, before) = req_json(&router, &sup_cookie, "/api/v1/stats?window=24h").await;
    assert_eq!((before["enabled"].as_bool(), before["samples"].as_u64()), (Some(true), Some(1)));

    // Off: the choice is kept, and every rollup is erased at once.
    assert_eq!(choose(&router, &sup_cookie, false).await, (StatusCode::OK, json!({ "enabled": false })));
    assert_eq!(opry::metrics::chosen(db), Some(false));
    for window in ["24h", "7d", "30d"] {
        let (_, report) = req_json(&router, &sup_cookie, &format!("/api/v1/stats?window={window}")).await;
        assert_eq!((report["enabled"].as_bool(), report["samples"].as_u64()), (Some(false), Some(0)), "{window}");
    }

    // On again, without a restart.
    assert_eq!(choose(&router, &sup_cookie, true).await, (StatusCode::OK, json!({ "enabled": true })));
    assert_eq!(opry::metrics::chosen(db), Some(true));
    assert_eq!(req_json(&router, &sup_cookie, "/api/v1/stats?window=24h").await.1["enabled"].as_bool(), Some(true));
}

#[tokio::test]
async fn nothing_is_sampled_while_usage_is_off_and_what_was_counted_then_is_dropped() {
    let h = Harness::keeping(opry::store::State { version: 2, api_key: Key::from_value(API_KEY), ..Default::default() }, 0);
    let db = h.trunk.db();
    let now = Stamp::now();
    // Sign-in failures are counted by the sign-in service whether or not anyone is sampling.
    let failures = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let collector = Collector::new(false, failures.clone(), Arc::default());
    collector.record_http(200, 12.5);
    failures.fetch_add(3, std::sync::atomic::Ordering::Relaxed);
    sampler::sample_once(&h.trunk, &collector, now);
    assert!(db.query_metrics(MetricBucket::OneMinute, 0).unwrap().is_empty(), "off writes nothing");

    opry::metrics::choose(db, &collector, true).unwrap();
    sampler::sample_once(&h.trunk, &collector, now);
    let rows = db.query_metrics(MetricBucket::OneMinute, 0).unwrap();
    assert_eq!((rows.len(), rows[0].http_req_rate, rows[0].auth_failures), (1, 0.0, 0.0), "what happened while it was off is not counted afterwards");

    opry::metrics::choose(db, &collector, false).unwrap();
    assert!(db.query_metrics(MetricBucket::OneMinute, 0).unwrap().is_empty() && db.query_metrics(MetricBucket::OneHour, 0).unwrap().is_empty());
}
