//! The speakers Opry has seen, each with the name a parent gave it and the format it is
//! sent.
//!
//! A speaker is known by its address on the home network and by how it names itself. When an
//! address that a parent has named, or given a format, asks in a new way, it may be another
//! device: until a parent says "it is the same speaker" the caller gets no name and the format
//! every speaker plays. Speakers nobody has named are kept for as many days as the household
//! keeps Activity, and only in memory when it keeps none.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{Error, State, Trunk};
use crate::encode::Format;
use crate::lock;
use crate::stamp::Stamp;
use crate::store::{KeptFormat, KnownSpeaker, Proof, SpeakerFormat};

/// The most speakers kept. A new one past this takes the place of the longest unseen speaker
/// nobody has named.
const MOST_SPEAKERS: usize = 64;
/// The most ways of naming itself kept for one speaker.
const MOST_SAID: usize = 4;
const MAX_SAID: usize = 160;
/// The longest name a parent may give, in characters.
pub const MAX_NAME: usize = 40;
/// A speaker that cannot play its format gives up sooner than this.
pub(super) const EARLY: Duration = Duration::from_secs(8);
/// This many short stays running, inside the window, take a speaker off its format.
const STRIKES: u32 = 4;
const STRIKE_WINDOW: Duration = Duration::from_secs(120);
/// A speaker's last request is written to the state file at most this often, in seconds.
const SEEN_EVERY: i64 = 300;
const DAY: i64 = 86_400;

/// Why a speaker with a format of its own was sent the one every speaker plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    /// It named itself in a way a parent has yet to confirm.
    Unconfirmed,
    /// It kept leaving its format within seconds.
    Lapsed,
    /// As many speakers as may have a format of their own were already playing.
    Busy,
    /// Its own encoder would not start.
    Failed,
}

struct Entry {
    said: Vec<String>,
    name: String,
    format: Option<KeptFormat>,
    seen: Option<Stamp>,
    written: Option<Stamp>, // the seen time last marked for the state file
    asking: Option<String>,
}

impl Entry {
    fn set_format(&mut self, mut kept: KeptFormat) {
        kept.short_browser_delay = self.format.is_some_and(|old| old.format == kept.format && old.short_browser_delay);
        self.format = Some(kept);
    }

    fn new(said: String, wall: Stamp) -> Self {
        Self { said: vec![said], name: String::new(), format: None, seen: Some(wall), written: None, asking: None }
    }

    /// A parent has named it or given it a format, so a stranger at its address matters.
    fn claimed(&self) -> bool {
        !self.name.is_empty() || self.format.is_some()
    }

    fn knows(&self, said: &str) -> bool {
        self.said.is_empty() || self.said.iter().any(|known| known == said)
    }

    fn learn(&mut self, said: String) {
        if !self.said.contains(&said) {
            if self.said.len() >= MOST_SAID {
                self.said.remove(0);
            }
            self.said.push(said);
        }
    }
}

/// The speakers, and the short stays that may take one off its format.
#[derive(Default)]
pub(super) struct Registry {
    speakers: BTreeMap<IpAddr, Entry>,
    strikes: HashMap<IpAddr, (u32, Instant)>,
    unsaved: bool,
}

/// One speaker, as the pages show it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpeakerView {
    pub addr: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// How it has named itself, oldest first.
    pub said: Vec<String>,
    /// A new way of naming itself that a parent has yet to confirm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<KeptFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<Stamp>,
}

impl Registry {
    /// Takes up what the state file held, and the first sound check's list.
    pub(super) fn new(saved: &[KnownSpeaker], legacy: &[SpeakerFormat]) -> Self {
        let mut registry = Self::default();
        let older = legacy.iter().cloned().map(SpeakerFormat::into_known);
        for known in saved.iter().cloned().chain(older).take(MOST_SPEAKERS) {
            let Ok(addr) = known.addr.parse::<IpAddr>() else { continue };
            let said = known.said.into_iter().map(|s| clip(&s)).take(MOST_SAID).collect();
            let entry = Entry { said, name: known.name, format: known.format, seen: known.seen, written: known.seen, asking: known.asking };
            registry.speakers.entry(addr).or_insert(entry);
        }
        registry.unsaved = !legacy.is_empty();
        registry
    }

