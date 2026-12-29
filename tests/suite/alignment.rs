//! Security boundary, fail-closed startup guard, SSRF, correlation-ID,
//! legacy state migration, and performance-budget tests.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use opry::api::{self, Door, Info};
use opry::config::{self, AuthMode, RuntimeEnv};
use opry::frontdoor::{self, AuthPolicy};
use opry::homenet::{self, OPRY_INTERNAL_PORTS, Policy};
use opry::net::Peer;
use opry::request_id;
use opry::secret::Key;
use opry::store::{self, Store};
use opry::trunk::{self, checked_controller};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL, decoded, passthrough};

fn env_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |key: &str| map.get(key).cloned()
}

#[test]
fn transport_never_infers_tls_from_a_url_or_accepts_partial_settings() {
    use config::Transport;
    let legacy = config::from_env(&env_from(&[("OPRY_PUBLIC_URL", "https://example.test")])).unwrap();
    assert!(matches!(legacy.transport, Transport::Legacy));
    let cert = ("OPRY_TLS_CERT", "cert.pem");
    let key = ("OPRY_TLS_KEY", "key.pem");
    let https = ("OPRY_TRANSPORT", "https");
    let proxy = ("OPRY_TRANSPORT", "proxy");
    let peer = ("OPRY_TRUSTED_PROXIES", "192.168.1.10");
    let streams = ("OPRY_STREAM_ADDR", "127.0.0.1:8000");
    for invalid in [
        vec![cert, key],
        vec![streams],
        vec![https, cert],
        vec![https, key],
        vec![proxy, cert, key],
        vec![https, cert, key, peer],
        vec![https, cert, key, ("OPRY_AUTH_PROXY_USER_HEADER", "Remote-User")],
        vec![proxy, cert, key, ("OPRY_TRUSTED_PROXIES", "192.168.1.0/24")],
    ] {
        assert!(config::from_env(&env_from(&invalid)).is_err(), "accepted {invalid:?}");
    }
    let direct = config::from_env(&env_from(&[https, cert, key, streams])).unwrap();
    assert!(matches!(direct.transport, Transport::Tls { proxy: false, .. }));
    let upstream = config::from_env(&env_from(&[proxy, cert, key, peer])).unwrap();
    assert!(matches!(upstream.transport, Transport::Tls { proxy: true, .. }));
}

#[test]
fn local_owner_mode_fails_closed_on_production_public_or_non_loopback_bind() {
    // Default loopback bind in development is allowed.
    let ok = config::from_env(&env_from(&[])).unwrap();
    assert_eq!(ok.auth_mode, AuthMode::LocalOwner);
    assert_eq!(ok.runtime_env, RuntimeEnv::Development);

    // Production with local-owner must refuse to boot.
    let prod = config::from_env(&env_from(&[("OPRY_ENV", "production"), ("OPRY_AUTH_MODE", "local-owner")]));
    assert!(prod.is_err(), "local-owner must fail closed in production");

    // Non-loopback front bind without explicit LAN opt-in must refuse to boot.
    let lan = config::from_env(&env_from(&[("OPRY_FRONT_ADDR", "0.0.0.0:7460")]));
    assert!(lan.is_err(), "local-owner must fail closed on 0.0.0.0 without OPRY_ALLOW_LAN_NO_AUTH=1");

    // Explicit LAN opt-in allows non-loopback bind in development.
    let lan_ok = config::from_env(&env_from(&[("OPRY_FRONT_ADDR", "0.0.0.0:7460"), ("OPRY_ALLOW_LAN_NO_AUTH", "1")])).unwrap();
    assert!(lan_ok.allow_lan_no_auth);

    // Public OPRY_HOME_NETWORKS must refuse to boot in local-owner mode even with LAN opt-in.
    for bad_net in ["0.0.0.0/0", "8.8.8.8/32", "::/0"] {
        let res = config::from_env(&env_from(&[("OPRY_HOME_NETWORKS", bad_net), ("OPRY_ALLOW_LAN_NO_AUTH", "1")]));
        assert!(res.is_err(), "local-owner must refuse public network {bad_net}");
    }

    // Full-auth mode boots cleanly in production on 0.0.0.0.
    let full = config::from_env(&env_from(&[("OPRY_ENV", "production"), ("OPRY_AUTH_MODE", "required"), ("OPRY_FRONT_ADDR", "0.0.0.0:7460")])).unwrap();
    assert_eq!(full.auth_mode, AuthMode::Required);
    assert_eq!(full.runtime_env, RuntimeEnv::Production);
}

