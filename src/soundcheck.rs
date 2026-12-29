//! The sound check: what a speaker is sent when it plays the check address.
//!
//! One turn plays one format. It opens with that format's signal, three short bursts of two
//! tones, which a phone listening in the room can tell from every other step's. Then it says
//! which step it is and plays the same excerpt of music on every step, so that a lossless step
//! carries what real music will. The signal sounds once more, a sentence says how it went, and
//! the stream stays silent until the speaker leaves.

use std::f64::consts::TAU;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::{self, BoxStream};
use serde::{Deserialize, Serialize};

use crate::api::{Body, Door, Problem};
use crate::encode::{Decoder, Format};
use crate::guidance::Voice;
use crate::pcm::{self, Beat};
use crate::trunk::{CheckTurn, SoundCheckView};

/// Twenty-five seconds of dense stereo music as raw sound. `sound/README.md` says where it
/// came from. It is Opry's own test piece, not anything a household played.
static MUSIC: &[u8] = include_bytes!("../sound/check.pcm");

/// How many times the two tones sound, for how long, and the gap after each.
const BURSTS: u32 = 3;
const BURST: Duration = Duration::from_millis(240);
const GAP: Duration = Duration::from_millis(160);
/// Each burst rises and falls over this long, so it does not click.
const EDGE: f64 = 0.01;
/// How loud each tone is, where 1 is as loud as the format goes.
const LEVEL: f64 = 0.2;
/// Quiet ahead of the first signal, while a speaker starts to play.
const SETTLE: Duration = Duration::from_millis(400);

const COUNT: [&str; 4] = ["one", "two", "three", "four"];
const UNANSWERED: &str = "That was the sound check. If you heard the music, say so on your phone.";

/// The two tones, in hertz, that mark a format's step. No tone is close to another, or to
/// twice another, so a small speaker's distortion cannot turn one step's signal into another's.
pub fn tones(format: Format) -> [u32; 2] {
    match format {
        Format::Flac => [1050, 1650],
        Format::Wav => [1200, 1800],
        Format::Mp3High => [1350, 1950],
        Format::Mp3 => [1500, 2250],
    }
}

/// A format's signal as raw sound.
pub fn signal(format: Format) -> Vec<u8> {
    let rate = f64::from(pcm::RATE);
    let [low, high] = tones(format).map(f64::from);
    let (on, off) = (BURST.as_secs_f64() * rate, pcm::bytes_for(GAP));
    let mut out = Vec::new();
    for _ in 0..BURSTS {
        for n in 0..on as u32 {
            let at = f64::from(n) / rate;
            let from_edge = at.min(BURST.as_secs_f64() - at);
            let rise = if from_edge < EDGE { 0.5 - 0.5 * (TAU / 2.0 * from_edge / EDGE).cos() } else { 1.0 };
            let level = LEVEL * rise * ((TAU * low * at).sin() + (TAU * high * at).sin());
            let sample = ((level * f64::from(i16::MAX)) as i16).to_le_bytes();
            out.extend_from_slice(&[sample[0], sample[1], sample[0], sample[1]]);
        }
        out.resize(out.len() + usize::try_from(off).unwrap_or(0), 0);
    }
    out
}

fn intro(step: usize) -> String {
    format!("Sound check. Step {} of {}.", COUNT[step.min(COUNT.len() - 1)], COUNT[Format::LADDER.len() - 1])
}

fn saved(format: Format) -> &'static str {
    match format {
        Format::Flac | Format::Wav => "Saved. This speaker now gets lossless sound.",
        Format::Mp3High => "Saved. This speaker now gets high quality sound.",
        Format::Mp3 => "Saved. This speaker keeps standard sound.",
    }
}

/// Every sentence the check may speak, so they can be made ready before a speaker asks.
pub(crate) fn lines() -> Vec<String> {
    let mut all: Vec<String> = (0..Format::LADDER.len()).map(intro).collect();
    all.extend(Format::LADDER.into_iter().map(|format| saved(format).to_owned()));
    all.push(UNANSWERED.to_owned());
    all.dedup();
    all
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Settle,
    Signal,
    Intro,
    Music,
    SignalAgain,
    Outro,
    Quiet,
}

struct Script {
    turn: CheckTurn,
    voice: Arc<Voice>,
    decode: Decoder,
    beat: Beat,
    next: Part,
    /// What is left of the part being played.
    part: Bytes,
}

/// One turn of the check as raw sound, in real time. It never ends by itself.
pub(crate) fn sound(turn: CheckTurn, voice: Arc<Voice>, decode: Decoder) -> BoxStream<'static, Bytes> {
    let script = Script { turn, voice, decode, beat: Beat::start(), next: Part::Settle, part: Bytes::new() };
    stream::unfold(script, |mut script| async move {
        let mut piece = vec![0u8; script.beat.due().await];
        script.fill(&mut piece).await;
        Some((Bytes::from(piece), script))
    })
    .boxed()
}

impl Script {
    /// Fills one piece from the part being played. What is left over stays silence.
    async fn fill(&mut self, piece: &mut [u8]) {
        while self.part.is_empty() && self.next != Part::Quiet {
            self.advance().await;
        }
        let n = self.part.len().min(piece.len());
        piece[..n].copy_from_slice(&self.part.split_to(n));
    }

