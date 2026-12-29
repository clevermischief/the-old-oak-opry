//! The sound check: how a parent finds the best format a speaker plays.
//!
//! The check is one address a speaker is pointed at. Each fetch of it plays one format, best
//! first. Opry cannot hear a speaker, so a format is kept only when a phone's microphone heard
//! that turn's signal or a parent said they heard it. What is kept goes into the speaker's own
//! record (`registry`), with how it named itself while it was checked.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::registry::{EARLY, Registry, clip};
use super::{Error, State, Trunk};
use crate::encode::{self, Encoder, Format};
use crate::lock;
use crate::stamp::Stamp;
use crate::store::{KeptFormat, Proof};

/// A speaker that leaves a step early this many times running is taken to refuse it. Once may
/// be a speaker looking at an address before it plays it.
const REFUSALS: u32 = 2;
/// A check nobody goes on with is forgotten after this.
const IDLE: Duration = Duration::from_secs(600);
/// A phone may hear a speaker for this long after it left: it plays out what it holds.
const ECHO: Duration = Duration::from_secs(20);
const MOST_SAID: usize = 4;

/// Where one speaker's check stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Its next fetch plays this step.
    Waiting,
    /// The speaker is connected and is being sent this step.
    Playing,
    /// It left within seconds. That may have been a look before playing: the step is tried again.
    LeftEarly,
    /// It took the step, or was stopped part-way. Only a phone or a person can say what came out.
    Unanswered,
    /// It was heard on this step, and the format is kept.
    Passed,
    /// It was heard on no step. It stays on the format every speaker plays.
    NoneHeard,
}

/// One speaker's sound check, from its first look at the check address.
struct Check {
    said: Vec<String>,
    step: usize,       // which format of the ladder; past the end once none was heard
    early: u32,        // how many times running it left this step early
    turn: Option<u64>, // the fetch connected now
    came: Instant,
    last: Instant, // when anything last happened
    stage: Stage,
}

impl Check {
    fn format(&self) -> Option<Format> {
        Format::LADDER.get(self.step).copied()
    }

    /// This step was not heard: the next fetch plays the next one.
    fn refuse(&mut self) {
        self.step += 1;
        self.early = 0;
        self.stage = if self.step < Format::LADDER.len() { Stage::Waiting } else { Stage::NoneHeard };
    }

    /// A phone could be hearing this step now.
    fn audible(&self, now: Instant) -> bool {
        let played = matches!(self.stage, Stage::Playing | Stage::LeftEarly | Stage::Unanswered);
        played && (self.turn.is_some() || now.saturating_duration_since(self.last) <= ECHO)
    }
}

/// The checks under way. Nothing here is written down: what a check finds goes to the speaker.
#[derive(Default)]
pub(super) struct Formats {
    checks: HashMap<IpAddr, Check>,
}

impl Formats {
    /// Forgets the checks nobody went on with.
    pub(super) fn settle(&mut self, now: Instant) {
        self.checks.retain(|_, check| check.turn.is_some() || now.saturating_duration_since(check.last) <= IDLE);
    }

    /// The check a speaker's look or fetch belongs to: the one under way, or a new one.
    fn check(&mut self, speaker: IpAddr, said: &str, now: Instant) -> &mut Check {
        let over = |c: &Check| matches!(c.stage, Stage::Passed | Stage::NoneHeard) || (c.turn.is_none() && now.saturating_duration_since(c.last) > IDLE);
        if self.checks.get(&speaker).is_some_and(over) {
            self.checks.remove(&speaker);
        }
        let fresh = Check { said: Vec::new(), step: 0, early: 0, turn: None, came: now, last: now, stage: Stage::Waiting };
        let check = self.checks.entry(speaker).or_insert(fresh);
        let said = clip(said);
        if !check.said.contains(&said) && check.said.len() < MOST_SAID {
            check.said.push(said);
        }
        check
    }

    fn arrive(&mut self, speaker: IpAddr, said: &str, (now, token): (Instant, u64)) -> (Format, usize) {
        let check = self.check(speaker, said, now);
        (check.turn, check.came, check.last, check.stage) = (Some(token), now, now, Stage::Playing);
        (check.format().unwrap_or(Format::DEFAULT), check.step)
    }

