//! Listeners, sound, and what survives a restart.

use std::time::Duration;

use opry::store::Kind;
use opry::trunk::{Command, Error, Needs, RootReport, RootState};

use crate::common::{API_KEY, Harness, PUBLIC_URL, ROOTS_KEY, collect, drain, loud, sound};

const SECOND: Duration = Duration::from_secs(1);

#[tokio::test(start_paused = true)]
async fn sixteen_listeners_share_one_encoder_and_keep_it_when_another_is_refused() {
    let h = Harness::new();
    let root = h.root("Browser sound check");
    let (_, key) = h.branch(&root);
    let listeners: Vec<_> = (0..16).map(|_| h.attach(&key)).collect();
    assert!(h.trunk.attach(&key, "192.168.1.21").is_err());
    assert_eq!(h.encoders_started.load(std::sync::atomic::Ordering::Relaxed), 1);
    drop(listeners);
}

async fn wait(d: Duration) {
    tokio::time::sleep(d).await;
}

fn listening(h: &Harness) -> bool {
    h.trunk.snapshot().roots[0].branches[0].listener
}

#[tokio::test(start_paused = true)]
async fn several_speakers_play_one_address_together() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, token) = h.connect(&root, RootState::Paused);
    let mut kitchen = h.attach(&key);
    let mut bedroom = h.attach(&key);

    h.tick_after(3 * SECOND);
    assert_eq!(ctl.sent(), [Command::Play], "the root should be asked to play once, not once for each speaker");
    h.report(&root, token, RootState::Playing);
    // Both read at once: a speaker that stops reading for a second is let go.
    let (a, b) = tokio::join!(collect(&mut kitchen, SECOND), collect(&mut bedroom, SECOND));
    assert!(!a.is_empty() && !b.is_empty(), "both speakers should get the stream");

    drop(kitchen); // one speaker leaving does not pause the others
    h.tick_after(10 * SECOND);
    assert_eq!(ctl.sent(), [Command::Play]);
    assert!(!collect(&mut bedroom, SECOND).await.is_empty(), "the other speaker was cut off");

    drop(bedroom); // the last one leaving does
    h.tick_after(3 * SECOND);
    assert_eq!(ctl.sent(), [Command::Play, Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn a_short_visit_never_cuts_off_the_listener() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);
    let speaker = drain(h.attach(&key));

    drop(h.attach(&key)); // a health check: a short GET

    wait(4 * SECOND).await;
    assert!(!speaker.is_finished(), "a short visit cut off the speaker");
    h.tick_after(60 * SECOND);
    assert!(ctl.sent().is_empty(), "and it did not pause the root either");
}

#[tokio::test(start_paused = true)]
async fn a_listener_that_stops_reading_is_let_go_at_once() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);

    let mut listener = h.attach(&key); // never reads
    wait(3 * SECOND).await;

    assert!(!listening(&h), "a listener that never reads still counts as listening");
    h.tick_after(3 * SECOND);
    assert_eq!(ctl.sent(), [Command::Pause], "losing it should pause the root like any other loss");
    let mut left = 0;
    while listener.next().await.is_some() {
        left += 1;
    }
    assert!(left <= 40, "more than a second of stream was kept for a listener that fell behind: {left} chunks");
}

#[tokio::test(start_paused = true)]
async fn sound_reaches_the_listener_only_while_the_root_plays() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (_, token) = h.connect(&root, RootState::Paused);
    let sink = h.trunk.sound_sink(&root).unwrap();
    let feeding = tokio::spawn(async move {
        // The add-on sends sound all the time, whatever its state.
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        loop {
            tick.tick().await;
            sink.feed(&sound(3528));
        }
    });
    let mut listener = h.attach(&key);

    assert!(!loud(&collect(&mut listener, Duration::from_millis(400)).await), "sound passed while the root said it was paused");
    h.report(&root, token, RootState::Playing);
    assert!(loud(&collect(&mut listener, SECOND).await), "no sound passed while the root played");
    h.report(&root, token, RootState::Paused);
    collect(&mut listener, Duration::from_millis(300)).await; // what was already on its way
    assert!(!loud(&collect(&mut listener, Duration::from_millis(400)).await), "sound kept passing after the root paused");
    feeding.abort();
}

#[tokio::test(start_paused = true)]
async fn browser_audio_reaches_the_encoder_with_two_ticks_of_cushion() {
    let h = Harness::new();
    let root = h.trunk.add_root("Browser", Kind::Browser, None).unwrap().id;
    let (_, key) = h.branch(&root);
    let _control = h.connect(&root, RootState::Playing);
    let mut listener = h.attach(&key);
    let sink = h.trunk.sound_sink(&root).unwrap();
    let tick = sound(3528);
    sink.feed(&tick);
    assert!(!loud(&collect(&mut listener, Duration::from_millis(20)).await));
    sink.feed(&tick);
    assert!(loud(&collect(&mut listener, Duration::from_millis(40)).await), "the local browser audio stayed in the ring");
}

#[tokio::test(start_paused = true)]
async fn a_stream_keeps_real_time() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let mut listener = h.attach(&key);

    let heard = collect(&mut listener, 10 * SECOND).await.len();

    // The test encoder passes raw sound through: 176,400 bytes a second.
    let want = 10 * 176_400;
    assert!(heard.abs_diff(want) <= 2 * 3528, "ten seconds of stream held {heard} bytes, want about {want}");
}

