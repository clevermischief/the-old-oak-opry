use super::*;

const SPEAKER: &str = "10.0.0.7";
const SAID: &str = "player/1.0";

fn speaker() -> IpAddr {
    SPEAKER.parse().unwrap()
}

/// Plays one turn of the check and leaves after `stay`.
fn turn(formats: &mut Formats, at: Instant, stay: Duration, through: bool) -> Format {
    let (format, _) = formats.arrive(speaker(), SAID, (at, 1));
    formats.leave(speaker(), 1, through, at + stay);
    format
}

#[test]
fn nothing_is_kept_until_someone_hears_it() {
    let (mut formats, mut known, now) = (Formats::default(), Registry::default(), Instant::now());
    assert_eq!(turn(&mut formats, now, Duration::from_secs(40), true), Format::Flac);
    assert_eq!(formats.checks[&speaker()].stage, Stage::Unanswered);
    assert_eq!(known.offer(speaker(), SAID).0, Format::DEFAULT, "a speaker that only stayed was given a format");
    assert!(known.to_store(30, Stamp(5)).is_empty() && !known.take_unsaved());

    formats.answer(&mut known, speaker(), (true, Stamp(5))).unwrap();
    assert_eq!(known.offer(speaker(), SAID).0, Format::Flac);
    assert_eq!(known.offer("10.0.0.8".parse().unwrap(), SAID).0, Format::DEFAULT);
    let kept = &known.to_store(30, Stamp(5))[0];
    let format = kept.format.unwrap();
    assert_eq!((kept.addr.as_str(), format.proof, format.since, kept.said.as_slice()), (SPEAKER, Proof::Told, Stamp(5), [SAID.to_owned()].as_slice()));
    assert!(known.take_unsaved());
}

#[test]
fn one_early_leave_tries_the_step_again_and_two_move_on() {
    let (mut formats, mut known, now) = (Formats::default(), Registry::default(), Instant::now());
    let short = Duration::from_secs(1);
    assert_eq!(turn(&mut formats, now, short, false), Format::Flac);
    assert_eq!(formats.checks[&speaker()].stage, Stage::LeftEarly);
    assert_eq!(turn(&mut formats, now, short, false), Format::Flac, "one short look skipped a format");
    assert_eq!(formats.checks[&speaker()].stage, Stage::Waiting);
    assert_eq!(turn(&mut formats, now, Duration::from_secs(9), false), Format::Wav);
    assert_eq!(formats.checks[&speaker()].stage, Stage::Unanswered, "a speaker stopped by hand was taken to refuse");
    // A parent who heard nothing moves it on; the last step unheard ends the check.
    formats.answer(&mut known, speaker(), (false, Stamp(0))).unwrap();
    assert_eq!(turn(&mut formats, now, short, false), Format::Mp3High);
    assert!(formats.answer(&mut known, speaker(), (false, Stamp(0))).is_ok() && formats.answer(&mut known, speaker(), (false, Stamp(0))).is_ok());
    assert_eq!(formats.checks[&speaker()].stage, Stage::NoneHeard);
    assert!(formats.answer(&mut known, speaker(), (true, Stamp(0))).is_err() && known.views().is_empty());
    assert_eq!(turn(&mut formats, now, short, false), Format::Flac, "a check that ended did not start again from the top");
}

#[test]
fn a_phone_hears_only_the_step_that_is_playing() {
    let (mut formats, mut known, now) = (Formats::default(), Registry::default(), Instant::now());
    assert!(formats.heard_on(Format::Flac, now).is_err());
    formats.arrive(speaker(), SAID, (now, 1));
    assert!(formats.pass(&mut known, speaker(), (Proof::Heard, Stamp(0))).is_ok());
    formats.leave(speaker(), 1, false, now + Duration::from_secs(2));
    assert_eq!(formats.checks[&speaker()].stage, Stage::Passed, "leaving undid a pass");
    assert!(formats.heard_on(Format::Flac, now).is_err(), "a check that passed was heard again");

    let other: IpAddr = "10.0.0.9".parse().unwrap();
    formats.arrive(other, SAID, (now, 2));
    assert_eq!(formats.playing().collect::<Vec<_>>(), [(other, Format::Flac, 1)]);
    assert!(formats.heard_on(Format::Wav, now).is_err(), "the phone heard a step nobody is on");
    assert_eq!(formats.heard_on(Format::Flac, now).unwrap(), other);
    formats.leave(other, 2, true, now);
    assert!(formats.heard_on(Format::Flac, now + ECHO).is_ok() && formats.heard_on(Format::Flac, now + ECHO + Duration::from_secs(1)).is_err());
    // Two speakers on one step: the phone cannot tell which it hears.
    assert!(formats.forget(speaker()));
    formats.arrive(speaker(), SAID, (now, 3));
    formats.arrive(other, SAID, (now, 4));
    assert!(formats.heard_on(Format::Flac, now).is_err());
}

#[test]
fn a_pass_confirms_how_a_named_speaker_now_names_itself() {
    let (mut formats, mut known, now) = (Formats::default(), Registry::default(), Instant::now());
    known.seen(speaker(), SAID, Stamp(1));
    known.rename(speaker(), "Kitchen").unwrap();
    known.seen(speaker(), "player/2.0", Stamp(2));
    formats.arrive(speaker(), "player/2.0", (now, 1));
    formats.pass(&mut known, speaker(), (Proof::Heard, Stamp(3))).unwrap();
    assert_eq!((known.name_for(Some(speaker()), "player/2.0"), known.offer(speaker(), "player/2.0").0), ("Kitchen".into(), Format::Flac));
    assert_eq!(known.views()[0].asking, None, "the parent was still asked after the check settled it");
}

#[test]
fn checks_nobody_goes_on_with_are_forgotten() {
    let (mut formats, now) = (Formats::default(), Instant::now());
    formats.arrive(speaker(), SAID, (now, 1));
    formats.settle(now + IDLE + Duration::from_secs(1));
    assert_eq!(formats.checks.len(), 1, "a connected speaker's check was forgotten");
    formats.leave(speaker(), 1, true, now);
    formats.settle(now + IDLE + Duration::from_secs(1));
    assert!(formats.checks.is_empty() && !formats.forget(speaker()));
}
