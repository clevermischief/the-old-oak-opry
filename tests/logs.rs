//! Logs carry no keys and no titles.
//!
//! This test has a program to itself. It reads everything that is logged, and tests logging
//! from other threads at the same moment could make lines go missing.
#![allow(clippy::unwrap_used, dead_code)]

#[path = "suite/common.rs"]
mod common;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opry::trunk::{Hint, RootReport, RootState};

use common::{API_KEY, Harness, ROOTS_KEY, drain};

/// Collects everything logged while it is alive.
struct LogSink(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn logs_carry_no_keys_and_no_titles() {
    let logged = Arc::new(Mutex::new(Vec::new()));
    let sink = logged.clone();
    let subscriber = tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::TRACE).with_writer(move || LogSink(sink.clone())).finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let (_, token) = h.connect(&root, RootState::Paused);
    let listener = drain(h.attach(&key));
    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();
    h.trunk.root_state(&root, token, RootReport { state: RootState::Playing, title: "A Very Private Title", artist: "A Private Artist" }).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    listener.abort();
    let _ = listener.await;
    h.trunk.remove_branch(&branch).unwrap();
    h.trunk.remove_root(&root).unwrap();
    // A connected app: its key opens the catalog, and its label is a parent's own words.
    let (app, app_key) = h.trunk.add_app("A Private App Label", None).unwrap();
    assert!(h.trunk.grant_for(app_key.reveal()).is_some());
    h.trunk.remove_app(&app.id).unwrap();

    let logs = String::from_utf8(logged.lock().unwrap().clone()).unwrap();
    for line in
        ["root added", "branch added", "root connected", "listener attached", "root asked", "root state", "listener left", "branch removed", "root removed"]
            .into_iter()
            .chain(["a connected app was added", "a connected app was removed"])
    {
        assert!(logs.contains(line), "the log lacks {line:?}, so this test proves less than it should:\n{logs}");
    }
    for secret in [key.as_str(), "A Very Private Title", "A Private Artist", API_KEY, ROOTS_KEY, app_key.reveal(), "A Private App Label"] {
        assert!(!logs.contains(secret), "the log carries {secret:?}:\n{logs}");
    }
}

/// A library server on this machine: one book of two chapters, an account that may download.
async fn library_server() -> String {
    use axum::response::IntoResponse;
    let serve = |method: axum::http::Method, uri: axum::http::Uri| async move {
        match (method.as_str(), uri.path()) {
            ("GET", "/books/api/me") => axum::Json(serde_json::json!({"permissions": {"download": true}})).into_response(),
            ("GET", "/books/api/items/i1") => axum::Json(serde_json::json!({"media": {"duration": 40, "chapters": [
                {"title": "A Private Chapter", "start": 0}, {"title": "Another Private Chapter", "start": 20}],
                "tracks": [{"startOffset": 0, "duration": 20, "contentUrl": "/api/items/i1/file/1", "mimeType": "audio/mpeg", "metadata": {"size": 4}},
                           {"startOffset": 20, "duration": 20, "contentUrl": "/api/items/i1/file/2", "mimeType": "audio/mpeg", "metadata": {"size": 4}}]}}))
            .into_response(),
            ("GET", "/books/api/items/i1/file/1/download") => ([(axum::http::header::CONTENT_TYPE, "audio/mpeg")], vec![1u8; 4]).into_response(),
            // A page in place of the file, such as a sign-in page.
            ("GET", "/books/api/items/i1/file/2/download") => {
                ([(axum::http::header::CONTENT_TYPE, "text/html")], "<html>A Private Page</html>").into_response()
            }
            ("GET", "/books/api/me/progress/i1") => axum::http::StatusCode::NOT_FOUND.into_response(),
            ("POST", "/books/api/session/local-all") => axum::Json(serde_json::json!({"results": [{"success": true, "progressSynced": true}]})).into_response(),
            _ => axum::http::StatusCode::NOT_FOUND.into_response(),
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, axum::Router::new().fallback(serve)).await.unwrap() });
    format!("http://{address}/books/")
}

/// One listener on that server, holding one book.
fn household(server: &str) -> opry::store::State {
    use opry::secret::Key;
    use opry::store::direct::{Account, DirectLibrary, Recording};
    let mut direct = DirectLibrary::default();
    let account = Account {
        protocol: Default::default(),
        selected: Default::default(),
        form_post: false,
        server: server.to_owned(),
        user: "u".into(),
        label: "A Private Listener".into(),
        key: Key::from_value("a-private-library-key"),
        items: ["i1".to_owned()].into(),
        downloads: true,
    };
    direct.accounts.insert("sam".into(), account);
    let book = Recording {
        protocol: Default::default(),
        has_art: false,
        server: server.to_owned(),
        item: "i1".into(),
        title: "A Very Private Book".into(),
        details: Default::default(),
        key: Key::from_value("a-private-book-key"),
        personal: Default::default(),
        parts: None,
    };
    direct.books.insert("dbook1".into(), book);
    opry::store::State { direct, api_key: Key::from_value(API_KEY), ..Default::default() }
}

