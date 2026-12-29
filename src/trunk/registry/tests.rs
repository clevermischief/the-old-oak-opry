use super::*;

const SAID: &str = "player/1.0";

#[test]
fn saving_a_new_speaker_leaves_the_trunk_free_for_browser_audio() {
    use crate::trunk::{Inner, Options, SystemClock};
    use std::sync::{Arc, OnceLock, Weak};

    let owner = Arc::new(OnceLock::<Weak<Inner>>::new());
    let during_save = owner.clone();
    let written = Arc::new(OnceLock::new());
    let result = written.clone();
    let trunk = Trunk::new(Options {
        state: Default::default(),
        save: Box::new(move |state| {
            let inner = during_save.get().unwrap().upgrade().unwrap();
            // A disk sync may outlast the browser's deadline for acknowledging sound.
            assert!(inner.state.try_lock().is_ok(), "speaker save blocks the browser and the encoder");
            result.set(state.speakers.clone()).unwrap();
            Ok(())
        }),
        encoder: Arc::new(|_| Err(std::io::Error::other("no encoder in this test"))),
        decoder: crate::encode::no_decoder(),
        timings: Default::default(),
        public_url: String::new(),
        clock: Arc::new(SystemClock),
        activity_days: 30,
        browser_streams: 1,
    });
    owner.set(Arc::downgrade(&trunk.inner)).unwrap();
    trunk.seen(addr(7), SAID);
    trunk.tick(trunk.inner.clock.now());
    assert_eq!(written.get().unwrap()[0].addr, addr(7).to_string());
}

fn addr(last: u8) -> IpAddr {
    IpAddr::from([10, 0, 0, last])
}

fn kept(format: Format) -> KeptFormat {
    KeptFormat { format, proof: Proof::Heard, since: Stamp(1), short_browser_delay: false, lapsed: None }
}

#[test]
fn a_speaker_is_known_by_its_address_and_how_it_names_itself() {
    let mut known = Registry::default();
    assert!(known.seen(addr(7), SAID, Stamp(10)), "a new speaker was not reported");
    assert!(!known.seen(addr(7), SAID, Stamp(11)));
    known.rename(addr(7), "  Kitchen   speaker ").unwrap();
    known.keep_format(addr(7), &[SAID.to_owned()], kept(Format::Flac), Stamp(12)).unwrap();
    assert_eq!(known.name_for(Some(addr(7)), SAID), "Kitchen speaker");
    assert_eq!(known.offer(addr(7), SAID), (Format::Flac, None));

    // Another device, or the same speaker after an update: until a parent says, it is a stranger.
    assert!(known.seen(addr(7), "other/2.0", Stamp(20)), "the question was not reported");
    assert!(known.asking(Some(addr(7)), "other/2.0") && !known.asking(Some(addr(7)), SAID));
    assert_eq!(known.name_for(Some(addr(7)), "other/2.0"), "");
    assert_eq!(known.offer(addr(7), "other/2.0"), (Format::DEFAULT, Some(Fallback::Unconfirmed)));
    assert_eq!(known.offer(addr(7), SAID), (Format::Flac, None), "the speaker itself lost its format");
    assert!(!known.seen(addr(7), "third/3.0", Stamp(21)), "a second question replaced the first");
    assert_eq!(known.views()[0].asking.as_deref(), Some("other/2.0"));

    known.same(addr(7), true, Stamp(30)).unwrap();
    assert_eq!((known.name_for(Some(addr(7)), "other/2.0"), known.offer(addr(7), "other/2.0").0), ("Kitchen speaker".into(), Format::Flac));
    assert!(known.same(addr(7), true, Stamp(31)).is_err(), "answered a question nobody asked");
    // "No": the address is another device now, and the old speaker's name and format go.
    known.seen(addr(7), "tablet/9", Stamp(40));
    known.same(addr(7), false, Stamp(41)).unwrap();
    let view = &known.views()[0];
    assert_eq!((view.name.as_str(), view.format, view.said.as_slice()), ("", None, ["tablet/9".to_owned()].as_slice()));
}

#[test]
fn an_unnamed_speaker_learns_new_self_names_without_asking() {
    let mut known = Registry::default();
    for said in ["a", "b", "c", "d", "e"] {
        known.seen(addr(3), said, Stamp(1));
    }
    let view = &known.views()[0];
    assert_eq!((view.said.join(","), view.asking.clone()), ("b,c,d,e".to_owned(), None));
    assert_eq!(known.offer(addr(3), "zzz"), (Format::DEFAULT, None));
    known.seen(addr(3), &"x".repeat(500), Stamp(2));
    assert_eq!(known.views()[0].said.last().map(String::len), Some(160));
}

#[test]
fn names_are_checked_and_never_shared() {
    let mut known = Registry::default();
    assert!(known.rename(addr(1), "Kitchen").is_err(), "a speaker Opry never saw was named");
    known.seen(addr(1), SAID, Stamp(1));
    known.seen(addr(2), SAID, Stamp(1));
    known.rename(addr(1), "Kitchen").unwrap();
    assert!(matches!(known.rename(addr(2), "kitchen"), Err(Error::Invalid(_))), "two speakers share a name");
    assert!(known.rename(addr(2), &"n".repeat(MAX_NAME + 1)).is_err() && known.rename(addr(2), "a\u{7}b").is_err());
    known.rename(addr(2), &"n".repeat(MAX_NAME)).unwrap();
    known.rename(addr(1), "  ").unwrap();
    assert_eq!(known.name_for(Some(addr(1)), SAID), "", "an empty name did not clear it");
    assert_eq!(known.views()[0].addr, "10.0.0.2", "named speakers come first");
}

