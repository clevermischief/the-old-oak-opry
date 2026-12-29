//! Core public types for the trunk: errors, root states, commands, controller hints, timings,
//! control trait, and clock abstraction.

use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::stamp::Stamp;
use crate::{encode, store};

/// Why a call to the trunk failed. The doors turn these into replies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    NotFound(String),
    Invalid(String),
    Cannot(String),
    Closed,
    Internal(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(why) | Self::Invalid(why) | Self::Cannot(why) | Self::Internal(why) => f.write_str(why),
            Self::Closed => f.write_str("the trunk is closed"),
        }
    }
}

impl std::error::Error for Error {}

/// What a root says it is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RootState {
    Playing,
    Paused,
    /// Nothing is ready to play.
    Nothing,
    /// The add-on is away, or has not reported yet.
    Unknown,
}

/// What the trunk may ask of a root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Command {
    Play,
    Pause,
    Next,
    Previous,
}

impl Command {
    pub const ALL: [Self; 4] = [Self::Play, Self::Pause, Self::Next, Self::Previous];

    /// The word on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Next => "next",
            Self::Previous => "previous",
        }
    }

    /// Reads a command from a word.
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == word)
    }
}

/// What a controller says the speaker on a branch is doing. A controller is any program
/// that knows, such as a home-automation hub. Hints are optional: the trunk works without them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hint {
    Playing,
    Paused,
    Gone,
}

impl Hint {
    /// Reads a hint from a word.
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "playing" => Some(Self::Playing),
            "paused" => Some(Self::Paused),
            "gone" => Some(Self::Gone),
            _ => None,
        }
    }
}

/// The waits behind the rules.
#[derive(Clone, Copy, Debug)]
pub struct Timings {
    /// A listener must stay this long before it starts a root by itself. A short fetch,
    /// such as a stream check, never does.
    pub start_after: Duration,
    /// A listener must stay this long before it is recorded as an Activity visit, listed as a
    /// speaker, or opens an upstream direct listening session.
    pub visit_after: Duration,
    /// From losing the listener, or a hint that the speaker stopped, to pausing the root.
    pub pause_after: Duration,
    /// A root that plays with nobody listening is paused after this.
    pub idle_pause: Duration,
    /// How long a controller's "playing" stays good for starting a root.
    pub word_ttl: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            start_after: Duration::from_millis(750),
            visit_after: Duration::from_secs(3),
            pause_after: Duration::from_secs(3),
            idle_pause: Duration::from_secs(120),
            word_ttl: Duration::from_secs(120),
        }
    }
}

/// The trunk's end of a root's control connection.
pub trait Control: Send + Sync {
    /// Queues a command. It must not block.
    fn send(&self, cmd: Command) -> Result<(), String>;
    /// Ends the connection.
    fn close(&self);
}

/// Where the trunk reads the time. Tests move it by hand.
pub trait Clock: Send + Sync {
    /// The time the rules run on.
    fn now(&self) -> Instant;
    /// The time written into answers and the state file.
    fn wall(&self) -> Stamp;
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wall(&self) -> Stamp {
        Stamp::now()
    }
}

/// Writes the state file.
pub type SaveFn = Box<dyn Fn(&store::State) -> io::Result<()> + Send + Sync>;

/// What a trunk is built from.
pub struct Options {
    pub state: store::State,
    pub save: SaveFn,
    pub encoder: encode::Factory,
    /// Turns Opry's own prompts into raw sound, for a listener sent a format of its own.
    pub decoder: encode::Decoder,
    pub timings: Timings,
    /// The HTTPS name speakers use, without a trailing slash. May be empty.
    pub public_url: String,
    pub clock: Arc<dyn Clock>,
    /// How many days of finished visits are kept, until a parent chooses on the Settings page. Zero keeps none.
    pub activity_days: u32,
    /// How many browser streams this installation can play at once.
    pub browser_streams: u32,
}