    /// What the state file keeps: every speaker a parent named or gave a format, and the
    /// others seen within the days the household keeps. With no history, no time is written.
    pub(super) fn to_store(&self, days: u32, now: Stamp) -> Vec<KnownSpeaker> {
        let oldest = now.0 - i64::from(days) * DAY;
        let kept = |entry: &&Entry| entry.claimed() || (days > 0 && entry.seen.is_some_and(|seen| seen.0 >= oldest));
        let known = |(addr, entry): (&IpAddr, &Entry)| KnownSpeaker {
            addr: addr.to_string(),
            said: entry.said.clone(),
            name: entry.name.clone(),
            format: entry.format,
            seen: entry.seen.filter(|_| days > 0),
            asking: entry.asking.clone(),
        };
        self.speakers.iter().filter(|(_, entry)| kept(entry)).map(known).collect()
    }

    /// Reports, once, that the state file is behind.
    pub(super) fn take_unsaved(&mut self) -> bool {
        std::mem::take(&mut self.unsaved)
    }

    /// Forgets unnamed speakers not seen within the days the household keeps, or a day when it keeps none.
    pub(super) fn settle(&mut self, days: u32, now: Stamp) {
        let oldest = now.0 - i64::from(days.max(1)) * DAY;
        let before = self.speakers.len();
        self.speakers.retain(|_, entry| entry.claimed() || entry.seen.is_some_and(|seen| seen.0 >= oldest));
        self.unsaved |= self.speakers.len() != before;
    }

    /// A caller asked for an address. A new speaker is noted; a named one that names itself in
    /// a new way is asked about. Reports whether the pages have something new to show.
    pub(super) fn seen(&mut self, addr: IpAddr, said: &str, wall: Stamp) -> bool {
        let said = clip(said);
        let new = !self.speakers.contains_key(&addr);
        if new && !self.make_room() {
            return false;
        }
        let entry = self.speakers.entry(addr).or_insert_with(|| Entry::new(said.clone(), wall));
        let mut changed = new;
        if !entry.knows(&said) {
            if !entry.claimed() {
                entry.learn(said);
            } else if entry.asking.is_none() {
                tracing::info!(speaker = %addr, "a named speaker's address named itself in a new way");
                entry.asking = Some(said);
                changed = true;
            }
        }
        entry.seen = Some(wall);
        if changed || entry.written.is_none_or(|written| wall.0 - written.0 >= SEEN_EVERY) {
            entry.written = Some(wall);
            self.unsaved = true;
        }
        changed
    }

    /// The state file is behind again: a save failed.
    pub(super) fn mark_unsaved(&mut self) {
        self.unsaved = true;
    }

    /// Makes room for one more speaker, if it has to, by forgetting the longest unseen unnamed one.
    fn make_room(&mut self) -> bool {
        if self.speakers.len() < MOST_SPEAKERS {
            return true;
        }
        let oldest = self.speakers.iter().filter(|(_, entry)| !entry.claimed()).min_by_key(|(_, entry)| entry.seen).map(|(addr, _)| *addr);
        oldest.is_some_and(|addr| self.speakers.remove(&addr).is_some())
    }

    /// The speaker a caller is, if Opry recognises it: its address, named as it was before.
    fn known(&self, addr: IpAddr, said: &str) -> Option<&Entry> {
        self.speakers.get(&addr).filter(|entry| entry.knows(&clip(said)))
    }

    /// What a parent calls the speaker a caller is, or nothing.
    pub(super) fn name_for(&self, addr: Option<IpAddr>, said: &str) -> String {
        addr.and_then(|addr| self.known(addr, said)).map(|entry| entry.name.clone()).unwrap_or_default()
    }