#[test]
fn unnamed_speakers_are_kept_for_the_days_activity_is_kept() {
    let mut known = Registry::default();
    let day = 86_400;
    known.seen(addr(1), SAID, Stamp(0));
    known.seen(addr(2), SAID, Stamp(9 * day));
    known.seen(addr(3), SAID, Stamp(0));
    known.rename(addr(3), "Bedroom").unwrap();
    let kept = |known: &Registry, days, now| known.to_store(days, Stamp(now)).into_iter().map(|k| (k.addr, k.seen.is_some())).collect::<Vec<_>>();
    assert_eq!(kept(&known, 30, 10 * day), [("10.0.0.1".into(), true), ("10.0.0.2".into(), true), ("10.0.0.3".into(), true)]);
    assert_eq!(kept(&known, 7, 10 * day), [("10.0.0.2".into(), true), ("10.0.0.3".into(), true)]);
    // No history: nobody's comings and goings are written down, and only named speakers are kept.
    assert_eq!(kept(&known, 0, 10 * day), [("10.0.0.3".into(), false)]);
    known.settle(7, Stamp(10 * day));
    assert_eq!(known.views().len(), 2, "an unnamed speaker outlived the days kept");
    known.settle(0, Stamp(11 * day));
    assert_eq!(known.views().len(), 1, "with no history an unnamed speaker outlived a day in memory");
}

#[test]
fn the_list_is_capped_by_forgetting_the_longest_unseen_unnamed_speaker() {
    let mut known = Registry::default();
    for n in 0..64u8 {
        known.seen(addr(n), SAID, Stamp(i64::from(n)));
    }
    known.rename(addr(0), "Oldest but named").unwrap();
    assert!(known.seen(addr(200), SAID, Stamp(100)));
    let addrs: Vec<String> = known.views().into_iter().map(|v| v.addr).collect();
    assert!(addrs.contains(&"10.0.0.0".to_owned()) && !addrs.contains(&"10.0.0.1".to_owned()) && addrs.len() == 64);
    for n in 0..64u8 {
        let _ = known.rename(addr(n), &format!("Speaker {n}"));
    }
    known.rename(addr(200), "Newest").unwrap();
    assert!(!known.seen(addr(201), SAID, Stamp(101)), "a 65th speaker was kept");
    assert!(known.keep_format(addr(201), &[], kept(Format::Wav), Stamp(1)).is_err());
}

#[test]
fn a_speaker_that_keeps_leaving_goes_back_to_the_usual_format() {
    let (mut known, now) = (Registry::default(), Instant::now());
    known.seen(addr(7), SAID, Stamp(1));
    known.keep_format(addr(7), &[SAID.to_owned()], kept(Format::Flac), Stamp(1)).unwrap();
    known.take_unsaved();
    let short = Duration::from_secs(2);
    for _ in 0..STRIKES - 1 {
        known.stayed(Some(addr(7)), short, (now, Stamp(9)));
    }
    known.stayed(Some(addr(7)), EARLY, (now, Stamp(9))); // one good stay clears the count
    for _ in 0..STRIKES - 1 {
        known.stayed(Some(addr(7)), short, (now, Stamp(9)));
    }
    assert_eq!(known.offer(addr(7), SAID), (Format::Flac, None));
    known.stayed(Some(addr(7)), short, (now, Stamp(9)));
    assert_eq!(known.offer(addr(7), SAID), (Format::DEFAULT, Some(Fallback::Lapsed)));
    assert_eq!(known.to_store(30, Stamp(10))[0].format.unwrap().lapsed, Some(Stamp(9)));
    assert!(known.take_unsaved());
    // Short stays spread out do not count.
    known.choose(addr(7), Format::Wav, Stamp(10)).unwrap();
    for n in 0..10u32 {
        known.stayed(Some(addr(7)), short, (now + STRIKE_WINDOW * n + Duration::from_secs(n.into()), Stamp(11)));
    }
    assert_eq!(known.offer(addr(7), SAID), (Format::Wav, None));
    assert_eq!(known.views()[0].format.unwrap().proof, Proof::Chosen);
    assert!(known.choose(addr(99), Format::Wav, Stamp(0)).is_err(), "a speaker Opry never saw was given a format");
}

#[test]
fn the_first_sound_checks_list_is_taken_up_and_written_the_new_way() {
    let legacy = SpeakerFormat { addr: "10.0.0.7".into(), said: vec![SAID.into()], format: Format::Wav, proof: Proof::Told, since: Stamp(5), lapsed: None };
    let mut known = Registry::new(&[], &[legacy]);
    assert!(known.take_unsaved(), "the list was taken up but not written the new way");
    assert_eq!(known.offer(addr(7), SAID), (Format::Wav, None));
    let saved = known.to_store(0, Stamp(6));
    let again = Registry::new(&saved, &[]);
    assert_eq!(again.views()[0].format.map(|k| (k.format, k.proof, k.since)), Some((Format::Wav, Proof::Told, Stamp(5))));
    assert!(Registry::new(&[KnownSpeaker { addr: "kitchen".into(), ..saved[0].clone() }], &[]).views().is_empty());
}
