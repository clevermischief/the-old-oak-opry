//! Tests for per-phone sign-in, Argon2id PIN/password/none policies, progressive lockout,
//! plain-HTTP vs trusted-HTTPS cookies, ProxyHeaderProvider, MFA/OIDC stubs, and CLI recovery.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use opry::api::Door;
use opry::auth::AuthService;
use opry::config::RuntimeEnv;
use opry::frontdoor::{self, AuthPolicy};
use opry::homenet::{self, Policy};
use opry::net::Peer;
use opry::secret::Key;
use opry::stamp::Stamp;
use opry::store::db::{CredentialKind, DEFAULT_GROUP_ID, GroupRole, MfaFactorRecord, MfaKind, UserRecord};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL};

fn build_front(h: &Harness, env: RuntimeEnv, trusted: &str, proxy_hdr: Option<&str>) -> (axum::Router, Arc<AuthService>) {
    let trusted_prefixes = if trusted.is_empty() { Vec::new() } else { homenet::parse_prefixes(trusted).unwrap() };
    let home = Policy { trusted: trusted_prefixes.clone(), home: homenet::default_home() };
    let auth = Arc::new(AuthService::new(h.trunk.db().clone(), env, trusted_prefixes, proxy_hdr.map(str::to_owned), None));
    let door = Door { trunk: h.trunk.clone(), version: "test".into(), public_url: PUBLIC_URL.into(), keep_alive: Duration::from_secs(20) };
    let router =
        frontdoor::with_auth(h.trunk.clone(), home, door, None, AuthPolicy::RequiredWithService { api_key: Key::from_value(API_KEY), auth: auth.clone() });
    (router, auth)
}

async fn send(router: &axum::Router, peer: SocketAddr, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut req = req;
    req.extensions_mut().insert(ConnectInfo(Peer(peer)));
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, body)
}

fn json_post(uri: &str, body: Value) -> Request<Body> {
    Request::builder().method(Method::POST).uri(uri).header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())).unwrap()
}