    async fn advance(&mut self) {
        let format = self.turn.format;
        (self.part, self.next) = match self.next {
            Part::Settle => (Bytes::from(vec![0u8; usize::try_from(pcm::bytes_for(SETTLE)).unwrap_or(0)]), Part::Signal),
            Part::Signal => (Bytes::from(signal(format)), Part::Intro),
            Part::Intro => (self.speak(&intro(self.turn.step)).await, Part::Music),
            Part::Music => (Bytes::from_static(MUSIC), Part::SignalAgain),
            Part::SignalAgain => (Bytes::from(signal(format)), Part::Outro),
            Part::Outro | Part::Quiet => {
                // The whole excerpt has gone out: leaving now is not leaving early.
                self.turn.played_through();
                let line = if self.turn.passed() { saved(format) } else { UNANSWERED };
                (self.speak(line).await, Part::Quiet)
            }
        };
    }

    /// A sentence as raw sound, if the voice has it ready. The check never waits for the voice.
    async fn speak(&self, line: &str) -> Bytes {
        match self.voice.line(line) {
            Some(prompt) => (self.decode)(prompt).await.unwrap_or_default(),
            None => Bytes::new(),
        }
    }
}

/// The calls the sound check's page makes, for the private door to merge.
pub fn routes() -> Router<Arc<Door>> {
    Router::new().route("/v1/soundcheck", get(view)).route("/v1/soundcheck/heard", post(heard)).route("/v1/soundcheck/speakers/{addr}/answer", post(answer))
}

/// What the page shows: the check as the trunk has it, and every format with the name a
/// parent reads and the tones a phone listens for.
#[derive(Serialize)]
struct Page {
    #[serde(flatten)]
    check: SoundCheckView,
    formats: Vec<Step>,
}

#[derive(Serialize)]
struct Step {
    id: Format,
    name: &'static str,
    tones: [u32; 2],
}

fn page(check: SoundCheckView) -> Json<Page> {
    let formats = Format::LADDER.into_iter().map(|id| Step { id, name: id.name(), tones: tones(id) }).collect();
    Json(Page { check, formats })
}

fn speaker(addr: &str) -> Result<IpAddr, Problem> {
    addr.parse().map_err(|_| Problem::new(StatusCode::BAD_REQUEST, "that is not a speaker's address"))
}

async fn view(State(door): State<Arc<Door>>) -> Json<Page> {
    page(door.trunk.sound_check())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chosen {
    format: Format,
}

/// A phone's microphone heard a step's signal. The sound itself never leaves the phone: the
/// page listens for the tones and sends only which step it heard.
async fn heard(State(door): State<Arc<Door>>, Body(step): Body<Chosen>) -> Result<Json<Page>, Problem> {
    Ok(page(door.trunk.check_heard(step.format)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    heard: bool,
}

/// A parent says whether the speaker played the step it is on.
async fn answer(State(door): State<Arc<Door>>, Path(addr): Path<String>, Body(answer): Body<Answer>) -> Result<Json<Page>, Problem> {
    Ok(page(door.trunk.check_answer(speaker(&addr)?, answer.heard)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much of a stretch of raw sound is one tone, from nought to about a half for one of
    /// two equal tones.
    fn share(sound: &[u8], hz: u32) -> f64 {
        let samples: Vec<f64> = sound.as_chunks::<4>().0.iter().map(|f| f64::from(i16::from_le_bytes([f[0], f[1]]))).collect();
        let turn = TAU * f64::from(hz) / f64::from(pcm::RATE);
        let (mut real, mut imaginary, mut energy) = (0.0, 0.0, 0.0);
        for (n, sample) in samples.iter().enumerate() {
            real += sample * (turn * n as f64).cos();
            imaginary += sample * (turn * n as f64).sin();
            energy += sample * sample;
        }
        2.0 * (real * real + imaginary * imaginary) / (samples.len() as f64 * energy)
    }

    #[test]
    fn every_step_has_a_signal_of_its_own() {
        let burst = usize::try_from(pcm::bytes_for(BURST)).unwrap();
        for format in Format::LADDER {
            let sound = signal(format);
            assert_eq!(sound.len() as u64, u64::from(BURSTS) * pcm::bytes_for(BURST + GAP), "{format:?}");
            assert_eq!(sound.len() % pcm::BYTES_PER_FRAME, 0);
            let peak = sound.as_chunks::<2>().0.iter().map(|s| i16::from_le_bytes(*s).unsigned_abs()).max().unwrap();
            assert!((9_000..14_000).contains(&peak), "{format:?} peaks at {peak}");
            for other in Format::LADDER {
                for hz in tones(other) {
                    let share = share(&sound[..burst], hz);
                    let wanted = if other == format { share > 0.4 } else { share < 0.01 };
                    assert!(wanted, "{format:?}'s signal is {share:.3} of {hz} Hz, a tone of {other:?}");
                }
            }
        }
        let mut all: Vec<u32> = Format::LADDER.into_iter().flat_map(tones).collect();
        all.sort_unstable();
        assert!(all.windows(2).all(|pair| pair[1] - pair[0] >= 150), "two tones are too close: {all:?}");
        for (a, b) in all.iter().flat_map(|a| all.iter().map(move |b| (*a, *b))) {
            assert!(a.abs_diff(2 * b) >= 100, "{a} Hz is close to twice {b} Hz");
        }
    }

    #[test]
    fn the_excerpt_is_whole_frames_and_every_sentence_is_listed_once() {
        assert_eq!(MUSIC.len(), 25 * pcm::BYTES_PER_SEC);
        let all = lines();
        assert_eq!(all.len(), 4 + 3 + 1, "{all:?}");
        assert!(all.contains(&intro(3)) && all.contains(&saved(Format::Mp3).to_owned()) && all.contains(&UNANSWERED.to_owned()));
    }
}
