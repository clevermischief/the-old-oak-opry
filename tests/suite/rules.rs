//! The play and pause rules.

use std::time::Duration;

use opry::trunk::{Command, Error, Hint, RootReport, RootState};

use crate::common::{Harness, Recorder, collect, loud, timings};

const SECOND: Duration = Duration::from_secs(1);

fn want_sent(ctl: &Recorder, want: &[Command]) {
    assert_eq!(ctl.sent(), want, "commands sent to the root");
}

// --- starting, with no controller at all ---

#[tokio::test(start_paused = true)]
async fn a_short_fetch_never_starts_a_root() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Paused);

    let mut listener = h.attach(&key);
    let heard = collect(&mut listener, Duration::from_millis(300)).await;
    h.tick_after(Duration::from_millis(500));
    drop(listener); // a stream check, or a speaker that changed its mind
    h.tick_after(10 * SECOND);

    want_sent(&ctl, &[]);
    assert!(!heard.is_empty(), "the listener got no bytes; it should get silence at once");
    assert!(!loud(&heard), "the listener heard sound from a paused root");
}

#[tokio::test(start_paused = true)]
async fn a_listener_that_stays_starts_the_root_once() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, token) = h.connect(&root, RootState::Paused);
    let _listener = h.attach(&key);

    h.tick_after(Duration::from_millis(500));
    want_sent(&ctl, &[]);
    h.tick_after(Duration::from_millis(300));
    want_sent(&ctl, &[Command::Play]);

    // A parent pauses the source while the speaker is still listening: the bridge does not argue.
    h.report(&root, token, RootState::Playing);
    h.report(&root, token, RootState::Paused);
    h.tick_after(60 * SECOND);
    want_sent(&ctl, &[Command::Play]);
}

#[tokio::test(start_paused = true)]
async fn a_root_that_comes_back_under_a_waiting_listener_is_asked_to_play() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let _listener = h.attach(&key);
    h.tick_after(10 * SECOND); // the listener has stayed, but the add-on is away

    let (ctl, token) = h.connect(&root, RootState::Paused);
    want_sent(&ctl, &[Command::Play]);

    h.report(&root, token, RootState::Paused); // a later report must not ask again
    h.tick_after(10 * SECOND);
    want_sent(&ctl, &[Command::Play]);
}

#[tokio::test(start_paused = true)]
async fn a_root_that_comes_back_under_a_new_listener_waits_for_it_to_stay() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let _listener = h.attach(&key);
    h.tick_after(Duration::from_millis(400));

    let (ctl, _) = h.connect(&root, RootState::Paused);
    want_sent(&ctl, &[]);
    h.tick_after(Duration::from_millis(400));
    want_sent(&ctl, &[Command::Play]);
}

#[tokio::test(start_paused = true)]
async fn start_after_starts_the_root_sooner_while_visit_after_still_guards_history() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Paused);
    let listener = h.attach(&key);

    // 750 ms starts the root, while a departure before 3 s still records no visit.
    h.tick_after(Duration::from_millis(800));
    want_sent(&ctl, &[Command::Play]);
    drop(listener);
    h.tick_after(SECOND);
    assert!(h.trunk.activity().past.is_empty(), "a stay shorter than visit_after recorded a visit");

    // Staying past 3 s records a finished visit.
    let listener = h.attach(&key);
    h.tick_after(Duration::from_secs(4));
    drop(listener);
    h.tick_after(SECOND);
    assert_eq!(h.trunk.activity().past.len(), 1);
}

// --- starting, with a controller's hints ---

#[tokio::test(start_paused = true)]
async fn a_controllers_hint_starts_the_root_at_once_and_only_once() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Paused);
    let _listener = h.attach(&key);

    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();
    want_sent(&ctl, &[Command::Play]); // no waiting for the listener to stay

    for _ in 0..3 {
        // A controller repeats "playing" while the speaker plays, and the listener stays on.
        h.tick_after(30 * SECOND);
        h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();
    }
    want_sent(&ctl, &[Command::Play]);
}