    fn leave(&mut self, speaker: IpAddr, token: u64, through: bool, now: Instant) {
        let Some(check) = self.checks.get_mut(&speaker).filter(|c| c.turn == Some(token)) else { return };
        (check.turn, check.last) = (None, now);
        if check.stage != Stage::Playing {
            return; // answered while it played
        }
        if through || now.saturating_duration_since(check.came) >= EARLY {
            (check.early, check.stage) = (0, Stage::Unanswered);
            return;
        }
        check.early += 1;
        if check.early >= REFUSALS { check.refuse() } else { check.stage = Stage::LeftEarly }
    }

    /// The one speaker a phone can be hearing on this format.
    fn heard_on(&self, format: Format, now: Instant) -> Result<IpAddr, Error> {
        let mut playing = self.checks.iter().filter(|(_, c)| c.format() == Some(format) && c.audible(now)).map(|(speaker, _)| *speaker);
        match (playing.next(), playing.next()) {
            (Some(speaker), None) => Ok(speaker),
            (None, _) => Err(Error::Cannot("No speaker is playing that step of the sound check.".into())),
            _ => Err(Error::Cannot("Two speakers are playing the same step. Answer for each one by hand.".into())),
        }
    }

    fn pass(&mut self, known: &mut Registry, speaker: IpAddr, (proof, wall): (Proof, Stamp)) -> Result<(), Error> {
        let check = self.checks.get_mut(&speaker).ok_or_else(no_check)?;
        let played = matches!(check.stage, Stage::Playing | Stage::LeftEarly | Stage::Unanswered);
        let format = check.format().filter(|_| played).ok_or_else(|| Error::Cannot("Play the sound check on the speaker first.".into()))?;
        known.keep_format(speaker, &check.said, KeptFormat { format, proof, since: wall, short_browser_delay: false, lapsed: None }, wall)?;
        check.stage = Stage::Passed;
        tracing::info!(speaker = %speaker, format = format.as_str(), "a speaker passed its sound check");
        Ok(())
    }

    fn answer(&mut self, known: &mut Registry, speaker: IpAddr, (heard, wall): (bool, Stamp)) -> Result<(), Error> {
        if heard {
            return self.pass(known, speaker, (Proof::Told, wall));
        }
        let check = self.checks.get_mut(&speaker).filter(|c| c.format().is_some() && c.stage != Stage::Passed).ok_or_else(no_check)?;
        check.refuse();
        Ok(())
    }

    /// Ends a speaker's check. Reports whether it had one.
    pub(super) fn forget(&mut self, speaker: IpAddr) -> bool {
        self.checks.remove(&speaker).is_some()
    }

    /// The speakers playing a step now, with its format and number counted from one.
    pub(super) fn playing(&self) -> impl Iterator<Item = (IpAddr, Format, usize)> + '_ {
        self.checks.iter().filter(|(_, c)| c.turn.is_some()).filter_map(|(speaker, c)| Some((*speaker, c.format()?, c.step + 1)))
    }

    /// How a speaker playing a step named itself first.
    pub(super) fn said(&self, speaker: IpAddr) -> &str {
        self.checks.get(&speaker).and_then(|c| c.said.first()).map_or("", String::as_str)
    }
}

fn no_check() -> Error {
    Error::NotFound("That speaker has no sound check under way. Play the check address on it.".into())
}

/// The sound check, as the pages show it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SoundCheckView {
    /// The address a speaker is pointed at. It carries the household's remote key, so it goes
    /// only where the remote control addresses go.
    pub address: String,
    /// The speakers that have a format of their own, by address.
    pub speakers: Vec<KeptView>,
    /// The checks under way, the newest first.
    pub checks: Vec<CheckView>,
}

/// One speaker and what it is sent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeptView {
    pub addr: String,
    pub format: Format,
    pub proof: Proof,
    pub since: Stamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lapsed: Option<Stamp>,
}

/// One speaker's check.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckView {
    pub addr: String,
    /// The format of the step it is on. None once every step went unheard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
    /// The step, counted from one.
    pub step: usize,
    pub of: usize,
    pub stage: Stage,
    pub connected: bool,
}

