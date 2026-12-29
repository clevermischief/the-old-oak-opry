//! Tests for multi-browser pool configuration, distinct `/s/<key>` URLs for the same title across
//! browser pools, valid opaque catalog source IDs, and strict pool lane isolation.

use std::collections::HashMap;

use opry::browser::{PoolConfig, ROOT, pool_lane_id, pool_primary_root};
use opry::config;
use opry::secret::Key;
use opry::stamp::Stamp;
use opry::store::{self, AudioLoan, Book, BookDetails, Edition, Kind, LibrarySetup, LoanCatalog, LoanChanges};
use opry::trunk::apps::Grant;
use opry::trunk::{Error, RootState};

use crate::common::Harness;

#[test]
fn browser_sockets_env_parses_multiple_pools_and_rejects_invalid_entries() {
    let env_map = |pairs: &[(&str, &str)]| -> HashMap<String, String> { pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect() };

    let valid = env_map(&[("OPRY_BROWSER_SOCKETS", "default=/run/a.sock:2,kids=/run/b.sock:1")]);
    let cfg = config::from_env(&|k| valid.get(k).cloned()).unwrap();
    assert_eq!(
        cfg.browser_pools,
        vec![
            PoolConfig { id: "default".into(), socket: "/run/a.sock".into(), lanes: 2 },
            PoolConfig { id: "kids".into(), socket: "/run/b.sock".into(), lanes: 1 },
        ]
    );
    assert_eq!(cfg.browser_socket.as_deref(), Some("/run/a.sock"));
    assert_eq!(cfg.browser_streams, 2);

    // Duplicate pool name fails closed.
    let dup = env_map(&[("OPRY_BROWSER_SOCKETS", "kids=/run/a.sock,kids=/run/b.sock")]);
    assert!(config::from_env(&|k| dup.get(k).cloned()).is_err());

    // Invalid pool name (hyphen / reserved 'trial' / uppercase symbol) fails closed.
    for bad in ["trial=/run/a.sock", "kid-room=/run/a.sock", "123=/run/a.sock", "kids=/run/a.sock:0", "kids=/run/a.sock:99"] {
        let m = env_map(&[("OPRY_BROWSER_SOCKETS", bad)]);
        assert!(config::from_env(&|k| m.get(k).cloned()).is_err(), "expected error for {bad}");
    }
}

fn two_pool_state() -> store::State {
    let setup = LibrarySetup {
        name: "Town Library".into(),
        welcome: "https://books.example/".into(),
        libraries: "https://books.example/cards".into(),
        loan_path: "/listen/".into(),
        catalog: None,
    };
    let catalog = LoanCatalog {
        visible_covers: None,
        card_colors: Vec::new(),
        libraries: Vec::new(),
        checked: Stamp(100),
        library: "Main".into(),
        total: 1,
        audiobooks: vec![AudioLoan {
            checkout: "c1".into(),
            recording: "rec-42".into(),
            title: "The Secret Garden".into(),
            due: "Due in 7 days".into(),
            detail_path: None,
            library: String::new(),
            cover: None,
        }],
        changes: LoanChanges::default(),
        card_art: None,
    };
    let edition = || Edition {
        files_page: None,
        no_files: None,
        page_check: None,
        chapters: Vec::new(),
        site: "https://books.example".into(),
        item: "rec-42".into(),
        last_copy: None,
        details: BookDetails::default(),
        music: None,
    };
    let kids_root = pool_primary_root("kids");
    let root = |id: String, name: &str, lib: Option<LibrarySetup>, cat: Option<LoanCatalog>| store::Root {
        id,
        name: name.into(),
        kind: Kind::Browser,
        enabled: true,
        created_at: Stamp(1),
        library: lib,
        catalog: cat,
        catalog_issue: None,
    };
    let branch = |id: &str, root_id: &str, label: &str, key: &str| store::Branch {
        id: id.into(),
        root_id: root_id.into(),
        label: label.into(),
        key: Key::from_value(key),
        created_at: Stamp(10),
        speaker: None,
        book: Some(Book { editions: vec![edition()] }),
    };
    store::State {
        version: 2,
        api_key: Key::from_value("test-api-key"),
        roots_key: Key::from_value("test-roots-key"),
        remote_key: Key::from_value("test-remote-key"),
        check_key: Key::from_value("test-check-key"),
        roots: vec![
            root(ROOT.into(), "Browser", Some(setup.clone()), Some(catalog.clone())),
            root(pool_lane_id("default", 2), "Browser stream 2", None, None),
            root(kids_root.clone(), "Browser (kids)", Some(setup), Some(catalog)),
        ],
        branches: vec![
            branch("b-default", ROOT, "The Secret Garden", "KEYDEFAULT0001"),
            branch("b-kids-1", &kids_root, "The Secret Garden", "KEYKIDS0000001"),
            branch("b-kids-2", &kids_root, "Another Kids Book", "KEYKIDS0000002"),
        ],
        ..Default::default()
    }
}

#[tokio::test]
async fn same_title_in_two_browser_pools_gets_distinct_stream_keys_and_isolated_lanes() {
    let kids_root = pool_primary_root("kids");
    let h = Harness::from_state(two_pool_state());
    h.trunk.configure_browser_pools(&[
        PoolConfig { id: "default".into(), socket: "/run/a.sock".into(), lanes: 2 },
        PoolConfig { id: "kids".into(), socket: "/run/b.sock".into(), lanes: 1 },
    ]);
    let _c1 = h.connect(ROOT, RootState::Paused);
    let _c2 = h.connect("browser-2", RootState::Paused);
    let _c3 = h.connect(&kids_root, RootState::Paused);

    // Connected apps catalog shows distinct, contract-valid source IDs and distinct stream URLs.
    let grant = Grant::everything();
    let sources = h.trunk.catalog_sources(&grant);
    let source_ids: Vec<&str> = sources.iter().map(|s| s.id.as_str()).collect();
    assert!(source_ids.contains(&"library"), "default pool source ID unchanged: {source_ids:?}");
    assert!(source_ids.contains(&"kids.library"), "kids pool source ID prefixed cleanly: {source_ids:?}");
    for id in &source_ids {
        assert!(id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b)), "invalid contract source id {id}");
    }

    let addr_default = h.trunk.catalog_address(&grant, "b-default", None).unwrap();
    let addr_kids = h.trunk.catalog_address(&grant, "b-kids-1", None).unwrap();
    assert_ne!(addr_default.url, addr_kids.url, "same title across two browsers must have distinct stream URLs");

    // Pool isolation counterexample: occupy kids pool's only lane, then try to attach a second kids title.
    let _kids_listener = h.attach("KEYKIDS0000001");
    let err = h.trunk.attach("KEYKIDS0000002", "192.168.1.30").err().expect("second kids title must not borrow default pool lanes");
    assert_eq!(err, Error::Cannot("All 1 browser streams are in use.".into()));

    // Default pool is unaffected and plays immediately.
    let _default_listener = h.attach("KEYDEFAULT0001");
}
