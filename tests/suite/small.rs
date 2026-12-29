//! The small parts: sound format, keys, times, home addresses, settings and the state file.

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use opry::config;
use opry::homenet::{self, Policy, Prefix};
use opry::pcm::{self, Pace, Ring};
use opry::secret::Key;
use opry::stamp::Stamp;
use opry::store::{self, Kind, Store};

const MS: Duration = Duration::from_millis(1);

#[test]
fn bytes_for_is_whole_frames_and_does_not_overflow() {
    for (d, want) in [
        (Duration::ZERO, 0),
        (Duration::from_secs(1), 176_400),
        (20 * MS, 3528),
        (MS, 176), // 44.1 frames: rounded down to 44
        (Duration::from_secs(30 * 24 * 3600), 457_228_800_000),
        (Duration::from_secs(100 * 365 * 24 * 3600), 556_295_040_000_000), // a century
    ] {
        assert_eq!(pcm::bytes_for(d), want, "bytes_for({d:?})");
    }
}

#[test]
fn pace_keeps_real_time_and_skips_after_a_long_hold_up() {
    let second = pcm::bytes_for(Duration::from_secs(1));
    let mut pace = Pace::new(second);

    assert_eq!(pace.due(20 * MS), 3528);
    assert_eq!(pace.due(20 * MS), 0, "the same instant owes nothing more");
    // Uneven asks: what is owed always adds up to the time that passed.
    let total: usize = 3528 + [27, 81, 82, 420, 1020].into_iter().map(|ms| pace.due(ms * MS)).sum::<usize>();
    assert_eq!(total as u64, pcm::bytes_for(1020 * MS));
    // A minute's hold-up: one second is sent, the rest is skipped, and it does not come back.
    assert_eq!(pace.due(Duration::from_secs(61)) as u64, second);
    assert_eq!(pace.due(Duration::from_secs(61) + 20 * MS), 3528);
}

fn frames(n: usize, v: u8) -> Vec<u8> {
    vec![v; n * 4]
}

#[test]
fn ring_waits_for_its_cushion_then_gives_sound() {
    let ring = Ring::new(400, 40);
    let mut out = [9u8; 20];

    ring.write(&frames(5, 1)); // 20 bytes: under the cushion
    assert_eq!(ring.read(&mut out), 0);
    assert_eq!(out, [0u8; 20]);
    ring.write(&frames(5, 2)); // 40 bytes held now
    assert_eq!(ring.read(&mut out), 20);
    assert_eq!(out.to_vec(), frames(5, 1));
}

#[test]
fn ring_pads_with_silence_and_waits_again_after_running_dry() {
    let ring = Ring::new(400, 8);
    ring.write(&frames(3, 7));
    let mut out = [9u8; 20];

    assert_eq!(ring.read(&mut out), 12);
    assert_eq!(out.to_vec(), [frames(3, 7), vec![0; 8]].concat());
    ring.write(&frames(1, 9)); // under the cushion again
    assert_eq!(ring.read(&mut out), 0, "after running dry the ring gave sound before its cushion");
}

#[test]
fn ring_keeps_only_the_newest_sound() {
    let ring = Ring::new(16, 0);
    ring.write(&frames(3, 1));
    ring.write(&frames(3, 2)); // 24 bytes into 16: the two oldest frames go
    let mut out = [0u8; 16];
    assert_eq!(ring.read(&mut out), 16);
    assert_eq!(out.to_vec(), [frames(1, 1), frames(3, 2)].concat());

    ring.write(&frames(10, 5)); // one write larger than the ring
    assert_eq!(ring.read(&mut out), 16);
    assert_eq!(out.to_vec(), frames(4, 5));

    ring.write(&frames(4, 3));
    ring.reset();
    assert_eq!(ring.read(&mut out), 0, "reset left sound behind");
    assert_eq!(out, [0u8; 16]);
}

#[test]
fn a_key_never_prints_and_keeps_its_value_in_json() {
    let key = Key::generate().unwrap();
    assert_eq!(key.reveal().len(), 43, "a key is 32 random bytes in 43 characters");
    assert!(key.reveal().bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "a key must be safe in a URL");
    #[derive(Debug)]
    struct Holder {
        _key: Key,
    }
    let printed = format!("{key} {key:?} {:?} {:#?}", Holder { _key: key.clone() }, Some(&key));
    assert!(!printed.contains(key.reveal()), "printing shows the key: {printed}");
    assert_ne!(key.reveal(), Key::generate().unwrap().reveal());

    let json = serde_json::to_string(&Key::from_value("abc")).unwrap();
    assert_eq!(json, "\"abc\"");
    assert_eq!(serde_json::from_str::<Key>(&json).unwrap().reveal(), "abc");
}

#[test]
fn a_key_matches_only_itself() {
    let key = Key::from_value("right");
    assert!(key.matches("right") && !key.matches("wrong") && !key.matches("") && !key.matches("righ") && !key.matches("rightt"));
    assert!(!Key::default().matches(""), "an unset key must match nothing, not even an empty candidate");
    assert!(Key::default().is_unset() && !key.is_unset());
}