#[tokio::test(start_paused = true)]
async fn a_newer_sound_connection_takes_over() {
    let h = Harness::new();
    let root = h.root("Library books");
    let older = h.trunk.sound_sink(&root).unwrap();
    let newer = h.trunk.sound_sink(&root).unwrap();

    assert!(!older.feed(&sound(4)), "the older sound connection may still feed");
    assert!(newer.feed(&sound(4)), "the newer sound connection may not feed");
}

#[tokio::test(start_paused = true)]
async fn removing_a_branch_lets_its_listener_go_and_kills_the_key() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);
    let listener = drain(h.attach(&key));

    h.trunk.remove_branch(&branch).unwrap();

    wait(SECOND).await;
    assert!(listener.is_finished(), "the listener was kept after its branch was removed");
    assert!(!h.trunk.has_key(&key), "the key still works");
    assert!(matches!(h.trunk.attach(&key, "192.168.1.20"), Err(Error::NotFound(_))));
    h.tick_after(3 * SECOND);
    assert_eq!(ctl.sent(), [Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn removing_a_root_removes_its_branches_and_closes_its_connection() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);
    let sink = h.trunk.sound_sink(&root).unwrap();
    let listener = drain(h.attach(&key));

    h.trunk.remove_root(&root).unwrap();

    wait(SECOND).await;
    assert!(listener.is_finished() && !h.trunk.has_key(&key), "the root's branch outlived it");
    assert!(ctl.closed(), "the root's control connection was left open");
    assert!(!sink.feed(&sound(4)), "the removed root may still feed sound");
    assert!(h.saved().roots.is_empty() && h.saved().branches.is_empty(), "saved state still holds it");
}

#[tokio::test(start_paused = true)]
async fn closing_the_trunk_ends_every_stream_and_connection() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);
    let listener = drain(h.attach(&key));

    h.trunk.close();

    wait(SECOND).await;
    assert!(listener.is_finished() && ctl.closed());
    assert!(matches!(h.trunk.attach(&key, "192.168.1.20"), Err(Error::Closed)));
}

#[tokio::test(start_paused = true)]
async fn state_survives_a_restart() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);

    let again = Harness::from_state(h.saved());

    assert!(again.trunk.has_key(&key), "the key did not survive a restart");
    let snapshot = again.trunk.snapshot();
    assert_eq!(snapshot.roots.len(), 1);
    assert_eq!((snapshot.roots[0].id.as_str(), snapshot.roots[0].branches[0].id.as_str()), (root.as_str(), branch.as_str()));
    assert!(again.trunk.check_api_key(API_KEY) && !again.trunk.check_api_key("") && !again.trunk.check_api_key("nope"));
    assert!(again.trunk.check_roots_key(ROOTS_KEY) && !again.trunk.check_roots_key(API_KEY));
}

#[tokio::test(start_paused = true)]
async fn the_snapshot_says_what_a_root_needs() {
    let h = Harness::new();
    let root = h.root("Library books");
    h.branch(&root);
    let view = || h.trunk.snapshot().roots.remove(0);

    let v = view();
    assert!(v.needs == Some(Needs::NotRunning) && !v.connected && v.state == RootState::Unknown, "with no add-on: {v:?}");
    let (_, token) = h.connect(&root, RootState::Nothing);
    let v = view();
    assert!(v.needs == Some(Needs::NothingToPlay) && v.connected, "with nothing to play: {v:?}");
    h.trunk.root_state(&root, token, RootReport { state: RootState::Playing, title: "A title", artist: "An artist" }).unwrap();
    let v = view();
    assert!(v.needs.is_none() && v.state == RootState::Playing && v.title == "A title" && v.artist == "An artist", "while playing: {v:?}");
    assert_eq!(v.can, [Command::Play, Command::Pause]);
    let address = &v.branches[0].address;
    assert_eq!(address.len(), format!("{PUBLIC_URL}/s/").len() + 8, "address = {address:?}");
}

#[tokio::test(start_paused = true)]
async fn names_and_ids() {
    let h = Harness::new();
    let first = h.trunk.add_root("  Library Books!  ", Kind::Browser, None).unwrap();
    assert_eq!((first.id.as_str(), first.name.as_str()), ("library-books", "Library Books!"));
    let second = h.trunk.add_root("Library books", Kind::Browser, None).unwrap();
    assert_eq!(second.id, "library-books-2");

    assert!(matches!(h.trunk.add_root("  ", Kind::Browser, None), Err(Error::Invalid(_))), "no name");
    assert!(matches!(h.trunk.add_root("Other", Kind::Tone, Some("library-books")), Err(Error::Invalid(_))), "a taken id");
    assert!(matches!(h.trunk.add_root("Other", Kind::Tone, Some("Library Books")), Err(Error::Invalid(_))), "a shouted id");
    assert!(matches!(h.trunk.add_branch("nowhere", "card"), Err(Error::NotFound(_))), "a branch on no root");
    assert!(Kind::parse("someservice").is_none(), "a kind says how sound arrives; it never names a service");
}