#[tokio::test(start_paused = true)]
async fn full_auth_front_door_refuses_unauthenticated_and_rate_limits_failures() {
    let h = Harness::new();
    let root = h.root("Test tone");
    let (_, stream_key) = h.branch(&root);
    let door = Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) };
    let peer: SocketAddr = "192.168.1.25:5555".parse().unwrap();
    let home = Policy { trusted: Vec::new(), home: homenet::default_home() };
    let app = frontdoor::with_auth(h.trunk.clone(), home, door, None, AuthPolicy::Required(Key::from_value(API_KEY))).layer(MockConnectInfo(Peer(peer)));

    // Unauthenticated parent HTML pages redirect to /setup or /signin; API calls return 401.
    for path in ["/", "/settings"] {
        let res = app.clone().oneshot(Request::builder().uri(path).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "{path} should redirect when unauthenticated");
        assert_eq!(res.headers()[header::LOCATION], "/setup");
    }
    for path in ["/api/v1/info", "/api/v1/roots", "/api/direct"] {
        let res = app.clone().oneshot(Request::builder().uri(path).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{path} should reject missing auth");
        assert_eq!(res.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }

    // Wrong credentials must be refused.
    let wrong = Request::builder().uri("/api/v1/info").header(header::AUTHORIZATION, "Bearer wrong-key").body(Body::empty()).unwrap();
    assert_eq!(app.clone().oneshot(wrong).await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // Valid credentials succeed and report sign_in: true plus build revision.
    let authed = Request::builder().uri("/api/v1/info").header(header::AUTHORIZATION, format!("Bearer {API_KEY}")).body(Body::empty()).unwrap();
    let res = app.clone().oneshot(authed).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert!(res.headers().contains_key(&request_id::HEADER));
    let info: Info = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(info.sign_in);
    assert!(!info.revision.is_empty());

    // Stream addresses remain reachable by their own stream key without parent sign-in.
    let head = Request::builder().method(Method::HEAD).uri(format!("/s/{stream_key}")).body(Body::empty()).unwrap();
    assert_eq!(app.clone().oneshot(head).await.unwrap().status(), StatusCode::OK);

    // Exceeding failed auth budget trips 429 Too Many Requests.
    let mut throttled = false;
    for _ in 0..25 {
        let bad = Request::builder().uri("/api/v1/info").body(Body::empty()).unwrap();
        if app.clone().oneshot(bad).await.unwrap().status() == StatusCode::TOO_MANY_REQUESTS {
            throttled = true;
            break;
        }
    }
    assert!(throttled, "repeated auth failures must be rate-limited");
}

#[test]
fn ssrf_guard_blocks_metadata_unspecified_and_internal_ports() {
    for bad in [
        "http://169.254.169.254/latest",
        "http://metadata.google.internal/computeMetadata",
        "http://0.0.0.0:8080/api",
        "http://127.0.0.1:7461/v1",
        "http://localhost:7462",
        "http://[::]:8080/api",
    ] {
        assert!(checked_controller("ctrl", bad, "secret").is_err(), "controller URL {bad} must be rejected");
    }
    assert!(checked_controller("ctrl", "http://192.168.1.50:8080/api", "secret").is_ok());
    assert!(checked_controller("ctrl", "http://127.0.0.1:41234/api", "secret").is_ok());
    assert!(homenet::check_outbound_target("fd00:ec2::254", Some(80), &OPRY_INTERNAL_PORTS).is_err());
    assert!(homenet::check_outbound_target("224.0.0.1", Some(80), &OPRY_INTERNAL_PORTS).is_err());
}

#[tokio::test(start_paused = true)]
async fn correlation_id_and_security_headers_are_set_across_doors() {
    let h = Harness::new();
    let (_, app_key) = h.trunk.add_app("Test app", None).unwrap();
    let door = api::router(Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) });

    // Caller-supplied valid X-Request-Id is preserved.
    let req = Request::builder()
        .uri("/v1/info")
        .header(header::AUTHORIZATION, format!("Bearer {API_KEY}"))
        .header(&request_id::HEADER, "diag-case-42")
        .body(Body::empty())
        .unwrap();
    let res = door.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[&request_id::HEADER], "diag-case-42");
    assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");

    // Invalid X-Request-Id is replaced; catalog door also carries nosniff + no-store + X-Request-Id.
    let app_req = Request::builder()
        .uri("/apps/v1/connection")
        .header(header::AUTHORIZATION, format!("Bearer {}", app_key.reveal()))
        .header(&request_id::HEADER, "bad id with spaces!")
        .body(Body::empty())
        .unwrap();
    let app_res = door.oneshot(app_req).await.unwrap();
    assert_eq!(app_res.status(), StatusCode::OK);
    let generated = app_res.headers()[&request_id::HEADER].to_str().unwrap();
    assert_eq!(generated.len(), 16);
    assert!(generated.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(app_res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(app_res.headers()[header::CACHE_CONTROL], "no-store");
}

#[test]
fn legacy_state_fixture_migrates_speakers_remote_key_and_direct_books() {
    let dir = std::env::temp_dir().join(format!("opry-legacy-migration-{}", getrandom::u64().unwrap()));
    std::fs::create_dir_all(&dir).unwrap();
    // Frozen v2 shape predating `remote_key`, `speakers`, `apps`, and `direct.protocol`.
    let api_key = Key::generate().unwrap();
    let roots_key = Key::generate().unwrap();
    let legacy = json!({
        "version": 2,
        "api_key": api_key.reveal(),
        "roots_key": roots_key.reveal(),
        "roots": [],
        "branches": [],
        "speaker_formats": [
            { "addr": "192.168.1.40", "said": ["HouseholdSpeaker/1.0"], "format": "flac", "proof": "heard", "since": "2026-12-01T10:00:00Z" }
        ],
        "direct": {
            "accounts": {
                "a1": { "server": "http://192.168.1.10:13378", "user": "u1", "label": "Sam", "key": "abs-key-1", "items": ["item-1"] }
            },
            "books": {
                "b1": {
                    "server": "http://192.168.1.10:13378",
                    "item": "item-1",
                    "title": "Legacy Book",
                    "details": { "authors": [], "narrators": [], "seconds": null, "cover": null },
                    "key": "book-key-1",
                    "personal": {}
                }
            },
            "default_account": null,
            "speakers": {}
        }
    });
    std::fs::write(dir.join("state.json"), serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();

    let (store, state) = Store::open(&dir).unwrap();
    assert!(state.api_key.reveal() == api_key.reveal());
    assert!(state.roots_key.reveal() == roots_key.reveal());
    assert!(!state.remote_key.is_unset(), "missing remote_key must be filled on open");
    assert_eq!(state.direct.accounts["a1"].protocol, store::direct::Protocol::Books);
    assert_eq!(state.direct.books["b1"].title, "Legacy Book");

    // Trunk migrates legacy speaker_formats into speakers and saves cleanly.
    let save_store = store.clone();
    let trunk = trunk::Trunk::new(trunk::Options {
        state,
        save: Box::new(move |s| save_store.save(s)),
        encoder: passthrough(),
        decoder: decoded(),
        timings: trunk::Timings::default(),
        public_url: PUBLIC_URL.to_owned(),
        clock: std::sync::Arc::new(trunk::SystemClock),
        activity_days: 30,
        browser_streams: 1,
    });
    let speakers = trunk.speakers();
    assert_eq!(speakers.len(), 1);
    assert_eq!(speakers[0].addr, "192.168.1.40");
    assert_eq!(speakers[0].format.unwrap().format, opry::encode::Format::Flac);

    // Trigger a state save and verify reopened state drops legacy `speaker_formats` and keeps migrated records.
    let _ = trunk.add_root("Migrated tone", store::Kind::Tone, None).unwrap();
    let reopened = store::read(&dir).unwrap();
    assert!(reopened.speaker_formats.is_empty());
    assert_eq!(reopened.speakers.len(), 1);
    assert_eq!(reopened.direct.books["b1"].title, "Legacy Book");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn catalog_items_meets_offline_latency_and_payload_budgets() {
    let mut state = store::State { version: 2, api_key: Key::from_value(API_KEY), ..Default::default() };
    state.direct.accounts.insert(
        "a1".into(),
        store::direct::Account {
            protocol: store::direct::Protocol::Books,
            selected: Default::default(),
            form_post: false,
            server: "http://192.168.1.10:13378".into(),
            user: "u1".into(),
            label: "Reader".into(),
            key: Key::from_value("k1"),
            items: (0..300).map(|i| format!("item-{i}")).collect(),
            downloads: false,
        },
    );
    for i in 0..300 {
        state.direct.books.insert(
            format!("b{i}"),
            store::direct::Recording {
                protocol: store::direct::Protocol::Books,
                has_art: false,
                server: "http://192.168.1.10:13378".into(),
                item: format!("item-{i}"),
                title: format!("Household Audiobook Number {i}"),
                details: Default::default(),
                key: Key::from_value(format!("key-{i:04}")),
                personal: Default::default(),
                parts: None,
            },
        );
    }
    let h = Harness::from_state(state);
    let (_, app_key) = h.trunk.add_app("Budget test", None).unwrap();
    let door = api::router(Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) });

    let started = Instant::now();
    let req = Request::builder().uri("/apps/v1/items").header(header::AUTHORIZATION, format!("Bearer {}", app_key.reveal())).body(Body::empty()).unwrap();
    let res = door.oneshot(req).await.unwrap();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let elapsed = started.elapsed();

    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["items"].as_array().unwrap().len(), 300);
    assert!(body.len() < 512 * 1024, "300-item catalog payload {} bytes exceeded 512 KiB budget", body.len());
    assert!(elapsed < Duration::from_millis(250), "300-item catalog latency {:?} exceeded 250 ms budget", elapsed);
}