impl State {
    fn sound_check_view(&self, address: String) -> SoundCheckView {
        let kept = |(addr, k): (IpAddr, KeptFormat)| KeptView { addr: addr.to_string(), format: k.format, proof: k.proof, since: k.since, lapsed: k.lapsed };
        let mut checks: Vec<(&IpAddr, &Check)> = self.formats.checks.iter().collect();
        checks.sort_by_key(|(speaker, check)| (std::cmp::Reverse(check.last), **speaker));
        let of = Format::LADDER.len();
        let check = |(speaker, c): (&IpAddr, &Check)| CheckView {
            addr: speaker.to_string(),
            format: c.format(),
            step: (c.step + 1).min(of),
            of,
            stage: c.stage,
            connected: c.turn.is_some(),
        };
        SoundCheckView { address, speakers: self.known.formats().map(kept).collect(), checks: checks.into_iter().map(check).collect() }
    }
}

/// One fetch of the check address, for as long as the speaker stays connected.
pub(crate) struct CheckTurn {
    trunk: Trunk,
    speaker: IpAddr,
    token: u64,
    through: bool,
    pub format: Format,
    /// The step, counted from nought.
    pub step: usize,
}

impl CheckTurn {
    /// The whole excerpt has been sent. Leaving after this is not leaving early.
    pub fn played_through(&mut self) {
        self.through = true;
    }

    /// Reports whether this turn's format has been kept for the speaker.
    pub fn passed(&self) -> bool {
        let st = lock(&self.trunk.inner.state);
        st.formats.checks.get(&self.speaker).is_some_and(|c| c.stage == Stage::Passed && c.format() == Some(self.format))
    }
}

impl Drop for CheckTurn {
    fn drop(&mut self) {
        let inner = &self.trunk.inner;
        lock(&inner.state).formats.leave(self.speaker, self.token, self.through, inner.clock.now());
        inner.notify();
    }
}

impl Trunk {
    /// The format the check address would play this speaker now. It starts nothing.
    pub(crate) fn check_peek(&self, speaker: IpAddr, said: &str) -> Format {
        let now = self.inner.clock.now();
        lock(&self.inner.state).formats.check(speaker, said, now).format().unwrap_or(Format::DEFAULT)
    }

    /// A speaker fetched the check address. The turn lasts until it is dropped.
    pub(crate) fn check_arrives(&self, speaker: IpAddr, said: &str) -> CheckTurn {
        let now = self.inner.clock.now();
        let (token, (format, step)) = {
            let mut st = lock(&self.inner.state);
            let token = st.next_id();
            (token, st.formats.arrive(speaker, said, (now, token)))
        };
        tracing::info!(speaker = %speaker, format = format.as_str(), "a speaker is playing the sound check");
        self.inner.notify();
        CheckTurn { trunk: self.clone(), speaker, token, through: false, format, step }
    }

    /// A phone's microphone heard the signal of this format's step come out of a speaker.
    pub fn check_heard(&self, format: Format) -> Result<SoundCheckView, Error> {
        let (now, wall) = (self.inner.clock.now(), self.inner.clock.wall());
        self.change_speakers(|st| {
            let speaker = st.formats.heard_on(format, now)?;
            st.formats.pass(&mut st.known, speaker, (Proof::Heard, wall))
        })?;
        Ok(self.sound_check())
    }

    /// A parent says whether the speaker played the step it is on. "No" moves it to the next.
    pub fn check_answer(&self, speaker: IpAddr, heard: bool) -> Result<SoundCheckView, Error> {
        let wall = self.inner.clock.wall();
        self.change_speakers(|st| st.formats.answer(&mut st.known, speaker, (heard, wall)))?;
        Ok(self.sound_check())
    }

    /// What each speaker is sent, and the checks under way.
    pub fn sound_check(&self) -> SoundCheckView {
        let st = lock(&self.inner.state);
        let address = format!("{}/s/{}/check.mp3", self.inner.public_url, st.check_key.reveal());
        st.sound_check_view(address)
    }

    /// Starts an encoder for one listener that is sent a format of its own.
    pub(crate) fn encoder(&self, format: Format) -> std::io::Result<Encoder> {
        (self.inner.encoder)(format)
    }

    /// Turns Opry's own ready-made prompts into raw sound.
    pub(crate) fn decoder(&self) -> encode::Decoder {
        self.inner.decoder.clone()
    }
}

#[cfg(test)]
mod tests;
