use serde::{Deserialize, Serialize};

use super::Stamp;
use crate::encode::Format;

/// Why a speaker is sent the format it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    /// A phone's microphone heard the sound check's signal come out of the speaker.
    Heard,
    /// A parent said they heard the sound check.
    Told,
    /// A parent picked the format by hand.
    Chosen,
}

/// One speaker Opry has seen: its address on the home network, how it named itself, the
/// name a parent gave it and the format it is sent. It says what a speaker is and what it
/// plays, never what it played.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownSpeaker {
    pub addr: String,
    /// How the speaker named itself. A caller from the same address that names itself otherwise
    /// may be another device: it gets no name and the format every speaker plays until a parent
    /// says it is the same speaker.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub said: Vec<String>,
    /// What a parent calls it. Never logged.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<KeptFormat>,
    /// When it last asked for an address. Not written when the household keeps no history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<Stamp>,
    /// A new way of naming itself, seen at a named or checked speaker's address, that a parent
    /// has yet to confirm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asking: Option<String>,
}

/// The format kept for one speaker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptFormat {
    pub format: Format,
    pub proof: Proof,
    pub since: Stamp,
    /// Pace a new browser title's spoken introduction for this speaker.
    #[serde(default, alias = "short_wav", skip_serializing_if = "std::ops::Not::not")]
    pub short_browser_delay: bool,
    /// When the speaker stopped staying on this format. Until a parent looks, it is sent the
    /// format every speaker plays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lapsed: Option<Stamp>,
}

/// The first build of the sound check kept formats in a list of their own. It is read once,
/// into the speakers, and never written again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerFormat {
    pub addr: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub said: Vec<String>,
    pub format: Format,
    pub proof: Proof,
    pub since: Stamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lapsed: Option<Stamp>,
}

impl SpeakerFormat {
    /// The same speaker, as the speakers list keeps it.
    pub fn into_known(self) -> KnownSpeaker {
        let format = Some(KeptFormat { format: self.format, proof: self.proof, since: self.since, short_browser_delay: false, lapsed: self.lapsed });
        KnownSpeaker { addr: self.addr, said: self.said, name: String::new(), format, seen: None, asking: None }
    }
}