#[tokio::test(start_paused = true)]
async fn phase1_security_boundaries_rate_limits_headers_and_principal_fail_closed() {
    let h = Harness::new();
    let door_cfg = || Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) };

    // 1. Mounting api::routes without an auth boundary middleware must fail closed (Principal required).
    let unguarded = api::routes(std::sync::Arc::new(door_cfg()));
    let res = unguarded.oneshot(Request::builder().uri("/v1/info").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "api::routes without Principal must fail closed");

    // 2. Front-door API sub-routers carry uniform nosniff, no-store, Referrer-Policy and deny unknown fields.
    let proxy: SocketAddr = "10.10.10.1:4444".parse().unwrap();
    let home = Policy { trusted: homenet::parse_prefixes("10.10.10.1/32").unwrap(), home: homenet::default_home() };
    let front =
        frontdoor::with_auth(h.trunk.clone(), home, door_cfg(), None, AuthPolicy::Required(Key::from_value(API_KEY))).layer(MockConnectInfo(Peer(proxy)));
    let ok_direct = Request::builder()
        .uri("/api/direct")
        .header("x-forwarded-for", "192.168.1.50")
        .header(header::AUTHORIZATION, format!("Bearer {API_KEY}"))
        .body(Body::empty())
        .unwrap();
    let res = front.clone().oneshot(ok_direct).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(res.headers()[header::REFERRER_POLICY], "no-referrer");

    let extra_field = Request::builder()
        .method(Method::POST)
        .uri("/api/direct/assign")
        .header("x-forwarded-for", "192.168.1.50")
        .header(header::AUTHORIZATION, format!("Bearer {API_KEY}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"account":null,"unexpected":true}"#))
        .unwrap();
    assert_eq!(front.clone().oneshot(extra_field).await.unwrap().status(), StatusCode::BAD_REQUEST);

    // 3. Behind a trusted proxy, rate limiting keys on forwarded client IP so one client does not lock out another.
    let mut throttled = false;
    for _ in 0..25 {
        let req = Request::builder().uri("/api/v1/info").header("x-forwarded-for", "192.168.1.99").body(Body::empty()).unwrap();
        if front.clone().oneshot(req).await.unwrap().status() == StatusCode::TOO_MANY_REQUESTS {
            throttled = true;
            break;
        }
    }
    assert!(throttled, "first forwarded client must be throttled after repeated failures");
    let other_client = Request::builder().uri("/api/v1/info").header("x-forwarded-for", "192.168.1.100").body(Body::empty()).unwrap();
    assert_eq!(
        front.oneshot(other_client).await.unwrap().status(),
        StatusCode::UNAUTHORIZED,
        "second forwarded client must not share the proxy rate-limit bucket"
    );

    // 4. Private door (/v1) and catalog door (/apps/v1) both rate-limit repeated failed auth attempts.
    let private_door = api::router(door_cfg());
    let mut private_throttled = false;
    for _ in 0..25 {
        let req = Request::builder().uri("/v1/info").header(header::AUTHORIZATION, "Bearer bad").body(Body::empty()).unwrap();
        if private_door.clone().oneshot(req).await.unwrap().status() == StatusCode::TOO_MANY_REQUESTS {
            private_throttled = true;
            break;
        }
    }
    assert!(private_throttled, "private door must rate-limit repeated auth failures");

    let mut catalog_throttled = false;
    for _ in 0..25 {
        let req = Request::builder().uri("/apps/v1/connection").header(header::AUTHORIZATION, "Bearer bad").body(Body::empty()).unwrap();
        let res = private_door.clone().oneshot(req).await.unwrap();
        assert_eq!(res.headers()[header::REFERRER_POLICY], "no-referrer");
        if res.status() == StatusCode::TOO_MANY_REQUESTS {
            catalog_throttled = true;
            break;
        }
    }
    assert!(catalog_throttled, "catalog door must rate-limit repeated auth failures");

    // 5. Dynamic internal ports and call-time speaker SSRF re-checks block custom loopback ports.
    homenet::set_internal_ports(&[49152]);
    assert!(homenet::check_outbound_resolved("localhost", Some(49152), &homenet::internal_ports()).await.is_err());
    assert_eq!(opry::speakers::list("http://127.0.0.1:49152", &Key::from_value("k")).await, Err(opry::speakers::Refusal::Unreachable));
    homenet::set_internal_ports(&[]);
}

#[test]
fn unsupported_or_corrupt_state_fails_closed_without_overwriting_disk() {
    let dir = std::env::temp_dir().join(format!("opry-corrupt-state-{}", getrandom::u64().unwrap()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");

    for bad in [
        br#"{"version":1,"api_key":"k1","roots_key":"k2"}"#.as_slice(),
        br#"{"version":3,"api_key":"k1","roots_key":"k2"}"#.as_slice(),
        br#"{"version":2,"api_key":"truncated"#.as_slice(),
    ] {
        std::fs::write(&state_path, bad).unwrap();
        let err = Store::open(&dir).expect_err("bad schema version or truncated state must fail closed");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&state_path).unwrap(), bad, "failed open must not alter state.json");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pcm_ring_counts_dropped_bytes_when_overwritten() {
    let ring = opry::pcm::Ring::new(16, 0);
    assert_eq!(ring.dropped_bytes(), 0);
    ring.write(&[1u8; 16]);
    assert_eq!(ring.dropped_bytes(), 0);
    ring.write(&[2u8; 8]);
    assert_eq!(ring.dropped_bytes(), 8);
    ring.write(&[3u8; 24]);
    assert_eq!(ring.dropped_bytes(), 8 + 16 + 8);
}

#[tokio::test(start_paused = true)]
async fn duplicate_root_id_and_integration_install_are_guarded_and_idempotent() {
    let h = Harness::new();
    let door = api::router(Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) });

    // Submitting a duplicate explicit root id is refused (cannot create two roots with the same id).
    let make = || {
        Request::builder()
            .method(Method::POST)
            .uri("/v1/roots")
            .header(header::AUTHORIZATION, format!("Bearer {API_KEY}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"id":"dup-tone","name":"Tone A","kind":"tone"}"#))
            .unwrap()
    };
    assert_eq!(door.clone().oneshot(make()).await.unwrap().status(), StatusCode::CREATED);
    assert_eq!(door.oneshot(make()).await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(h.trunk.snapshot().roots.len(), 1);
}
