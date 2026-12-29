//! 4-role x 2-group authorization matrix, GroupAdmin anti-escalation counterexamples,
//! speaker group grants, and privacy-preserving cross-group "In use" occupancy.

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
use opry::browser::{PoolConfig, ROOT, pool_primary_root};
use opry::config::RuntimeEnv;
use opry::frontdoor::{self, AuthPolicy};
use opry::homenet::{self, Policy};
use opry::net::Peer;
use opry::secret::Key;
use opry::stamp::Stamp;
use opry::store::db::{CredentialKind, DEFAULT_GROUP_ID, GroupRecord, GroupRole, UserRecord};
use opry::store::{self, AudioLoan, Book, BookDetails, Edition, Kind, LibrarySetup, LoanCatalog, LoanChanges};
use opry::trunk::RootState;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{API_KEY, Harness, PUBLIC_URL, drain};

struct MatrixEnv {
    h: Harness,
    router: axum::Router,
    super_cookie: String,
    group_b_admin_cookie: String,
    group_b_int_cookie: String,
    group_b_lib_cookie: String,
    overlap_cookie: String,
    super_id: String,
    overlap_id: String,
    group_a_only_id: String,
    group_b_only_id: String,
}

async fn send(router: &axum::Router, cookie: &str, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let lan: SocketAddr = "192.168.1.80:5000".parse().unwrap();
    let mut b = Request::builder().method(method).uri(uri).header(COOKIE, cookie);
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let mut req = b.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string()))).unwrap();
    req.extensions_mut().insert(ConnectInfo(Peer(lan)));
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let raw = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

async fn login_cookie(router: &axum::Router, username: &str, secret: &str) -> String {
    let lan: SocketAddr = "192.168.1.80:5000".parse().unwrap();
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"username": username, "secret": secret}).to_string()))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo(Peer(lan)));
    let res = router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "login failed for {username}");
    res.headers()[SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_owned()
}

fn seed_user(auth: &AuthService, (id, username): (&str, &str), is_super: bool, hash: &str, groups: &[(&str, GroupRole)]) {
    let now = Stamp::now();
    auth.db
        .insert_user(&UserRecord {
            id: id.into(),
            username: username.into(),
            display_name: username.into(),
            email: None,
            email_verified: false,
            is_super_admin: is_super,
            credential_kind: CredentialKind::Password,
            credential_hash: Some(hash.into()),
            external_provider: None,
            external_subject: None,
            disabled: false,
            failed_attempts: 0,
            locked_until: None,
            created_at: now,
            updated_at: now,
        })
        .unwrap();
    for (gid, role) in groups {
        auth.db.set_membership(id, gid, *role).unwrap();
    }
}

fn matrix_state() -> store::State {
    let kids_root = pool_primary_root("kids");
    let setup = LibrarySetup {
        name: "Town Library".into(),
        welcome: "https://books.example/".into(),
        libraries: "https://books.example/cards".into(),
        loan_path: "/listen/".into(),
        catalog: None,
    };
    let ed = |item: &str| Edition {
        files_page: None,
        no_files: None,
        page_check: Some(serde_json::from_value(json!({"checked":Stamp(1), "page_unverified":true, "missing":[], "expected":[]})).unwrap()),
        chapters: Vec::new(),
        site: "https://books.example".into(),
        item: item.into(),
        last_copy: None,
        details: BookDetails::default(),
        music: None,
    };
    let catalog = |rec: &str, title: &str| LoanCatalog {
        visible_covers: None,
        card_colors: Vec::new(),
        libraries: Vec::new(),
        checked: Stamp(100),
        library: "Main".into(),
        total: 1,
        audiobooks: vec![AudioLoan {
            checkout: "c1".into(),
            recording: rec.into(),
            title: title.into(),
            due: "Due in 7 days".into(),
            detail_path: None,
            library: String::new(),
            cover: None,
        }],
        changes: LoanChanges::default(),
        card_art: None,
    };
    let root = |id: String, name: &str, lib: LibrarySetup, cat: LoanCatalog| store::Root {
        id,
        name: name.into(),
        kind: Kind::Browser,
        enabled: true,
        created_at: Stamp(1),
        library: Some(lib),
        catalog: Some(cat),
        catalog_issue: None,
    };
    let branch = |id: &str, root_id: &str, label: &str, key: &str, item: &str| store::Branch {
        id: id.into(),
        root_id: root_id.into(),
        label: label.into(),
        key: Key::from_value(key),
        created_at: Stamp(10),
        speaker: None,
        book: Some(Book { editions: vec![ed(item)] }),
    };
    store::State {
        version: 2,
        api_key: Key::from_value(API_KEY),
        roots_key: Key::from_value("test-roots-key"),
        remote_key: Key::from_value("test-remote-key"),
        check_key: Key::from_value("test-check-key"),
        roots: vec![
            root(ROOT.into(), "Browser", setup.clone(), catalog("a1", "Secret Adult Audiobook")),
            root(kids_root.clone(), "Browser (kids)", setup, catalog("k1", "Bedtime Fables")),
        ],
        branches: vec![
            branch("b-adult", ROOT, "Secret Adult Audiobook", "KEYADULT000001", "a1"),
            branch("b-kids", &kids_root, "Bedtime Fables", "KEYKIDS0000001", "k1"),
        ],
        ..Default::default()
    }
}