/// Copying a title's files and reporting listening log the app and the catalog's
/// id, never the title, its chapters, the library server's address, its key or the app's.
#[tokio::test]
async fn copies_and_reports_log_no_titles_addresses_or_keys() {
    use axum::body::Body;
    use axum::http::{Method, Request, header};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let logged = Arc::new(Mutex::new(Vec::new()));
    let sink = logged.clone();
    // Only Opry's own lines, as the program logs them: the HTTP client's are filtered out there.
    use tracing_subscriber::prelude::*;
    let output = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || LogSink(sink.clone()));
    let allowed = tracing_subscriber::filter::Targets::new().with_target("opry", tracing::Level::TRACE);
    let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(output.with_filter(allowed)));

    let server = library_server().await;
    let h = Harness::from_state(household(&server));
    let door = opry::api::router(opry::api::Door {
        trunk: h.trunk.clone(),
        version: "test".into(),
        public_url: common::PUBLIC_URL.into(),
        keep_alive: Duration::from_secs(20),
    });
    let (app, app_key) = h.trunk.add_app("A Private App Label", None).unwrap();
    let both = opry::trunk::apps::Switches { files: Some(true), listening: Some(true), ..Default::default() };
    h.trunk.change_app(&app.id, &app.label, None, both).unwrap();
    let call = |method: Method, path: String, body: Option<serde_json::Value>| {
        let mut request =
            Request::builder().method(method).uri(format!("/apps/v1{path}")).header(header::AUTHORIZATION, format!("Bearer {}", app_key.reveal()));
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let request = request.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let door = door.clone();
        async move { door.oneshot(request).await.unwrap().into_body().collect().await.unwrap().to_bytes() }
    };
    let listing: serde_json::Value = serde_json::from_slice(&call(Method::GET, "/items/dbook1/files".into(), None).await).unwrap();
    let file = listing["files"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(call(Method::GET, format!("/items/dbook1/files/{file}"), None).await.len(), 4);
    call(Method::GET, "/items/dbook1/files/f2".into(), None).await;
    let report = serde_json::json!({"id": "a-private-report", "listener": "sam", "started_at": "2026-12-05T18:00:00Z", "ended_at": "2026-12-05T18:00:10Z",
        "from_seconds": 0, "to_seconds": 10, "heard_seconds": 10, "finished_parts": [], "finished": false, "inferred": false});
    call(Method::POST, "/items/dbook1/listening".into(), Some(report)).await;
    for _ in 0..200 {
        if String::from_utf8_lossy(&logged.lock().unwrap()).contains("a listening report was written") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let logs = String::from_utf8(logged.lock().unwrap().clone()).unwrap();
    for line in [
        "a connected app read a title's files",
        "a connected app copied a file",
        "could not be read from its server reason=content of kind text",
        "a listening report was written at its source",
    ] {
        assert!(logs.contains(line), "the log lacks {line:?}, so this test proves less than it should:\n{logs}");
    }
    let address = server.trim_start_matches("http://").trim_end_matches("/books/");
    for secret in [
        "A Very Private Book",
        "A Private Chapter",
        "A Private Listener",
        "a-private-library-key",
        "a-private-book-key",
        app_key.reveal(),
        "A Private App Label",
        address,
        "/api/items",
        "a-private-report",
    ] {
        assert!(!logs.contains(secret), "the log carries {secret:?}:\n{logs}");
    }
}

/// Auth flows log only opaque user IDs — never usernames, emails, PINs, passwords, Argon2 hashes, or cookies.
#[tokio::test]
async fn auth_logs_carry_no_usernames_emails_secrets_or_cookies() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{Method, Request, header};
    use opry::auth::AuthService;
    use opry::config::RuntimeEnv;
    use opry::frontdoor::{self, AuthPolicy};
    use opry::homenet::{self, Policy};
    use opry::net::Peer;
    use opry::secret::Key;
    use std::net::SocketAddr;
    use tower::ServiceExt;

    let logged = Arc::new(Mutex::new(Vec::new()));
    let sink = logged.clone();
    let subscriber = tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::TRACE).with_writer(move || LogSink(sink.clone())).finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let h = Harness::new();
    let auth = Arc::new(AuthService::new(h.trunk.db().clone(), RuntimeEnv::Production, Vec::new(), None, None));
    let token = auth.bootstrap_token().unwrap();
    let home = Policy { trusted: Vec::new(), home: homenet::default_home() };
    let door = opry::api::Door { trunk: h.trunk.clone(), version: "test".into(), public_url: common::PUBLIC_URL.into(), keep_alive: Duration::from_secs(20) };
    let router = frontdoor::with_auth(h.trunk.clone(), home, door, None, AuthPolicy::RequiredWithService { api_key: Key::from_value(API_KEY), auth });
    let lan: SocketAddr = "192.168.1.44:5555".parse().unwrap();

    let post = |uri: &str, body: serde_json::Value| {
        let mut req =
            Request::builder().method(Method::POST).uri(uri).header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())).unwrap();
        req.extensions_mut().insert(ConnectInfo(Peer(lan)));
        req
    };

    let setup_res = router
        .clone()
        .oneshot(post(
            "/auth/setup",
            serde_json::json!({
                "token": token,
                "username": "secret_parent_user",
                "display_name": "Secret Parent",
                "email": "secret.parent@private.example",
                "credential_kind": "password",
                "secret": "test-parent-pass"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(setup_res.status(), axum::http::StatusCode::OK);
    let cookie_val = setup_res.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().split('=').nth(1).unwrap().to_owned();

    // Trigger 5 failed logins (lockout) and 1 bad setup attempt.
    for _ in 0..5 {
        let _ = router.clone().oneshot(post("/auth/login", serde_json::json!({"username": "secret_parent_user", "secret": "wrong-pin-test"}))).await.unwrap();
    }

    let logs = String::from_utf8(logged.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("initial super admin account created"), "expected auth log line:\n{logs}");
    assert!(logs.contains("account temporarily locked"), "expected lockout log line:\n{logs}");
    for secret in [
        "secret_parent_user",
        "Secret Parent",
        "secret.parent@private.example",
        "test-parent-pass",
        "wrong-pin-test",
        "$argon2id$",
        cookie_val.as_str(),
        token.as_str(),
    ] {
        assert!(!logs.contains(secret), "auth log leaked {secret:?}:\n{logs}");
    }
}