fn extract_session_cookie(headers: &axum::http::HeaderMap) -> String {
    let set = headers.get(SET_COOKIE).expect("expected Set-Cookie header").to_str().unwrap();
    set.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn setup_bootstrap_login_redirects_and_plain_http_vs_https_cookies() {
    let h = Harness::new();
    let root = h.root("Tone");
    let (_, stream_key) = h.branch(&root);
    let (router, auth) = build_front(&h, RuntimeEnv::Development, "10.0.0.1/32", None);
    let lan: SocketAddr = "192.168.1.42:5000".parse().unwrap();
    let proxy: SocketAddr = "10.0.0.1:5000".parse().unwrap();

    // 0 users in OPRY_ENV=home: HTML redirects to /setup, phone setup needs no CLI token, API returns 401, /s/<key> stays cookie-free (200).
    let (st, hdrs, _) = send(&router, lan, Request::builder().uri("/").body(Body::empty()).unwrap()).await;
    assert_eq!((st, hdrs[LOCATION].to_str().unwrap()), (StatusCode::SEE_OTHER, "/setup"));
    let (st, _, status_json) = send(&router, lan, Request::builder().uri("/auth/status").body(Body::empty()).unwrap()).await;
    assert_eq!((st, status_json["setup_required"].as_bool(), status_json["setup_token_required"].as_bool()), (StatusCode::OK, Some(true), Some(false)));
    assert!(auth.bootstrap_token().is_none(), "home env does not require a CLI bootstrap token");
    let (st, _, _) = send(&router, lan, Request::builder().uri("/api/v1/info").body(Body::empty()).unwrap()).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = send(&router, lan, Request::builder().method(Method::HEAD).uri(format!("/s/{stream_key}")).body(Body::empty()).unwrap()).await;
    assert_eq!(st, StatusCode::OK, "speaker stream URLs must never require cookies");

    // Direct phone /setup succeeds without a token in OPRY_ENV=home and locks immediately (409 on replay).
    let setup_body = json!({
        "username": "fixtureowner", "display_name": "Fixture Owner",
        "credential_kind": "password", "secret": "oak-opry-pass-123"
    });
    let (st, hdrs, body) = send(&router, lan, json_post("/auth/setup", setup_body.clone())).await;
    assert_eq!((st, body["status"].as_str()), (StatusCode::OK, Some("authenticated")));
    let set_cookie = hdrs[SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax") && !set_cookie.contains("Secure"));
    let cookie = extract_session_cookie(&hdrs);

    // Replay setup fails with 409; unauthenticated HTML now redirects to /signin.
    let (st, _, _) = send(&router, lan, json_post("/auth/setup", setup_body)).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, hdrs, _) = send(&router, lan, Request::builder().uri("/").body(Body::empty()).unwrap()).await;
    assert_eq!((st, hdrs[LOCATION].to_str().unwrap()), (StatusCode::SEE_OTHER, "/signin"));

    // Production mode requires the one-time CLI bootstrap token on /auth/setup.
    let prod_h = Harness::new();
    let (prod_router, prod_auth) = build_front(&prod_h, RuntimeEnv::Production, "", None);
    let (st, _, prod_status) = send(&prod_router, lan, Request::builder().uri("/auth/status").body(Body::empty()).unwrap()).await;
    assert_eq!((st, prod_status["setup_token_required"].as_bool()), (StatusCode::OK, Some(true)));
    let prod_tok = prod_auth.bootstrap_token().expect("production requires bootstrap token");
    let prod_body = |tok: &str| {
        json!({
            "token": tok, "username": "admin", "display_name": "Admin",
            "credential_kind": "password", "secret": "prod-opry-pass-123"
        })
    };
    let (st, _, _) = send(&prod_router, lan, json_post("/auth/setup", prod_body(""))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _, _) = send(&prod_router, lan, json_post("/auth/setup", prod_body("wrong-token"))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _, _) = send(&prod_router, lan, json_post("/auth/setup", prod_body(&prod_tok))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = send(&prod_router, lan, json_post("/auth/setup", prod_body(&prod_tok))).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Session cookie opens /api/v1/me and shows super_admin capability.
    let req = Request::builder().uri("/api/v1/me").header(COOKIE, &cookie).body(Body::empty()).unwrap();
    let (st, _, me) = send(&router, lan, req).await;
    assert_eq!((st, me["username"].as_str(), me["capabilities"]["super_admin"].as_bool()), (StatusCode::OK, Some("fixtureowner"), Some(true)));

    // Behind trusted proxy with X-Forwarded-Proto: https, Set-Cookie includes Secure.
    let login_req = Request::builder()
        .method(Method::POST)
        .uri("/auth/login")
        .header("x-forwarded-for", "192.168.1.42")
        .header("x-forwarded-proto", "https")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"username": "fixtureowner", "secret": "oak-opry-pass-123"}).to_string()))
        .unwrap();
    let (st, hdrs, _) = send(&router, proxy, login_req).await;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs[SET_COOKIE].to_str().unwrap().contains("; Secure"));

    // Logout revokes the session immediately.
    let logout_req = Request::builder().method(Method::POST).uri("/auth/logout").header(COOKIE, &cookie).body(Body::empty()).unwrap();
    assert_eq!(send(&router, lan, logout_req).await.0, StatusCode::NO_CONTENT);
    let req = Request::builder().uri("/api/v1/me").header(COOKIE, &cookie).body(Body::empty()).unwrap();
    assert_eq!(send(&router, lan, req).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pin_lockout_passwordless_profiles_and_mfa_oidc_stubs() {
    let h = Harness::new();
    let (router, auth) = build_front(&h, RuntimeEnv::Development, "", None);
    let lan: SocketAddr = "192.168.1.55:5000".parse().unwrap();

    // Seed a PIN user, a passwordless Library user, and an MFA-enrolled user.
    let now = Stamp::now();
    let pin_hash = opry::auth::password::hash_secret("2468").unwrap();
    let insert = |id: &str, name: &str, kind: CredentialKind, hash: Option<String>| {
        auth.db
            .insert_user(&UserRecord {
                id: id.into(),
                username: name.into(),
                display_name: name.into(),
                email: None,
                email_verified: false,
                is_super_admin: false,
                credential_kind: kind,
                credential_hash: hash,
                external_provider: None,
                external_subject: None,
                disabled: false,
                failed_attempts: 0,
                locked_until: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        auth.db.set_membership(id, DEFAULT_GROUP_ID, GroupRole::Library).unwrap();
    };
    let pw_hash = opry::auth::password::hash_secret("strong-password-1").unwrap();
    insert("u_pin", "alex", CredentialKind::Pin, Some(pin_hash.clone()));
    insert("u_kid", "sam", CredentialKind::None, None);
    insert("u_pw", "jordan", CredentialKind::Password, Some(pw_hash));
    insert("u_mfa", "taylor", CredentialKind::Pin, Some(pin_hash));
    auth.db
        .insert_mfa_factor(&MfaFactorRecord {
            id: "mfa_1".into(),
            user_id: "u_mfa".into(),
            kind: MfaKind::Totp,
            label: "Phone".into(),
            payload: "{}".into(),
            created_at: now,
        })
        .unwrap();

    // A signed-out phone must not be able to fetch household accounts, even on the home network.
    let (st, headers, body) = send(&router, lan, Request::builder().uri("/auth/profiles").body(Body::empty()).unwrap()).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(headers[LOCATION], "/signin");
    assert!(body.is_null());
    let (st, _, _) = send(&router, lan, Request::builder().uri("/api/v1/users").body(Body::empty()).unwrap()).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, status) = send(&router, lan, Request::builder().uri("/auth/status").body(Body::empty()).unwrap()).await;
    assert_eq!(st, StatusCode::OK);
    assert!(status.get("profiles").is_none());

    // Entering a username still works for both PIN and passwordless Library accounts.
    let (st, headers, login_body) = send(&router, lan, json_post("/auth/login", json!({"username": "alex", "secret": "2468"}))).await;
    assert_eq!((st, login_body["credential_kind"].as_str()), (StatusCode::OK, Some("pin")));
    let req = Request::builder().uri("/auth/profiles").header(COOKIE, extract_session_cookie(&headers)).body(Body::empty()).unwrap();
    assert_eq!(send(&router, lan, req).await.0, StatusCode::NOT_FOUND);
    let (st, _, login_body) = send(&router, lan, json_post("/auth/login", json!({"username": "sam"}))).await;
    assert_eq!((st, login_body["credential_kind"].as_str()), (StatusCode::OK, Some("none")));

    // 5 wrong PIN attempts lock out the account (429), refusing even the right PIN during lockout.
    for attempt in 1..=5 {
        let (st, _, _) = send(&router, lan, json_post("/auth/login", json!({"username": "alex", "secret": "9999"}))).await;
        assert_eq!(st, if attempt < 5 { StatusCode::UNAUTHORIZED } else { StatusCode::TOO_MANY_REQUESTS });
    }
    let (st, _, _) = send(&router, lan, json_post("/auth/login", json!({"username": "alex", "secret": "2468"}))).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "correct PIN must still be refused during lockout");

    // MFA-enrolled account gets two-step mfa_required response; MFA & OIDC endpoints answer 501.
    let (st, _, body) = send(&router, lan, json_post("/auth/login", json!({"username": "taylor", "secret": "2468"}))).await;
    assert_eq!((st, body["status"].as_str()), (StatusCode::OK, Some("mfa_required")));
    assert_eq!(body["methods"], json!(["totp"]));
    for (method, path) in [
        (Method::POST, "/auth/mfa/verify"),
        (Method::POST, "/auth/webauthn/begin"),
        (Method::POST, "/auth/webauthn/finish"),
        (Method::GET, "/auth/oidc/login"),
        (Method::GET, "/auth/oidc/callback"),
    ] {
        let req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").body(Body::from("{}")).unwrap();
        assert_eq!(send(&router, lan, req).await.0, StatusCode::NOT_IMPLEMENTED, "{path}");
    }
}

#[tokio::test]
async fn proxy_header_provider_trusts_only_configured_proxies() {
    let h = Harness::new();
    let (router, _) = build_front(&h, RuntimeEnv::Development, "10.0.0.1/32", Some("remote-user"));
    let trusted_proxy: SocketAddr = "10.0.0.1:4444".parse().unwrap();
    let untrusted_lan: SocketAddr = "192.168.1.99:4444".parse().unwrap();

    // Spoofed header from untrusted LAN peer is rejected (401).
    let spoof = Request::builder().uri("/api/v1/me").header("remote-user", "authelia_bob").body(Body::empty()).unwrap();
    assert_eq!(send(&router, untrusted_lan, spoof).await.0, StatusCode::UNAUTHORIZED);

    // Same header from configured trusted proxy signs in and auto-provisions the external user.
    let valid =
        Request::builder().uri("/api/v1/me").header("x-forwarded-for", "192.168.1.50").header("remote-user", "authelia_bob").body(Body::empty()).unwrap();
    let (st, _, me) = send(&router, trusted_proxy, valid).await;
    assert_eq!((st, me["username"].as_str(), me["is_super_admin"].as_bool()), (StatusCode::OK, Some("authelia_bob"), Some(false)));
}

#[tokio::test]
async fn cli_user_and_group_recovery_commands_work_offline_and_protect_last_super_admin() {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("opry-cli-users-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    let dir_str = dir.to_string_lossy().into_owned();
    let run = |args: &[&str]| {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let dir = dir_str.clone();
        async move {
            let env = |k: &str| if k == "OPRY_DATA_DIR" { Some(dir.clone()) } else { None };
            opry::cli::run(&env, &owned).await
        }
    };

    assert_eq!(run(&["group", "add", "Kids"]).await, 0);
    assert_eq!(run(&["user", "add", "owner", "--super-admin", "--password", "super-secret-123"]).await, 0);
    assert_eq!(run(&["user", "add", "kiddo", "--group", "Kids:library", "--no-password"]).await, 0);
    // Refuses passwordless for non-library role.
    assert_ne!(run(&["user", "add", "badadmin", "--group", "Kids:group_admin", "--no-password"]).await, 0);
    // Refuses deleting the last active super admin.
    assert_ne!(run(&["user", "rm", "owner"]).await, 0);
    // Password reset unlocks and rotates credential.
    assert_eq!(run(&["user", "reset", "owner", "--pin", "1357"]).await, 0);
    assert_eq!(run(&["user", "rm", "kiddo"]).await, 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn offline_recovery_accepts_one_piped_credential_without_printing_it() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    use opry::auth::password::{random_id, verify_secret};
    use opry::store::db::Db;

    let dir = std::env::temp_dir().join(random_id("opry-recovery").unwrap());
    std::fs::create_dir(&dir).unwrap();
    let run = |args: &[&str], input: &[u8]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_opry"));
        for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().to_ascii_uppercase().starts_with("OPRY_")) {
            cmd.env_remove(key);
        }
        cmd.env("OPRY_DATA_DIR", &dir).env("OPRY_ENV", "production").env("OPRY_AUTH_MODE", "required");
        let mut child = cmd.arg("user").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        for bytes in [&out.stdout, &out.stderr] {
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains("private-fixture") && !text.contains("837412"));
        }
        out.status.success()
    };
    let reset = ["reset", "admin", "--password-stdin"];
    assert!(run(&["add", "admin", "--super-admin", "--password-stdin"], b"private-fixture-first\n"));
    {
        let db = Db::open(&dir).unwrap();
        let mut admin = db.user_by_username("admin").unwrap().unwrap();
        admin.failed_attempts = 5;
        admin.locked_until = Some(Stamp(i64::MAX));
        db.update_user(&admin).unwrap();
    }
    let secret = "  private-fixture-\u{1f333}  ";
    assert!(run(&reset, format!("{secret}\r\n").as_bytes()));
    assert!(!run(&reset, b""));
    assert!(!run(&reset, b"private-fixture-first\nsecond\n"));
    assert!(!run(&reset, &[b'x'; 520]));
    assert!(!run(&reset, b"private-fixture-\xff"));
    assert!(!run(&["reset", "admin", "--password-stdin", "--no-password"], b"private-fixture-conflict"));
    assert!(!run(&["reset", "admin", "--pin-stdin"], b"837412"));
    assert!(run(&["add", "listener", "--pin-stdin"], b"837412"));
    {
        let db = Db::open(&dir).unwrap();
        let admin = db.user_by_username("admin").unwrap().unwrap();
        assert_eq!((admin.failed_attempts, admin.locked_until, admin.disabled), (0, None, false));
        let hash = |name| db.user_by_username(name).unwrap().unwrap().credential_hash.unwrap();
        assert!(verify_secret(secret, &hash("admin")));
        assert!(verify_secret("837412", &hash("listener")));
    }
    std::fs::remove_dir_all(dir).unwrap();
}