#[test]
fn times_are_written_and_read_as_rfc_3339() {
    for (secs, text) in [
        (0, "1970-01-01T00:00:00Z"),
        (951_782_400, "2000-02-29T00:00:00Z"),
        (1_700_000_000, "2023-11-14T22:13:20Z"),
        (1_795_435_200, "2026-11-23T12:00:00Z"),
        (4_102_444_799, "2099-12-31T23:59:59Z"),
        (-1, "1969-12-31T23:59:59Z"),
    ] {
        assert_eq!(Stamp(secs).to_string(), text);
        assert_eq!(Stamp::parse(text), Some(Stamp(secs)), "parse {text}");
    }
    for day in (0..40_000).step_by(37) {
        let stamp = Stamp(day * 86_400 + day % 86_400);
        assert_eq!(Stamp::parse(&stamp.to_string()), Some(stamp), "round trip of {stamp}");
    }
    for bad in [
        "",
        "2026-11-23",
        "2026-11-23T12:00:00",
        "2026-02-30T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-11-23T24:00:00Z",
        "2026-11-23 12:00:00Z",
        "+026-11-23T12:00:00Z",
    ] {
        assert_eq!(Stamp::parse(bad), None, "{bad:?} should be refused");
    }
    assert_eq!(serde_json::to_string(&Stamp(0)).unwrap(), "\"1970-01-01T00:00:00Z\"");
    assert!(serde_json::from_str::<Stamp>("\"yesterday\"").is_err());
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// A name, the peer, the X-Forwarded-For values, whether another forwarding header is there,
/// the address that should be found, and whether it is home.
type Case = (&'static str, &'static str, &'static [&'static str], bool, Option<&'static str>, bool);

#[test]
fn callers_are_judged_by_where_they_really_come_from() {
    let policy = Policy { trusted: homenet::parse_prefixes("172.18.0.2, 10.0.0.0/30").unwrap(), home: homenet::default_home() };
    let cases: [Case; 14] = [
        ("a speaker straight in", "192.168.1.20", &[], false, Some("192.168.1.20"), true),
        ("this machine", "127.0.0.1", &[], false, Some("127.0.0.1"), true),
        ("IPv6 at home", "fd00::5", &[], false, Some("fd00::5"), true),
        ("IPv4 in IPv6 clothing", "::ffff:192.168.1.20", &[], false, Some("192.168.1.20"), true),
        ("the internet straight in", "203.0.113.9", &[], false, Some("203.0.113.9"), false),
        ("a speaker through the proxy", "172.18.0.2", &["192.168.1.20"], false, Some("192.168.1.20"), true),
        ("the internet through the proxy", "172.18.0.2", &["203.0.113.9"], false, Some("203.0.113.9"), false),
        ("a forged first hop", "172.18.0.2", &["192.168.1.20, 203.0.113.9"], false, Some("203.0.113.9"), false),
        ("two trusted proxies in a row", "172.18.0.2", &["192.168.1.20", "10.0.0.1"], false, Some("192.168.1.20"), true),
        ("the proxy with no forwarded address", "172.18.0.2", &[], false, None, false),
        ("the proxy with rubbish", "172.18.0.2", &["not-an-address"], false, None, false),
        ("only proxies in the chain", "172.18.0.2", &["10.0.0.1"], false, None, false),
        ("a proxy nobody vouched for", "192.168.1.9", &["192.168.1.20"], false, None, false),
        ("a proxy nobody vouched for, other header", "192.168.1.9", &[], true, None, false),
    ];
    for (name, peer, forwarded, other, want, home) in cases {
        let caller = policy.caller(ip(peer), forwarded, other);
        assert_eq!(caller.home, home, "{name}: home");
        assert_eq!(caller.addr, want.map(ip), "{name}: address");
    }
}

#[test]
fn networks_are_parsed_and_masked() {
    let got = homenet::parse_prefixes(" 10.1.2.3/8 , fd00::1 ,, ").unwrap();
    assert_eq!(got.iter().map(Prefix::to_string).collect::<Vec<_>>(), ["10.0.0.0/8", "fd00::1/128"]);
    assert!(homenet::parse_prefixes("").unwrap().is_empty());
    for bad in ["10.0.0.0/8, home", "10.0.0.0/33", "fd00::/129", "10.0.0.0/x", "/8"] {
        assert!(homenet::parse_prefixes(bad).is_err(), "{bad:?} should be refused");
    }
    let all = Prefix::parse("0.0.0.0/0").unwrap();
    assert!(all.contains(ip("8.8.8.8")) && !all.contains(ip("::1")), "a network holds only its own kind of address");
    let lan = Prefix::parse("192.168.1.0/24").unwrap();
    assert!(lan.contains(ip("192.168.1.255")) && !lan.contains(ip("192.168.2.0")));
}

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |name| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
}