async fn setup_matrix() -> MatrixEnv {
    let kids_root = pool_primary_root("kids");
    let mut state = matrix_state();
    state.direct.accounts.insert(
        "adult-server".into(),
        store::direct::Account {
            protocol: store::direct::Protocol::Books,
            selected: Default::default(),
            form_post: false,
            server: "https://media.example".into(),
            user: "fixture".into(),
            label: "Private account".into(),
            key: Key::from_value("fixture-key"),
            items: Default::default(),
            downloads: false,
        },
    );
    let h = Harness::from_state(state);
    h.trunk.configure_browser_pools(&[
        PoolConfig { id: "default".into(), socket: "/run/a.sock".into(), lanes: 1 },
        PoolConfig { id: "kids".into(), socket: "/run/b.sock".into(), lanes: 1 },
    ]);
    let db = h.trunk.db();
    db.insert_group(&GroupRecord { id: "g_kids".into(), name: "Kids".into(), external_names: Vec::new(), created_at: Stamp::now() }).unwrap();
    db.set_group_browsers("g_kids", std::slice::from_ref(&kids_root)).unwrap();
    db.attach_group_direct_account(DEFAULT_GROUP_ID, "adult-server").unwrap();

    let auth = Arc::new(AuthService::new(db.clone(), RuntimeEnv::Development, Vec::new(), None, None));
    let hash = opry::auth::password::hash_secret("pass-123456").unwrap();
    seed_user(&auth, ("u_super", "super"), true, &hash, &[(DEFAULT_GROUP_ID, GroupRole::GroupAdmin)]);
    seed_user(&auth, ("u_b_admin", "b_admin"), false, &hash, &[("g_kids", GroupRole::GroupAdmin)]);
    seed_user(&auth, ("u_b_int", "b_int"), false, &hash, &[("g_kids", GroupRole::Integrations)]);
    seed_user(&auth, ("u_b_lib", "b_lib"), false, &hash, &[("g_kids", GroupRole::Library)]);
    seed_user(&auth, ("u_overlap", "overlap"), false, &hash, &[(DEFAULT_GROUP_ID, GroupRole::Library), ("g_kids", GroupRole::Library)]);
    seed_user(&auth, ("u_a_only", "a_only"), false, &hash, &[(DEFAULT_GROUP_ID, GroupRole::Library)]);
    seed_user(&auth, ("u_b_only", "b_only"), false, &hash, &[("g_kids", GroupRole::Library)]);

    let home = Policy { trusted: Vec::new(), home: homenet::default_home() };
    let door = Door { trunk: h.trunk.clone(), version: "test".into(), public_url: PUBLIC_URL.into(), keep_alive: Duration::from_secs(20) };
    let router = frontdoor::with_auth(
        h.trunk.clone(),
        home,
        door,
        Some("/run/a.sock".into()),
        AuthPolicy::RequiredWithService { api_key: Key::from_value(API_KEY), auth },
    );

    let super_cookie = login_cookie(&router, "super", "pass-123456").await;
    let group_b_admin_cookie = login_cookie(&router, "b_admin", "pass-123456").await;
    let group_b_int_cookie = login_cookie(&router, "b_int", "pass-123456").await;
    let group_b_lib_cookie = login_cookie(&router, "b_lib", "pass-123456").await;
    let overlap_cookie = login_cookie(&router, "overlap", "pass-123456").await;

    MatrixEnv {
        h,
        router,
        super_cookie,
        group_b_admin_cookie,
        group_b_int_cookie,
        group_b_lib_cookie,
        overlap_cookie,
        super_id: "u_super".into(),
        overlap_id: "u_overlap".into(),
        group_a_only_id: "u_a_only".into(),
        group_b_only_id: "u_b_only".into(),
    }
}