#[tokio::test(start_paused = true)]
async fn the_word_alone_starts_nothing_until_a_listener_arrives() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Paused);

    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();
    h.tick_after(10 * SECOND);
    want_sent(&ctl, &[]);

    let _listener = h.attach(&key);
    want_sent(&ctl, &[Command::Play]);
}

#[tokio::test(start_paused = true)]
async fn a_stale_word_adds_nothing_to_a_listener_that_stays() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Paused);
    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();

    h.clock.add(timings().word_ttl + SECOND);
    let _listener = h.attach(&key); // a fetch long after a controller last spoke
    want_sent(&ctl, &[]);

    h.tick_after(3 * SECOND); // it stayed, so it starts the root like any listener
    want_sent(&ctl, &[Command::Play]);
}

#[tokio::test(start_paused = true)]
async fn a_speaker_a_controller_says_has_stopped_does_not_start_the_root() {
    for hint in [Hint::Paused, Hint::Gone] {
        let h = Harness::new();
        let root = h.root("Library books");
        let (branch, key) = h.branch(&root);
        let (ctl, _) = h.connect(&root, RootState::Paused);
        let _listener = h.attach(&key);

        h.trunk.set_listening(&branch, hint, "Bedroom").unwrap();
        h.tick_after(10 * SECOND);

        want_sent(&ctl, &[]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_parents_pause_is_not_overruled_by_a_repeated_word() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let (ctl, token) = h.connect(&root, RootState::Paused);
    let _listener = h.attach(&key);
    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();
    h.report(&root, token, RootState::Playing);

    h.report(&root, token, RootState::Paused); // the parent paused it in the browser view
    h.tick_after(30 * SECOND);
    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();
    h.tick_after(30 * SECOND);

    want_sent(&ctl, &[Command::Play]);
}

#[tokio::test(start_paused = true)]
async fn a_root_that_comes_back_under_a_fresh_hint_is_asked_to_play() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let _listener = h.attach(&key);
    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap(); // nothing to ask yet: the add-on is away

    let (ctl, token) = h.connect(&root, RootState::Paused);
    want_sent(&ctl, &[Command::Play]);

    h.report(&root, token, RootState::Paused); // a later report must not ask again
    want_sent(&ctl, &[Command::Play]);
}

// --- pausing ---

#[tokio::test(start_paused = true)]
async fn a_root_still_starting_keeps_the_pause_planned_for_a_listener_who_left() {
    let h = Harness::new();
    let root = h.root("Kitchen");
    let (_, key) = h.branch(&root);
    let (ctl, token) = h.connect(&root, RootState::Nothing);
    let listener = h.attach(&key);
    h.tick_after(timings().start_after);
    want_sent(&ctl, &[Command::Play]);
    drop(listener);
    // On its way to playing the root says it is paused. That is not the pause the trunk planned.
    h.report(&root, token, RootState::Paused);
    h.report(&root, token, RootState::Playing);
    h.tick_after(timings().pause_after);
    want_sent(&ctl, &[Command::Play, Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn a_late_playing_report_keeps_the_departure_deadline() {
    let h = Harness::new();
    let root = h.root("Reading");
    let (_, key) = h.branch(&root);
    let (ctl, token) = h.connect(&root, RootState::Paused);
    let listener = h.attach(&key);
    h.tick_after(3 * SECOND);
    drop(listener);
    h.tick_after(SECOND);
    h.report(&root, token, RootState::Playing);
    h.tick_after(2 * SECOND);
    want_sent(&ctl, &[Command::Play, Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn losing_the_listener_pauses_the_root_after_three_seconds() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);
    let listener = h.attach(&key);

    drop(listener);
    h.tick_after(2 * SECOND);
    want_sent(&ctl, &[]);
    h.tick_after(SECOND);
    want_sent(&ctl, &[Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn a_listener_coming_back_in_time_cancels_the_pause() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);

    drop(h.attach(&key));
    h.clock.add(SECOND);
    let _back = h.attach(&key); // the speaker retried
    h.tick_after(10 * SECOND);

    want_sent(&ctl, &[]);
}

#[tokio::test(start_paused = true)]
async fn a_hint_that_the_speaker_stopped_pauses_the_root_even_with_a_listener() {
    for hint in [Hint::Paused, Hint::Gone] {
        let h = Harness::new();
        let root = h.root("Library books");
        let (branch, key) = h.branch(&root);
        let (ctl, _) = h.connect(&root, RootState::Playing);
        let _listener = h.attach(&key);

        h.trunk.set_listening(&branch, hint, "Bedroom").unwrap();
        h.tick_after(2 * SECOND);
        want_sent(&ctl, &[]);
        h.tick_after(SECOND);
        want_sent(&ctl, &[Command::Pause]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_listened_root_is_left_alone() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, key) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing);
    let _listener = h.attach(&key);

    h.tick_after(3600 * SECOND);

    want_sent(&ctl, &[]);
}

#[tokio::test(start_paused = true)]
async fn a_root_playing_to_nobody_is_paused_after_two_minutes() {
    let h = Harness::new();
    let root = h.root("Bedroom speaker");
    let (ctl, _) = h.connect(&root, RootState::Playing); // a phone started with no speaker listening

    h.tick_after(119 * SECOND);
    want_sent(&ctl, &[]);
    h.tick_after(SECOND);
    want_sent(&ctl, &[Command::Pause]);

    // It ignored the request and still plays to nobody: ask again, no more often than that.
    h.tick_after(119 * SECOND);
    want_sent(&ctl, &[Command::Pause]);
    h.tick_after(SECOND);
    want_sent(&ctl, &[Command::Pause, Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn a_stopped_speaker_never_heard_does_not_cut_setting_up_short() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, _) = h.branch(&root);
    let (ctl, _) = h.connect(&root, RootState::Playing); // a parent pressed play while setting up

    h.trunk.set_listening(&branch, Hint::Gone, "Bedroom").unwrap();
    h.tick_after(30 * SECOND);

    want_sent(&ctl, &[]);
}

// --- buttons and switches ---

#[tokio::test(start_paused = true)]
async fn commands_need_a_root_that_is_there_and_able() {
    let h = Harness::new();
    let root = h.root("Library books");

    assert!(matches!(h.trunk.command(&root, Command::Pause), Err(Error::Cannot(_))), "a root that is not running");
    let (ctl, _) = h.connect(&root, RootState::Playing);
    assert!(matches!(h.trunk.command(&root, Command::Next), Err(Error::Cannot(_))), "a command the root did not offer");
    assert!(matches!(h.trunk.command("nobody", Command::Pause), Err(Error::NotFound(_))), "no such root");
    h.trunk.command(&root, Command::Pause).unwrap();
    want_sent(&ctl, &[Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn switching_a_root_off_pauses_it_and_blocks_play() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (branch, key) = h.branch(&root);
    let (ctl, token) = h.connect(&root, RootState::Playing);

    h.trunk.update_root(&root, None, Some(false)).unwrap();
    want_sent(&ctl, &[Command::Pause]);
    h.report(&root, token, RootState::Paused);

    let _listener = h.attach(&key);
    h.trunk.set_listening(&branch, Hint::Playing, "Bedroom").unwrap();
    h.tick_after(10 * SECOND);
    assert!(matches!(h.trunk.command(&root, Command::Play), Err(Error::Cannot(_))), "play on a root that is switched off");
    want_sent(&ctl, &[Command::Pause]);
}

#[tokio::test(start_paused = true)]
async fn a_root_may_not_report_that_it_does_not_know() {
    let h = Harness::new();
    let root = h.root("Library books");
    let (_, token) = h.connect(&root, RootState::Paused);
    let stale = token + 1000;

    assert!(matches!(h.trunk.root_state(&root, token, RootReport::state(RootState::Unknown)), Err(Error::Invalid(_))));
    assert!(matches!(h.trunk.root_state(&root, stale, RootReport::state(RootState::Playing)), Err(Error::NotFound(_))));
    assert_eq!(h.trunk.snapshot().roots[0].state, RootState::Paused);
}