    /// Whether a caller is at an address a parent is being asked about.
    pub(super) fn asking(&self, addr: Option<IpAddr>, said: &str) -> bool {
        addr.and_then(|addr| self.speakers.get(&addr)).is_some_and(|entry| entry.asking.as_deref() == Some(clip(said).as_str()))
    }

    /// The format a caller is sent, and why it is not its own when it has one.
    pub(super) fn offer(&self, addr: IpAddr, said: &str) -> (Format, Option<Fallback>) {
        let Some(entry) = self.speakers.get(&addr) else { return (Format::DEFAULT, None) };
        match entry.format {
            Some(kept) if kept.format == Format::DEFAULT => (Format::DEFAULT, None),
            Some(_) if !entry.knows(&clip(said)) => (Format::DEFAULT, Some(Fallback::Unconfirmed)),
            Some(kept) if kept.lapsed.is_some() => (Format::DEFAULT, Some(Fallback::Lapsed)),
            Some(kept) => (kept.format, None),
            None => (Format::DEFAULT, None),
        }
    }

    /// A listener that was sent a format of its own has left. A speaker that keeps leaving
    /// within seconds has stopped playing its format: it goes back to the one every speaker
    /// plays until a parent looks. One good stay clears the count.
    pub(super) fn stayed(&mut self, addr: Option<IpAddr>, stay: Duration, (now, wall): (Instant, Stamp)) {
        let Some(addr) = addr else { return };
        let Some(kept) = self.speakers.get_mut(&addr).and_then(|entry| entry.format.as_mut()) else { return };
        if kept.lapsed.is_some() || kept.format == Format::DEFAULT {
            return;
        }
        if stay >= EARLY {
            self.strikes.remove(&addr);
            return;
        }
        let (count, first) = self.strikes.entry(addr).or_insert((0, now));
        if now.saturating_duration_since(*first) > STRIKE_WINDOW {
            (*count, *first) = (0, now);
        }
        *count += 1;
        if *count >= STRIKES {
            kept.lapsed = Some(wall);
            self.strikes.remove(&addr);
            self.unsaved = true;
            tracing::warn!(speaker = %addr, "a speaker stopped staying on its format; it is sent the usual one until a parent looks");
        }
    }

    fn entry(&mut self, addr: IpAddr) -> Result<&mut Entry, Error> {
        self.speakers.get_mut(&addr).ok_or_else(|| Error::NotFound("Opry has not seen that speaker. Play any address on it first.".into()))
    }

    /// Keeps a format a speaker passed its check on. How it named itself during the check is
    /// how it is known from now on.
    pub(super) fn keep_format(&mut self, addr: IpAddr, said: &[String], format: KeptFormat, wall: Stamp) -> Result<(), Error> {
        if !self.speakers.contains_key(&addr) && !self.make_room() {
            return Err(Error::Cannot(format!("Opry keeps at most {MOST_SPEAKERS} speakers. Forget one first.")));
        }
        let first = said.first().cloned().unwrap_or_default();
        let entry = self.speakers.entry(addr).or_insert_with(|| Entry::new(first, wall));
        for one in said {
            entry.learn(clip(one));
        }
        if entry.asking.as_ref().is_some_and(|asking| entry.said.contains(asking)) {
            entry.asking = None;
        }
        entry.set_format(format);
        self.strikes.remove(&addr);
        self.unsaved = true;
        Ok(())
    }

    /// A parent picks a speaker's format by hand.
    pub(super) fn choose(&mut self, addr: IpAddr, format: Format, wall: Stamp) -> Result<(), Error> {
        self.entry(addr)?.set_format(KeptFormat { format, proof: Proof::Chosen, since: wall, short_browser_delay: false, lapsed: None });
        self.strikes.remove(&addr);
        self.unsaved = true;
        Ok(())
    }

