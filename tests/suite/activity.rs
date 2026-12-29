//! Who listened, and when: what is kept, for how long, and what is not.

use std::time::Duration;

use opry::stamp::Stamp;
use opry::store;

use crate::common::Harness;

const SECOND: Duration = Duration::from_secs(1);
const DAY: Duration = Duration::from_secs(86_400);

#[tokio::test(start_paused = true)]
async fn a_listener_is_shown_while_it_listens_and_kept_after_it_leaves() {
    let h = Harness::new();
    let root = h.root("Kitchen radio");
    let (branch, key) = h.branch(&root);

    let listener = h.attach(&key);
    h.tick_after(60 * SECOND);
    let during = h.trunk.activity();
    assert_eq!((during.days, during.now.len(), during.past.len()), (30, 1, 0));
    let now = &during.now[0];
    assert_eq!(
        (now.branch_id.as_str(), now.label.as_str(), now.source.as_str(), now.from.as_str()),
        (branch.as_str(), "card", "Kitchen radio", "192.168.1.20")
    );

    drop(listener);
    h.tick_after(SECOND);
    let after = h.trunk.activity();
    assert!(after.now.is_empty(), "the listener left and is still shown as listening");
    let visit = &after.past[0];
    assert_eq!((visit.label.as_str(), visit.source.as_str(), visit.from.as_str()), ("card", "Kitchen radio", "192.168.1.20"));
    assert_eq!((visit.began, visit.ended.0 - visit.began.0), (now.since, 61), "a visit keeps when it began and when it ended");
    // It is in the state file, so it is still there after a restart.
    assert_eq!(h.saved().activity, after.past);
    let again = Harness::from_state(h.saved());
    assert_eq!(again.trunk.activity().past, after.past);
}

#[tokio::test(start_paused = true)]
async fn a_short_fetch_is_not_a_visit() {
    let h = Harness::new();
    let root = h.root("Kitchen radio");
    let (_, key) = h.branch(&root);

    let listener = h.attach(&key);
    h.tick_after(2 * SECOND);
    drop(listener); // a stream check
    h.tick_after(10 * SECOND);

    assert!(h.trunk.activity().past.is_empty(), "a fetch too short to start a root was kept as a visit");
    assert!(h.saved().activity.is_empty());
}

#[tokio::test(start_paused = true)]
async fn listeners_cut_off_when_an_address_is_removed_are_kept_too() {
    let h = Harness::new();
    let root = h.root("Kitchen radio");
    let (branch, key) = h.branch(&root);

    let _listener = h.attach(&key);
    h.tick_after(30 * SECOND);
    h.trunk.remove_branch(&branch).unwrap();
    h.tick_after(SECOND);

    let past = h.trunk.activity().past;
    assert_eq!(past.len(), 1, "the listener on a removed address left no visit");
    assert_eq!(past[0].ended.0 - past[0].began.0, 31);
}

#[tokio::test(start_paused = true)]
async fn visits_are_forgotten_after_the_days_the_household_keeps() {
    let h = Harness::keeping(Harness::new().saved(), 7);
    let root = h.root("Kitchen radio");
    let (_, key) = h.branch(&root);

    drop_after(&h, &key, 60);
    h.tick_after(6 * DAY);
    assert_eq!(h.trunk.activity().past.len(), 1, "a visit was forgotten before its days were up");
    drop_after(&h, &key, 60);
    h.tick_after(2 * DAY);

    let past = h.trunk.activity().past;
    assert_eq!(past.len(), 1, "a visit older than seven days is still kept");
    assert_eq!(h.saved().activity, past, "the state file still holds a forgotten visit");
}

#[tokio::test(start_paused = true)]
async fn keeping_no_days_keeps_nothing_and_forgets_what_was_kept() {
    let old = store::Visit {
        branch_id: "b1".into(),
        label: "card".into(),
        source: "Kitchen radio".into(),
        from: "192.168.1.20".into(),
        speaker: String::new(),
        began: Stamp(1_795_435_000),
        ended: Stamp(1_795_435_100),
    };
    let mut state = Harness::new().saved();
    state.activity = vec![old.clone()];
    assert_eq!(Harness::from_state(state.clone()).trunk.activity().past, vec![old], "thirty days must keep a visit of a minute ago");

    let h = Harness::keeping(state, 0);
    let root = h.root("Kitchen radio");
    let (_, key) = h.branch(&root);
    drop_after(&h, &key, 60);

    let seen = h.trunk.activity();
    assert_eq!((seen.days, seen.past.len()), (0, 0), "a household that keeps no history has one");
    assert!(h.saved().activity.is_empty(), "the state file still holds history");
    // Who is listening now is still shown: that is not history.
    let _listener = h.attach(&key);
    assert_eq!(h.trunk.activity().now.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_parent_chooses_the_days_and_the_choice_outlasts_the_installation() {
    let h = Harness::new();
    let root = h.root("Kitchen radio");
    let (_, key) = h.branch(&root);
    drop_after(&h, &key, 60);
    h.tick_after(10 * DAY);
    drop_after(&h, &key, 60);
    assert_eq!(h.trunk.activity().past.len(), 2);

    // Fewer days forgets what is older, at once and in the state file.
    let shorter = h.trunk.keep_activity(7).unwrap();
    assert_eq!((shorter.days, shorter.past.len()), (7, 1));
    assert_eq!((h.saved().activity_days, h.saved().activity.len()), (Some(7), 1));
    // An installation set to thirty days still keeps the seven the parent chose.
    assert_eq!(Harness::keeping(h.saved(), 30).trunk.activity().days, 7);

    assert_eq!(h.trunk.keep_activity(0).unwrap().past.len(), 0, "no history must forget what was kept");
    assert!(h.saved().activity.is_empty());
    assert_eq!(h.trunk.keep_activity(366).err(), Some(opry::trunk::Error::Invalid("history is kept for 0 to 365 days".into())));
    assert_eq!(h.trunk.activity().days, 0, "a refused choice changed the days");
}

/// Connects a listener, lets it stay, and lets it go.
fn drop_after(h: &Harness, key: &str, seconds: u64) {
    let listener = h.attach(key);
    h.tick_after(Duration::from_secs(seconds));
    drop(listener);
    h.tick_after(SECOND);
}
