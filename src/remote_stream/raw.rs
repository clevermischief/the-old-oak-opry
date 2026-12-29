//! The same introductions as raw sound, for a listener that is sent a format of its own.
//! One encoder turns the prompts and the listener's live sound into that speaker's format.
use std::collections::VecDeque;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::{self, BoxStream};
use tokio::sync::oneshot;
use tokio::time::{Duration, Instant, sleep_until};

use super::{Step, prepare, remote_steps, seek_failed, seek_steps, title_clip, title_steps, unavailable};
use crate::browser::SeekTarget;
use crate::encode::Decoder;
use crate::guidance::{self, Voice};
use crate::pcm::{self, Beat};
use crate::trunk::{IntroKind, Listener, RemoteRequest};

struct Raw {
    steps: VecDeque<Step>,
    listener: Option<Listener>,
    beat: Beat,
    /// What is left of the prompt being spoken, as raw sound.
    clip: Bytes,
    decode: Decoder,
    /// An opted-in speaker can have a paced introduction. Live source audio always uses `beat`.
    countdown: Option<BoxStream<'static, Bytes>>,
}

/// The household's remote stream: the title is announced, counted down and resumed.
pub(crate) fn remote(target: Option<RemoteRequest>, voice: Arc<Voice>, decode: Decoder) -> BoxStream<'static, Bytes> {
    Raw::stream(remote_steps(target, voice), None, decode, None)
}

/// A stream address. A title or browser stream that has yet to start is introduced; any other address is not.
pub(crate) fn title(listener: Listener, kind: IntroKind, decode: Decoder) -> BoxStream<'static, Bytes> {
    let steps = if kind == IntroKind::None { VecDeque::new() } else { title_steps(kind) };
    Raw::stream(steps, Some(listener), decode, None)
}

/// A new title or browser stream on a speaker whose parent chose the shorter delay.
pub(crate) fn paced_title(listener: Listener, kind: IntroKind, decode: Decoder, tick: Duration) -> BoxStream<'static, Bytes> {
    let decoder = decode.clone();
    let clip = title_clip(kind);
    let speech = stream::once(async move { decoder(Bytes::from_static(clip)).await.unwrap_or_default() });
    let countdown = speech.flat_map(move |pcm| paced_countdown(pcm, tick));
    let tail = VecDeque::from([Step::sound(guidance::QUIET), Step::sound(guidance::QUIET), Step::ChimeLoop]);
    Raw::stream(tail, Some(listener), decode, Some(countdown.boxed()))
}

/// Send 1.5 s of generated speech immediately, then let the receiver spend its queue.
/// The time between pieces leaves enough sound for the format's normal reads.
fn paced_countdown(mut speech: Bytes, tick: Duration) -> impl futures_util::Stream<Item = Bytes> {
    let first = speech.split_to(speech.len().min(pcm::BYTES_PER_SEC * 3 / 2));
    let tail = stream::unfold((speech, Instant::now()), move |(mut left, previous)| async move {
        if left.is_empty() {
            return None;
        }
        let due = previous + tick;
        sleep_until(due).await;
        let chunk = left.split_to(left.len().min(pcm::BYTES_PER_SEC / 50));
        Some((chunk, (left, due)))
    });
    stream::iter((!first.is_empty()).then_some(first)).chain(tail)
}

pub(crate) fn seek(target: Option<(RemoteRequest, Arc<str>)>, seek: SeekTarget, decode: Decoder) -> BoxStream<'static, Bytes> {
    Raw::stream(seek_steps(target, seek), None, decode, None)
}