#[tokio::test]
async fn unavailable_pool_never_selects_another_signed_in_browser() {
    let env = setup_matrix().await;
    for (cookie, pool) in [(&env.super_cookie, "browser-missing"), (&env.group_b_int_cookie, "browser-trial")] {
        let url = format!("/api/integrations?session={pool}");
        let (code, _) = send(&env.router, cookie, Method::GET, &url, None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }
    for path in ["/api/browser/sites", "/api/v1/addresses"] {
        let (code, _) = send(&env.router, &env.group_b_lib_cookie, Method::GET, path, None).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn sign_out_ends_an_open_state_feed_before_the_next_update() {
    let env = setup_matrix().await;
    let mut request = Request::builder().uri("/api/v1/events").header(COOKIE, &env.super_cookie).body(Body::empty()).unwrap();
    let lan: SocketAddr = "192.168.1.80:5000".parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(Peer(lan)));
    let response = env.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    assert!(body.frame().await.unwrap().unwrap().is_data());
    assert_eq!(send(&env.router, &env.super_cookie, Method::POST, "/auth/logout", None).await.0, StatusCode::NO_CONTENT);
    env.h.trunk.add_root("After logout", Kind::Tone, None).unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(2), body.frame()).await.unwrap().is_none());
}

#[tokio::test]
async fn browser_metadata_respects_pool_membership_role_and_sign_out() {
    let env = setup_matrix().await;
    let get = |cookie, path| send(&env.router, cookie, Method::GET, path, None);
    let kids = &env.group_b_lib_cookie;
    let manager = &env.group_b_int_cookie;
    let tabs = "/api/browser/tabs?session=browser-kids";
    for path in ["/api/browser/tabs", "/api/browser/status", "/api/v1/streams", "/api/browser/tabs?session=browser-2"] {
        assert_eq!(get(manager, path).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(get(kids, tabs).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get(kids, "/api/browser/status?session=browser-kids").await.0, StatusCode::OK);
    assert_eq!(get(&env.overlap_cookie, "/api/browser/tabs").await.0, StatusCode::FORBIDDEN);
    assert_eq!(get(manager, tabs).await.0, StatusCode::OK);
    let (_, audio) = send(&env.router, &env.super_cookie, Method::PUT, "/api/browser/address", Some(json!({}))).await;
    let address = audio["address"].as_str().unwrap();
    assert!(get(&env.super_cookie, "/api/v1/roots").await.1.to_string().contains(address));
    let roots = get(&env.overlap_cookie, "/api/v1/roots").await.1.to_string();
    assert!(roots.contains("KEYADULT000001"));
    assert!(!roots.contains(address), "Library can listen to titles, but cannot monitor the shared browser");
    for (cookie, path) in [(kids, "/api/browser?session=browser-kids"), (manager, "/api/browser")] {
        assert_eq!(send(&env.router, cookie, Method::POST, path, Some(json!({"action":"wipe"}))).await.0, StatusCode::FORBIDDEN);
    }
    let _root = env.h.connect(ROOT, RootState::Playing);
    let _listener = drain(env.h.trunk.attach("KEYADULT000001", "192.168.1.50").unwrap());
    let sessions = "/api/browser/sessions";
    assert_eq!(get(&env.super_cookie, sessions).await.1[0]["id"], ROOT);
    assert_eq!(get(kids, sessions).await.1, json!([]));
    let (_, summary) = get(kids, "/api/integrations").await;
    assert_eq!(summary["book_page_issues"][0]["id"], "b-kids");
    assert!(!summary.to_string().contains("Secret Adult Audiobook"));
    let has_direct = |list: &Value| list["available"].as_array().unwrap().iter().any(|entry| entry["direct_api"] == true && entry["installed"] == true);
    assert!(!has_direct(&summary));
    assert!(has_direct(&get(&env.overlap_cookie, "/api/integrations").await.1));
    env.h.trunk.db().set_group_browsers("g_kids", &[]).unwrap();
    assert_eq!(get(manager, tabs).await.0, StatusCode::FORBIDDEN);
    assert!(get(kids, "/api/collection").await.1["library"].is_null());
    assert!(send(&env.router, manager, Method::POST, "/auth/logout", None).await.0.is_success());
    for path in [tabs, sessions, "/api/integrations"] {
        assert_eq!(get(manager, path).await.0, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn role_and_group_matrix_enforces_collection_browser_and_admin_boundaries() {
    let env = setup_matrix().await;

    // Collection scoping: Group B sees only Kids title; overlapping user sees BOTH; SuperAdmin sees BOTH.
    let (st, col_b) = send(&env.router, &env.group_b_lib_cookie, Method::GET, "/api/collection", None).await;
    assert_eq!(st, StatusCode::OK);
    let titles_b: Vec<&str> = col_b["titles"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap()).collect();
    assert_eq!(titles_b, vec!["Bedtime Fables"]);

    let (_, col_both) = send(&env.router, &env.overlap_cookie, Method::GET, "/api/collection", None).await;
    assert_eq!(col_both["titles"].as_array().unwrap().len(), 2);

    // Library role cannot touch browser view, integrations install, direct verify, apps, roots, or stream limits.
    for (method, uri, body) in [
        (Method::POST, "/api/browser?session=browser-kids", Some(json!({"action": "outline"}))),
        (Method::POST, "/api/direct/verify", Some(json!({"server": "http://127.0.0.1:9", "key": "k"}))),
        (Method::GET, "/api/v1/apps", None),
        (Method::POST, "/api/v1/roots", Some(json!({"name": "Tone", "kind": "tone"}))),
        (Method::PUT, "/api/v1/streams", Some(json!({"limit": 1}))),
        (Method::PUT, "/api/v1/activity", Some(json!({"days": 7}))),
        (Method::GET, "/api/v1/users", None),
    ] {
        let (st, _) = send(&env.router, &env.group_b_lib_cookie, method, uri, body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "Library must get 403 on {uri}");
    }

    // Group B Integrations user gets 403 on Group A's browser, apps, and admin endpoints,
    // and gets 200 on Sound Check & Speakers list.
    assert_eq!(
        send(&env.router, &env.group_b_int_cookie, Method::POST, "/api/browser?session=browser-trial", Some(json!({"action": "outline"}))).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(send(&env.router, &env.group_b_int_cookie, Method::GET, "/api/v1/apps", None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&env.router, &env.group_b_lib_cookie, Method::GET, "/api/v1/soundcheck", None).await.0, StatusCode::OK);
    assert_eq!(send(&env.router, &env.group_b_lib_cookie, Method::GET, "/api/v1/speakers", None).await.0, StatusCode::OK);
    // SuperAdmin succeeds on /api/v1/apps.
    assert_eq!(send(&env.router, &env.super_cookie, Method::GET, "/api/v1/apps", None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn rejected_account_edits_preserve_memberships_and_group_edits_keep_other_groups() {
    let env = setup_matrix().await;
    let db = env.h.trunk.db();
    let path = format!("/api/v1/users/{}", env.overlap_id);
    let before = db.memberships_for_user(&env.overlap_id).unwrap();
    assert_eq!(before.len(), 2);
    let invalid = json!({"display_name": "x".repeat(65), "memberships": []});
    assert_eq!(send(&env.router, &env.super_cookie, Method::PATCH, &path, Some(invalid)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(db.memberships_for_user(&env.overlap_id).unwrap(), before);

    let edit = json!({"memberships": [{"group_id":"g_kids", "role":"integrations"}]});
    assert_eq!(send(&env.router, &env.group_b_admin_cookie, Method::PATCH, &path, Some(edit)).await.0, StatusCode::NO_CONTENT);
    let after = db.memberships_for_user(&env.overlap_id).unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1].role, GroupRole::Integrations);
}

#[tokio::test]
async fn group_admin_anti_escalation_refuses_cross_group_and_super_admin_mutations() {
    let env = setup_matrix().await;

    // Group B admin sees ONLY users with a Group B membership (never Group A-only users).
    let (st, users) = send(&env.router, &env.group_b_admin_cookie, Method::GET, "/api/v1/users", None).await;
    assert_eq!(st, StatusCode::OK);
    let ids: Vec<&str> = users["users"].as_array().unwrap().iter().map(|u| u["id"].as_str().unwrap()).collect();
    assert!(!ids.contains(&env.group_a_only_id.as_str()), "Group B admin must not see Group A-only user");
    assert!(!ids.contains(&env.super_id.as_str()), "Group B admin must not see SuperAdmin");
    assert!(ids.contains(&env.group_b_only_id.as_str()));

    // Counterexample 1: Group B admin CANNOT promote anyone to SuperAdmin.
    let (st, _) = send(
        &env.router,
        &env.group_b_admin_cookie,
        Method::POST,
        "/api/v1/users",
        Some(json!({"username": "escalate", "is_super_admin": true, "credential_kind": "password", "secret": "password-1234", "memberships": [{"group_id": "g_kids", "role": "group_admin"}]})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Counterexample 2: Group B admin CANNOT reset or delete a SuperAdmin or an overlapping (Group A + B) user!
    for target in [&env.super_id, &env.overlap_id, &env.group_a_only_id] {
        let path = format!("/api/v1/users/{target}");
        let (st_patch, _) = send(&env.router, &env.group_b_admin_cookie, Method::PATCH, &path, Some(json!({"disabled": true}))).await;
        assert_eq!(st_patch, StatusCode::FORBIDDEN, "Group B admin must not disable {target}");
        let (st_del, _) = send(&env.router, &env.group_b_admin_cookie, Method::DELETE, &path, None).await;
        assert_eq!(st_del, StatusCode::FORBIDDEN, "Group B admin must not delete {target}");
    }

    // Counterexample 3: Group B admin CANNOT add a user to Group A.
    let (st, _) = send(
        &env.router,
        &env.group_b_admin_cookie,
        Method::POST,
        "/api/v1/users",
        Some(json!({"username": "sneaky", "credential_kind": "pin", "secret": "1234", "memberships": [{"group_id": DEFAULT_GROUP_ID, "role": "library"}]})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Allowed: Group B admin CAN reset and delete a Group B-only user!
    let b_only_path = format!("/api/v1/users/{}", env.group_b_only_id);
    assert_eq!(
        send(&env.router, &env.group_b_admin_cookie, Method::PATCH, &b_only_path, Some(json!({"credential_kind": "pin", "secret": "4321"}))).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(send(&env.router, &env.group_b_admin_cookie, Method::DELETE, &b_only_path, None).await.0, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn shared_speaker_shows_privacy_preserving_in_use_and_refuses_non_admin_disconnect() {
    let env = setup_matrix().await;
    let _c1 = env.h.connect(ROOT, RootState::Playing);

    // Register two speakers: 192.168.1.50 granted to BOTH groups, 192.168.1.60 granted to Group A only.
    let _shared_listener = drain(env.h.trunk.attach("KEYADULT000001", "192.168.1.50").unwrap());
    let _private_listener = drain(env.h.trunk.attach("KEYADULT000001", "192.168.1.60").unwrap());
    env.h.trunk.db().set_speaker_grants("192.168.1.50", &[DEFAULT_GROUP_ID.into(), "g_kids".into()]).unwrap();
    env.h.trunk.db().set_speaker_grants("192.168.1.60", &[DEFAULT_GROUP_ID.into()]).unwrap();

    // Also register both speakers in registry so /v1/speakers lists them.
    let _ = env.h.trunk.choose_format("192.168.1.50".parse().unwrap(), opry::encode::Format::Mp3);
    // Use soundcheck arrival to make speakers visible in registry.
    let _ = env.h.trunk.sound_check();

    // Group B user checks Activity: sees "In use" for 192.168.1.50, NEVER sees "Secret Adult Audiobook" or 192.168.1.60!
    let (st, act_b) = send(&env.router, &env.group_b_lib_cookie, Method::GET, "/api/v1/activity", None).await;
    assert_eq!(st, StatusCode::OK);
    let act_text = act_b.to_string();
    assert!(act_text.contains("In use"), "shared speaker should show privacy-preserving 'In use': {act_text}");
    assert!(!act_text.contains("Secret Adult Audiobook"), "must NEVER leak another group's title: {act_text}");
    assert!(!act_text.contains("192.168.1.60"), "must NEVER leak speaker not granted to Group B: {act_text}");

    // Group B user cannot rename or disconnect the shared speaker (403).
    assert_eq!(
        send(&env.router, &env.group_b_lib_cookie, Method::PUT, "/api/v1/speakers/192.168.1.50", Some(json!({"name": "Hijacked"}))).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(send(&env.router, &env.group_b_lib_cookie, Method::POST, "/api/v1/listeners/1/disconnect", Some(json!({}))).await.0, StatusCode::FORBIDDEN);

    // SuperAdmin sees full title and both speakers.
    let (st, act_super) = send(&env.router, &env.super_cookie, Method::GET, "/api/v1/activity", None).await;
    assert_eq!(st, StatusCode::OK);
    let super_text = act_super.to_string();
    assert!(super_text.contains("Secret Adult Audiobook") && super_text.contains("192.168.1.60"));
}