    /// A parent names a speaker, renames it, or clears its name with an empty one.
    pub(super) fn rename(&mut self, addr: IpAddr, name: &str) -> Result<(), Error> {
        let name = checked_name(name)?;
        let taken = self.speakers.iter().any(|(other, entry)| *other != addr && !name.is_empty() && entry.name.to_lowercase() == name.to_lowercase());
        if taken {
            return Err(Error::Invalid("Another speaker already has that name.".into()));
        }
        self.entry(addr)?.name = name;
        self.unsaved = true;
        Ok(())
    }

    /// A parent answers "Is this still ...?". Yes: the speaker is known by its new self-name too.
    /// No: the address now belongs to another device, and the old speaker's name and format
    /// are forgotten with it.
    pub(super) fn same(&mut self, addr: IpAddr, same: bool, wall: Stamp) -> Result<(), Error> {
        let entry = self.entry(addr)?;
        let asking = entry.asking.take().ok_or_else(|| Error::Cannot("Opry has nothing to ask about that speaker.".into()))?;
        if same {
            entry.learn(asking);
        } else {
            *entry = Entry::new(asking, wall);
            self.strikes.remove(&addr);
        }
        self.unsaved = true;
        Ok(())
    }

    /// Forgets a speaker: its name, its format and how it named itself.
    pub(super) fn forget(&mut self, addr: IpAddr) -> bool {
        self.strikes.remove(&addr);
        let gone = self.speakers.remove(&addr).is_some();
        self.unsaved |= gone;
        gone
    }

    /// The speakers that have a format of their own.
    pub(super) fn formats(&self) -> impl Iterator<Item = (IpAddr, KeptFormat)> + '_ {
        self.speakers.iter().filter_map(|(addr, entry)| Some((*addr, entry.format?)))
    }

    /// Every speaker, named ones first, then by when each was last seen.
    pub(super) fn views(&self) -> Vec<SpeakerView> {
        let mut all: Vec<SpeakerView> = self
            .speakers
            .iter()
            .map(|(addr, entry)| SpeakerView {
                addr: addr.to_string(),
                name: entry.name.clone(),
                said: entry.said.clone(),
                asking: entry.asking.clone(),
                format: entry.format,
                seen: entry.seen,
            })
            .collect();
        all.sort_by(|a, b| {
            (a.name.is_empty(), &a.name.to_lowercase(), std::cmp::Reverse(a.seen)).cmp(&(b.name.is_empty(), &b.name.to_lowercase(), std::cmp::Reverse(b.seen)))
        });
        all
    }
}

impl Trunk {
    /// How long a caller stays before it counts as a recorded visit, speaker, or upstream session.
    pub(crate) fn stay(&self) -> Duration {
        self.inner.timings.visit_after
    }

    /// Notes a caller that stayed on an address. It starts nothing.
    pub(crate) fn seen(&self, speaker: IpAddr, said: &str) {
        let wall = self.inner.clock.wall();
        let changed = lock(&self.inner.state).known.seen(speaker, said, wall);
        if changed {
            self.inner.notify();
        }
    }

    /// The format a caller is sent, and why it is not its own when it has one: its own if it
    /// names itself as it did before, else the one every speaker plays.
    pub fn offer(&self, speaker: IpAddr, said: &str) -> (Format, Option<Fallback>) {
        lock(&self.inner.state).known.offer(speaker, said)
    }

    /// The format a caller is sent.
    pub fn format_for(&self, speaker: IpAddr, said: &str) -> Format {
        self.offer(speaker, said).0
    }

    pub(crate) fn countdown_tick_for(&self, speaker: IpAddr, said: &str, format: Format) -> Option<Duration> {
        lock(&self.inner.state)
            .known
            .known(speaker, said)
            .and_then(|entry| entry.format)
            .filter(|kept| kept.format == format && kept.lapsed.is_none() && kept.short_browser_delay)
            .and_then(|kept| kept.format.countdown_tick())
    }