impl Raw {
    fn stream(steps: VecDeque<Step>, listener: Option<Listener>, decode: Decoder, countdown: Option<BoxStream<'static, Bytes>>) -> BoxStream<'static, Bytes> {
        let raw = Self { steps, listener, beat: Beat::start(), clip: Bytes::new(), decode, countdown };
        stream::unfold(raw, |mut raw| async move {
            let piece = raw.next().await?;
            Some((piece, raw))
        })
        .boxed()
    }

    /// Waits for real time to owe some sound, and returns that much.
    async fn next(&mut self) -> Option<Bytes> {
        if let (Some(countdown), Some(listener)) = (&mut self.countdown, &mut self.listener) {
            if !listener.delivering_title()
                && let Some(piece) = countdown.next().await
                && !listener.delivering_title()
            {
                listener.discard_waiting_audio();
                return Some(piece);
            }
            self.countdown = None;
            self.beat = Beat::start(); // live sound never catches up for time spent speaking
        }
        let mut piece = vec![0u8; self.beat.due().await];
        self.fill(&mut piece).await.then(|| Bytes::from(piece))
    }

    /// Fills one piece: the listener's own sound once nothing is left to say or its title has
    /// begun, else the prompt being spoken. Whatever neither supplies stays silence. False
    /// ends the stream.
    async fn fill(&mut self, piece: &mut [u8]) -> bool {
        loop {
            if let Some(listener) = &mut self.listener {
                if (self.steps.is_empty() && self.clip.is_empty()) || listener.delivering_title() {
                    self.steps.clear();
                    self.clip.clear();
                    return listener.sound(piece);
                }
                listener.discard_waiting_audio();
            }
            if !self.clip.is_empty() {
                let n = self.clip.len().min(piece.len());
                piece[..n].copy_from_slice(&self.clip.split_to(n));
                return true;
            }
            let Some(step) = self.steps.pop_front() else { return false };
            if !self.take(step).await {
                return true;
            }
        }
    }

    /// Carries out one step. False means the step is waiting, and this piece stays silence.
    async fn take(&mut self, step: Step) -> bool {
        match step {
            // A prompt that cannot be decoded is left out; the sound still follows.
            Step::Sound(prompt) => self.clip = (self.decode)(prompt).await.unwrap_or_default(),
            Step::ChimeLoop => {
                self.steps.extend([Step::sound(guidance::WAITING), Step::ChimeLoop]);
            }
            Step::Quiet => {
                self.steps.push_front(Step::Quiet);
                return false;
            }
            Step::Announce(target, voice) => prepare(&mut self.steps, target, voice).await,
            Step::Seek(target, socket, seek) => {
                self.steps.push_front(Step::Waiting(crate::browser::seek_track(target, socket, seek), seek_failed(seek)));
            }
            Step::Waiting(mut result, failed) => match result.try_recv() {
                Ok(Ok(listener)) => self.listener = Some(listener),
                Err(oneshot::error::TryRecvError::Empty) => {
                    self.steps.push_front(Step::Waiting(result, failed));
                    return false;
                }
                _ => self.steps.extend([Step::sound(failed), Step::Quiet]),
            },
            Step::Resume(target) => match target.listen() {
                Ok(listener) => self.listener = Some(listener),
                Err(_) => unavailable(&mut self.steps),
            },
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::guidance;
    use crate::store::{Kind, State};
    use crate::trunk::{Arrival, Command, Control, Delivery, Guest, Options, RootReport, RootState, SystemClock, Trunk};

    struct Quiet;

    impl Control for Quiet {
        fn send(&self, _: Command) -> Result<(), String> {
            Ok(())
        }

        fn close(&self) {}
    }

    /// A trunk with one root and one address, and a listener on it that has its own sound.
    fn listening() -> (Trunk, String, u64, Listener) {
        let trunk = Trunk::new(Options {
            state: State { version: 2, ..State::default() },
            save: Box::new(|_| Ok(())),
            encoder: Arc::new(|_| Err(std::io::Error::other("no encoder in this test"))),
            decoder: crate::encode::no_decoder(),
            timings: Default::default(),
            public_url: String::new(),
            clock: Arc::new(SystemClock),
            activity_days: 0,
            browser_streams: 1,
        });
        let root = trunk.add_root("Tone", Kind::Tone, None).unwrap().id;
        let address = trunk.add_branch(&root, "card").unwrap().address;
        let token = trunk.root_up(&root, &[Command::Play], Box::new(Quiet)).unwrap();
        trunk.root_state(&root, token, RootReport::state(RootState::Paused)).unwrap();
        let guest = Guest { from: "10.0.0.7", said: "", arrival: Arrival::Title, delivery: Delivery::new(crate::encode::Format::Flac, None) };
        let listener = trunk.attach_guest(address.rsplit('/').next().unwrap(), guest).unwrap();
        (trunk, root, token, listener)
    }

    /// Every prompt becomes a tenth of a second of one byte that says which prompt it was.
    fn decoder() -> Decoder {
        Arc::new(|prompt| {
            Box::pin(async move {
                let tag = if prompt.as_ref() == guidance::OPENING {
                    1
                } else if prompt.as_ref() == guidance::OPENING_MUSIC {
                    2
                } else if prompt.as_ref() == guidance::OPENING_STREAM {
                    3
                } else if prompt.as_ref() == guidance::QUIET {
                    4
                } else if prompt.as_ref() == guidance::WAITING {
                    9
                } else {
                    7
                };
                Ok(Bytes::from(vec![tag; 17_640]))
            })
        })
    }

    async fn read(stream: &mut BoxStream<'static, Bytes>, n: usize) -> Vec<u8> {
        let mut heard = Vec::new();
        while heard.len() < n {
            heard.extend_from_slice(&stream.next().await.expect("the stream ended"));
        }
        heard
    }

    fn three_seconds() -> Bytes {
        Bytes::from((0..3 * pcm::BYTES_PER_SEC).map(|i| (i % 251) as u8).collect::<Vec<_>>())
    }

    fn countdown_decoder() -> Decoder {
        Arc::new(|prompt| Box::pin(async move { Ok(if prompt.as_ref() == guidance::OPENING { three_seconds() } else { Bytes::from_static(&[7; 3528]) }) }))
    }

    async fn check_countdown(format: crate::encode::Format, duration: std::ops::Range<Duration>) {
        let (_trunk, _, _, listener) = listening();
        let mut stream = paced_title(listener, IntroKind::Audiobook, countdown_decoder(), format.countdown_tick().unwrap());
        let start = tokio::time::Instant::now();
        let mut heard = stream.next().await.unwrap().to_vec();
        assert_eq!(heard.len(), pcm::BYTES_PER_SEC * 3 / 2);
        assert!(start.elapsed() < Beat::EVERY);
        let expected = three_seconds();
        while heard.len() < expected.len() {
            let before = tokio::time::Instant::now();
            let piece = stream.next().await.unwrap();
            assert_eq!(piece.len(), 3528);
            assert!(before.elapsed() > Beat::EVERY);
            heard.extend_from_slice(&piece);
        }
        assert_eq!(heard.as_slice(), expected.as_ref());
        assert!(duration.contains(&start.elapsed()), "{format:?} countdown took {:?}", start.elapsed());
        // A fresh live clock: this is one tick of the waiting tail.
        assert_eq!(stream.next().await.unwrap().as_ref(), &[7; 3528]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_countdown_leaves_time_for_the_chosen_formats_read_size() {
        use crate::encode::Format;
        check_countdown(Format::Wav, Duration::from_millis(2600)..Duration::from_millis(2950)).await;
        check_countdown(Format::Mp3High, Duration::from_millis(2050)..Duration::from_millis(2150)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn wav_title_yields_to_a_root_that_starts_while_the_countdown_is_waiting() {
        let (trunk, root, token, listener) = listening();
        let mut stream = paced_title(listener, IntroKind::Audiobook, countdown_decoder(), crate::encode::Format::Wav.countdown_tick().unwrap());
        assert_eq!(stream.next().await.unwrap().len(), pcm::BYTES_PER_SEC * 3 / 2);
        assert!(tokio::time::timeout(Duration::from_millis(10), stream.next()).await.is_err());
        trunk.root_state(&root, token, RootReport::state(RootState::Playing)).unwrap();
        assert_eq!(stream.next().await.unwrap().as_ref(), &[0; 3528]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_prompts_are_spoken_first_and_then_the_listeners_own_sound_follows() {
        let (trunk, root, token, listener) = listening();
        let mut stream = title(listener, IntroKind::Audiobook, decoder());
        // Opening cue (1), two quiet pauses (4, 4), then gentle waiting chime (9).
        let heard = read(&mut stream, 4 * 17_640 + 3528).await;
        assert!(heard[..17_640].iter().all(|b| *b == 1), "the audiobook cue is not spoken first");
        assert!(heard.contains(&4), "the quiet pause before the chime is missing");
        assert!(heard.contains(&9), "the waiting chime did not play while still loading");
        assert!(!heard.contains(&0x11), "the root's sound came before it started playing");

        // The instant the root plays, the waiting chime yields immediately to live sound.
        trunk.root_state(&root, token, RootReport::state(RootState::Playing)).unwrap();
        let sink = trunk.sound_sink(&root).unwrap();
        let feeding = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                sink.feed(&[0x11; 3528]);
            }
        });
        let heard = read(&mut stream, 176_400).await;
        assert!(heard.iter().filter(|b| **b == 0x11).count() > 100_000 && heard.iter().all(|b| *b == 0x11 || *b == 0));
        feeding.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn music_and_web_streams_speak_their_own_cues() {
        for (kind, want) in [(IntroKind::Audiobook, 1u8), (IntroKind::Music, 2), (IntroKind::WebStream, 3)] {
            let (_trunk, _, _, listener) = listening();
            let mut stream = title(listener, kind, decoder());
            let heard = read(&mut stream, 17_640).await;
            assert!(heard.iter().all(|b| *b == want), "{kind:?} spoke wrong cue");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_title_that_has_begun_cuts_the_prompts_short() {
        let (trunk, root, token, listener) = listening();
        trunk.root_state(&root, token, RootReport::state(RootState::Playing)).unwrap();
        let mut stream = title(listener, IntroKind::Audiobook, decoder());
        let heard = read(&mut stream, 35_280).await;
        assert!(heard.iter().all(|b| *b == 0), "a prompt was spoken over a title that was already playing");
        // An address with no introduction says nothing either, and the stream ends with its listener.
        let (trunk, _, _, listener) = listening();
        let mut plain = title(listener, IntroKind::None, decoder());
        assert!(read(&mut plain, 3528).await.iter().all(|b| *b == 0));
        trunk.close();
        assert!(plain.next().await.is_none(), "the stream outlived its listener");
    }
}