#[test]
fn defaults_keep_every_door_on_this_machine() {
    let cfg = config::from_env(&env(&[])).unwrap();
    for addr in [&cfg.front_addr, &cfg.api_addr, &cfg.roots_addr] {
        assert!(addr.starts_with("127.0.0.1:"), "a door listens on {addr} by default");
    }
    assert_eq!((cfg.data_dir, cfg.ffmpeg.as_str(), cfg.public_url.as_str()), (PathBuf::from("data"), "ffmpeg", ""));
    assert!(cfg.home.trusted.is_empty() && !cfg.home.home.is_empty());
    assert_eq!(cfg.browser_streams, 4, "the browser plays four recordings at once unless the installation says otherwise");
}

#[test]
fn settings_are_read_and_bad_ones_refused() {
    let cfg = config::from_env(&env(&[
        ("OPRY_DATA_DIR", "/srv/opry"),
        ("OPRY_FRONT_ADDR", "0.0.0.0:7460"),
        ("OPRY_ALLOW_LAN_NO_AUTH", "1"),
        ("OPRY_PUBLIC_URL", " https://opry.example.net/ "),
        ("OPRY_TRUSTED_PROXIES", "172.18.0.2"),
        ("OPRY_HOME_NETWORKS", "192.168.1.0/24"),
        ("OPRY_LOG_LEVEL", "debug"),
        ("OPRY_BROWSER_STREAMS", "6"),
        // An installation made for two browsers still starts: the second socket is no longer read.
        ("OPRY_BROWSER_SECOND_SOCKET", "/run/opry-view-2/browser.sock"),
    ]))
    .unwrap();
    assert_eq!(cfg.browser_streams, 6);
    assert_eq!((cfg.data_dir, cfg.front_addr.as_str(), cfg.public_url.as_str()), (PathBuf::from("/srv/opry"), "0.0.0.0:7460", "https://opry.example.net"));
    assert_eq!((cfg.home.trusted.len(), cfg.home.home.len(), cfg.home.home[0].to_string().as_str()), (1, 1, "192.168.1.0/24"));
    assert_eq!(cfg.log_level, tracing::Level::DEBUG);

    for (name, value) in [
        ("OPRY_PUBLIC_URL", "https://example.net/opry"),
        ("OPRY_PUBLIC_URL", "opry.example.net"),
        ("OPRY_PUBLIC_URL", "https://user@example.net"),
        ("OPRY_TRUSTED_PROXIES", "caddy"),
        ("OPRY_HOME_NETWORKS", "192.168.1.0/33"),
        ("OPRY_LOG_LEVEL", "loud"),
        ("OPRY_BROWSER_STREAMS", "0"),
        ("OPRY_BROWSER_STREAMS", "13"),
        ("OPRY_BROWSER_STREAMS", "several"),
    ] {
        assert!(config::from_env(&env(&[(name, value)])).is_err(), "{name}={value} was accepted");
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("opry-test-{name}-{}", Key::generate().unwrap().reveal()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_state_file_starts_with_fresh_keys_and_round_trips() {
    let dir = temp_dir("state").join("data");
    let (store, mut state) = Store::open(&dir).unwrap();
    assert!(!state.api_key.is_unset() && !state.roots_key.is_unset() && state.api_key.reveal() != state.roots_key.reveal());
    let (_, again) = Store::open(&dir).unwrap();
    assert_eq!((again.api_key.reveal(), again.roots_key.reveal()), (state.api_key.reveal(), state.roots_key.reveal()), "the keys changed on the second open");

    let at = Stamp(1_795_435_200);
    state.roots = vec![store::Root {
        id: "bedroom".into(),
        name: "Bedroom speaker".into(),
        kind: Kind::Receiver,
        enabled: true,
        created_at: at,
        library: None,
        catalog: None,
        catalog_issue: None,
    }];
    state.branches = vec![store::Branch {
        id: "b1".into(),
        root_id: "bedroom".into(),
        label: "Bedroom preset".into(),
        key: Key::from_value("k1"),
        created_at: at,
        speaker: None,
        book: None,
    }];
    store.save(&state).unwrap();

    let back = store::read(&dir).unwrap();
    assert_eq!(back.roots, state.roots);
    assert_eq!((back.branches.len(), back.branches[0].key.reveal(), back.branches[0].root_id.as_str()), (1, "k1", "bedroom"));
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n != "state.json").collect();
    assert!(left.is_empty(), "temporary files were left behind: {left:?}");
    std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}

#[test]
fn a_state_file_that_is_not_understood_is_left_alone() {
    for (name, content) in [("not-json", "{"), ("new-version", "{\"version\": 99, \"api_key\": \"a\", \"roots_key\": \"b\"}")] {
        let dir = temp_dir(name);
        std::fs::write(dir.join("state.json"), content).unwrap();
        assert!(Store::open(&dir).is_err(), "{name}: open succeeded; it must not overwrite a file it cannot read");
        assert_eq!(std::fs::read_to_string(dir.join("state.json")).unwrap(), content, "{name}: the file was changed");
        std::fs::remove_dir_all(&dir).unwrap();
    }
    let empty = temp_dir("none");
    assert_eq!(store::read(&empty).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    std::fs::remove_dir_all(&empty).unwrap();
}