    pub(crate) fn shorten_browser_delay(&self, speaker: IpAddr, shorten: bool) -> Result<Vec<SpeakerView>, Error> {
        self.change_speakers(|st| {
            let entry = st.known.entry(speaker)?;
            let kept = entry
                .format
                .as_mut()
                .filter(|f| f.format.countdown_tick().is_some() && f.lapsed.is_none())
                .ok_or_else(|| Error::Invalid("Choose WAV or MP3 at 320 kbit/s for this speaker first.".into()))?;
            kept.short_browser_delay = shorten;
            st.known.mark_unsaved();
            Ok(())
        })?;
        Ok(self.speakers())
    }

    /// Every speaker Opry has seen and keeps.
    pub fn speakers(&self) -> Vec<SpeakerView> {
        lock(&self.inner.state).known.views()
    }

    /// A parent names a speaker, renames it, or clears its name.
    pub fn name_speaker(&self, speaker: IpAddr, name: &str) -> Result<Vec<SpeakerView>, Error> {
        self.change_speakers(|st| {
            st.known.rename(speaker, name)?;
            if name.trim().is_empty() {
                st.direct.speakers.remove(&speaker);
                for set in st.direct.music_assignments.values_mut() {
                    set.speakers.remove(&speaker);
                }
                st.direct.profiles.remove(&speaker);
            }
            Ok(())
        })?;
        tracing::info!(speaker = %speaker, "a parent named a speaker");
        Ok(self.speakers())
    }

    /// A parent picks a speaker's format by hand.
    pub fn choose_format(&self, speaker: IpAddr, format: Format) -> Result<Vec<SpeakerView>, Error> {
        let wall = self.inner.clock.wall();
        self.change_speakers(|st| st.known.choose(speaker, format, wall))?;
        Ok(self.speakers())
    }

    /// A parent answers "Is this still ...?" for a speaker's address.
    pub fn same_speaker(&self, speaker: IpAddr, same: bool) -> Result<Vec<SpeakerView>, Error> {
        let wall = self.inner.clock.wall();
        self.change_speakers(|st| {
            st.known.same(speaker, same, wall)?;
            if !same {
                st.direct.speakers.remove(&speaker);
                for set in st.direct.music_assignments.values_mut() {
                    set.speakers.remove(&speaker);
                }
                st.direct.profiles.remove(&speaker);
            }
            Ok(())
        })?;
        Ok(self.speakers())
    }

    /// Forgets a speaker: its name, its format and its check. It is sent what every speaker plays.
    pub fn forget_speaker(&self, speaker: IpAddr) -> Result<Vec<SpeakerView>, Error> {
        self.change_speakers(|st| {
            st.direct.speakers.remove(&speaker);
            for set in st.direct.music_assignments.values_mut() {
                set.speakers.remove(&speaker);
            }
            st.direct.profiles.remove(&speaker);
            let (kept, checked) = (st.known.forget(speaker), st.formats.forget(speaker));
            if kept || checked { Ok(()) } else { Err(Error::NotFound("Opry has not seen that speaker.".into())) }
        })?;
        Ok(self.speakers())
    }

    /// Makes a change to the speakers and writes it down.
    pub(super) fn change_speakers(&self, change: impl FnOnce(&mut State) -> Result<(), Error>) -> Result<(), Error> {
        {
            let mut guard = lock(&self.inner.state);
            let st: &mut State = &mut guard;
            change(st)?;
            if st.known.take_unsaved()
                && let Err(e) = self.inner.save(st)
            {
                st.known.mark_unsaved(); // the next tick tries again
                return Err(e);
            }
        }
        self.inner.notify();
        Ok(())
    }
}

/// A name a parent typed, trimmed. Empty clears it.
fn checked_name(name: &str) -> Result<String, Error> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(Error::Invalid(format!("A speaker's name has at most {MAX_NAME} characters.")));
    }
    Ok(name)
}

/// Keeps what a speaker called itself to a sensible length without cutting a character in half.
pub(super) fn clip(said: &str) -> String {
    let mut end = said.len().min(MAX_SAID);
    while !said.is_char_boundary(end) {
        end -= 1;
    }
    said[..end].to_owned()
}

#[cfg(test)]
mod tests;
