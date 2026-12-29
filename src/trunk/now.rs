//! What is playing now: each active source, what Opry knows of its sound, and the
//! speakers taking it, with the name a parent gave each, the format it is sent and how fast it
//! reads. A title and an artist are shown live here and never kept.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use super::registry::Fallback;
use super::{Branch, Root, RootState, State};
use crate::encode::Format;
use crate::pcm;
use crate::stamp::Stamp;

/// One listener connected now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Listening {
    pub branch_id: String,
    pub label: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// What a parent calls that speaker.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub speaker: String,
    pub since: Stamp,
}

/// What Opry knows of a source's sound: the form it reaches the trunk in. What a service sent
/// to the browser before the browser decoded it is not known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sound {
    pub rate: u32,
    pub bits: u32,
    pub channels: u32,
}

const SOUND: Sound = Sound { rate: pcm::RATE, bits: 16, channels: pcm::CHANNELS };

/// One source that is playing or has a speaker on it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceNow {
    /// Empty for the sound check, which is Opry's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub root_id: String,
    /// How sound arrives: `tone`, `browser`, `receiver`, or `check` for the sound check.
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<RootState>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub codec: String,
    pub sound: Sound,
    pub speakers: Vec<SpeakerNow>,
}

/// What a speaker on a source is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Taking {
    /// It hears the source.
    Playing,
    /// It is connected and hears silence or a countdown until the source plays for it.
    Waiting,
    /// The household's remote is announcing its title and counting down.
    CountingDown,
    /// It is playing a step of the sound check.
    Checking,
}

/// One speaker on a source.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpeakerNow {
    /// Its connection, for a parent to end it. None while it counts down or plays the check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener: Option<u64>,
    pub from: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Its address belongs to a named speaker, but it named itself in a new way.
    #[serde(default)]
    pub asking: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch_id: String,
    /// The address it asked for.
    pub label: String,
    pub taking: Taking,
    /// The sound check's step, counted from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    pub format: Format,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<(u32, u8)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    /// How fast it has been reading, in kbit/s, once that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Stamp>,
}

impl State {
    /// Every listener connected now, longest first.
    pub(super) fn listening(&self) -> Vec<Listening> {
        let mut now = Vec::new();
        for branch in self.branches.values() {
            let Some(session) = branch.session.as_ref() else { continue };
            let source = self.source_name(&branch.def.root_id, branch.def.book_site());
            for slot in session.slots() {
                let from = slot.player.map(|ip| ip.to_string()).unwrap_or_default();
                let speaker = self.known.name_for(slot.player, slot.said);
                now.push(Listening {
                    branch_id: branch.def.id.clone(),
                    label: branch.def.label.clone(),
                    source: source.clone(),
                    from,
                    speaker,
                    since: slot.since,
                });
            }
        }
        now.sort_by_key(|listening| listening.since);
        now
    }

    /// The sources playing now or with a speaker on them, each with its speakers, and the sound
    /// check when a speaker is on it.
    pub(super) fn playing(&self) -> Vec<SourceNow> {
        let mut sources: BTreeMap<String, SourceNow> = BTreeMap::new();
        for branch in self.branches.values() {
            let Some(session) = branch.session.as_ref() else { continue };
            let Some(root) = self.roots.get(branch.root_id()) else { continue };
            let taking = if root.state == RootState::Playing && self.audible(branch) { Taking::Playing } else { Taking::Waiting };
            let source = sources.entry(root.def.id.clone()).or_insert_with(|| self.source_now(root, Some(branch)));
            for slot in session.slots() {
                let mut speaker = self.speaker_now(slot.player, slot.said, branch, taking);
                (speaker.listener, speaker.format, speaker.fallback, speaker.kbps, speaker.since) =
                    (Some(slot.id), slot.format, slot.fallback, slot.kbps, Some(slot.since));
                source.speakers.push(speaker);
            }
        }
        for waiting in self.waiting() {
            let Some(branch) = self.branches.get(waiting.branch) else { continue };
            let listening = branch.session.as_ref().is_some_and(|s| s.slots().any(|slot| slot.player == Some(waiting.player)));
            let Some(root) = self.roots.get(branch.root_id()).filter(|_| !listening) else { continue };
            let mut speaker = self.speaker_now(Some(waiting.player), waiting.said, branch, Taking::CountingDown);
            speaker.since = Some(waiting.came);
            sources.entry(root.def.id.clone()).or_insert_with(|| self.source_now(root, Some(branch))).speakers.push(speaker);
        }
        for root in self.roots.values().filter(|root| root.state == RootState::Playing) {
            sources.entry(root.def.id.clone()).or_insert_with(|| self.source_now(root, None));
        }
        let mut all: Vec<SourceNow> = sources.into_values().collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        for source in &mut all {
            source.speakers.sort_by_key(|speaker| speaker.since);
        }
        all.extend(self.checking());
        all
    }

    fn source_now(&self, root: &Root, branch: Option<&Branch>) -> SourceNow {
        let name = branch.map_or_else(|| root.def.name.clone(), |b| self.source_name(&root.def.id, b.def.book_site()));
        SourceNow {
            root_id: root.def.id.clone(),
            kind: root.def.kind.as_str().to_owned(),
            name,
            state: Some(root.state),
            title: root.title.clone(),
            artist: root.artist.clone(),
            codec: String::new(),
            sound: SOUND,
            speakers: Vec::new(),
        }
    }

    /// A speaker on an address, before what it is sent is filled in.
    fn speaker_now(&self, player: Option<IpAddr>, said: &str, branch: &Branch, taking: Taking) -> SpeakerNow {
        let (format, fallback) = player.map_or((Format::DEFAULT, None), |addr| self.known.offer(addr, said));
        SpeakerNow {
            listener: None,
            from: player.map(|ip| ip.to_string()).unwrap_or_default(),
            name: self.known.name_for(player, said),
            asking: self.known.asking(player, said),
            branch_id: branch.def.id.clone(),
            label: branch.def.label.clone(),
            taking,
            step: None,
            format,
            profile: None,
            fallback,
            kbps: None,
            since: None,
        }
    }

    /// The sound check, as a source of its own, while a speaker plays a step of it.
    fn checking(&self) -> Option<SourceNow> {
        let speakers: Vec<SpeakerNow> = self
            .formats
            .playing()
            .map(|(addr, format, step)| {
                let said = self.formats.said(addr);
                SpeakerNow {
                    listener: None,
                    from: addr.to_string(),
                    name: self.known.name_for(Some(addr), said),
                    asking: self.known.asking(Some(addr), said),
                    branch_id: String::new(),
                    label: "Sound check".to_owned(),
                    taking: Taking::Checking,
                    step: Some(step),
                    format,
                    profile: None,
                    fallback: None,
                    kbps: None,
                    since: None,
                }
            })
            .collect();
        let name = "Sound check".to_owned();
        (!speakers.is_empty()).then(|| SourceNow {
            root_id: String::new(),
            kind: "check".to_owned(),
            name,
            state: None,
            title: String::new(),
            artist: String::new(),
            codec: String::new(),
            sound: SOUND,
            speakers,
        })
    }
}
