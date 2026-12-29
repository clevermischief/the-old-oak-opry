//! Phase 1 hardening tests: front-door CSRF/write rate limits, fail-closed DNS/front-port SSRF,
//! safe internal-error separation, and private-door sign_in reporting.

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use opry::api::{self, Door, Info, Problem};
use opry::frontdoor;
use opry::homenet::{self, OPRY_INTERNAL_PORTS, Policy};
use opry::net::Peer;
use opry::trunk::{Error, checked_controller};
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL};

#[tokio::test(start_paused = true)]
async fn front_door_csrf_guard_blocks_non_json_post_and_cross_site_mutations() {
    let h = Harness::new();
    let door = Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) };
    let peer: SocketAddr = "192.168.1.30:5555".parse().unwrap();
    let home = Policy { trusted: Vec::new(), home: homenet::default_home() };
    let app = frontdoor::with_browser(h.trunk.clone(), home, door, Some("/tmp/unused.sock".into())).layer(MockConnectInfo(Peer(peer)));

    // Bodyless POST routes must reject form/plain-text cross-site simple requests (415).
    for (uri, ctype) in [
        ("/api/v1/listeners/1/disconnect", "application/x-www-form-urlencoded"),
        ("/api/v1/branches/b1/speaker/play", "text/plain"),
        ("/api/integrations/spotify/sync", "application/x-www-form-urlencoded"),
        ("/api/integrations/spotify/books", "text/plain"),
    ] {
        let req = Request::builder().method(Method::POST).uri(uri).header(header::CONTENT_TYPE, ctype).body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE, "{uri} with {ctype} must be refused");
    }

    // Cross-site Sec-Fetch-Site or mismatched Origin must be refused (403) even with application/json.
    let cross_fetch = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/roots")
        .header(header::CONTENT_TYPE, "application/json")
        .header("sec-fetch-site", "cross-site")
        .body(Body::from(r#"{"name":"Tone","kind":"tone"}"#))
        .unwrap();
    assert_eq!(app.clone().oneshot(cross_fetch).await.unwrap().status(), StatusCode::FORBIDDEN);

    let bad_origin = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/roots")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::HOST, "opry.home:7460")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from(r#"{"name":"Tone","kind":"tone"}"#))
        .unwrap();
    assert_eq!(app.clone().oneshot(bad_origin).await.unwrap().status(), StatusCode::FORBIDDEN);

    let cross_delete = Request::builder().method(Method::DELETE).uri("/api/v1/roots/none").header("sec-fetch-site", "cross-site").body(Body::empty()).unwrap();
    assert_eq!(app.clone().oneshot(cross_delete).await.unwrap().status(), StatusCode::FORBIDDEN);

    // Same-origin JSON POST succeeds.
    let ok = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/roots")
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::HOST, "127.0.0.1:7460")
        .header(header::ORIGIN, "http://127.0.0.1:7460")
        .header("sec-fetch-site", "same-origin")
        .body(Body::from(r#"{"name":"Same Origin Tone","kind":"tone"}"#))
        .unwrap();
    assert_eq!(app.oneshot(ok).await.unwrap().status(), StatusCode::CREATED);
}

#[tokio::test(start_paused = true)]
async fn front_door_write_rate_limit_blocks_runaway_mutations_in_local_owner_mode() {
    let h = Harness::new();
    let door = Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) };
    let proxy: SocketAddr = "10.10.10.1:4444".parse().unwrap();
    let home = Policy { trusted: homenet::parse_prefixes("10.10.10.1/32").unwrap(), home: homenet::default_home() };
    let app = frontdoor::router(h.trunk.clone(), home, door).layer(MockConnectInfo(Peer(proxy)));

    let mut throttled = false;
    for _ in 0..130 {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/listeners/999/disconnect")
            .header("x-forwarded-for", "192.168.1.77")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        if app.clone().oneshot(req).await.unwrap().status() == StatusCode::TOO_MANY_REQUESTS {
            throttled = true;
            break;
        }
    }
    assert!(throttled, "runaway front-door writes must trip 429 Too Many Requests");

    // The browser's view has a budget of its own: several pictures a second and every key of a password.
    for _ in 0..600 {
        let look = Request::builder()
            .method(Method::POST)
            .uri("/api/browser")
            .header("x-forwarded-for", "192.168.1.77")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"action":"view_present"}"#))
            .unwrap();
        assert_ne!(app.clone().oneshot(look).await.unwrap().status(), StatusCode::TOO_MANY_REQUESTS, "a minute of looking and typing was refused");
    }

    // Another household device keeps its own write budget.
    let other = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/listeners/999/disconnect")
        .header("x-forwarded-for", "192.168.1.78")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(app.oneshot(other).await.unwrap().status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ssrf_guard_blocks_front_door_port_and_fails_closed_on_unresolvable_dns() {
    assert!(checked_controller("ctrl", "http://127.0.0.1:7460/api/v1/roots", "secret").is_err(), "front door loopback port must be blocked");
    assert!(checked_controller("ctrl", "http://localhost:7460/api/v1/roots", "secret").is_err(), "front door localhost port must be blocked");
    assert!(homenet::check_outbound_resolved("127.0.0.1", Some(7460), &OPRY_INTERNAL_PORTS).await.is_err());
    assert!(homenet::check_outbound_resolved("nonexistent.invalid", Some(80), &OPRY_INTERNAL_PORTS).await.is_err(), "DNS resolution failures must fail closed");
    let ok = homenet::check_outbound_resolved("127.0.0.1", Some(41234), &OPRY_INTERNAL_PORTS).await.unwrap();
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].port(), 41234);
}

#[tokio::test]
async fn internal_error_hides_raw_detail_from_http_response() {
    let response = Problem::from(Error::Internal("sensitive os error: /secret/path".to_owned())).into_response();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(!body.contains("sensitive os error"), "raw internal error leaked to client: {body}");
    assert!(!body.contains("/secret/path"), "internal path leaked to client: {body}");
    assert!(body.contains("an internal error occurred"), "expected safe user message: {body}");
}

#[tokio::test(start_paused = true)]
async fn private_door_info_reflects_front_sign_in_state() {
    let h = Harness::new();
    let door = api::router(Door { trunk: h.trunk.clone(), version: "test".to_owned(), public_url: PUBLIC_URL.to_owned(), keep_alive: Duration::from_secs(20) });
    let req = Request::builder().uri("/v1/info").header(header::AUTHORIZATION, format!("Bearer {API_KEY}")).body(Body::empty()).unwrap();
    let res = door.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let info: Info = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(!info.sign_in, "private door /v1/info must report front-door sign_in=false in local-owner mode");
}
