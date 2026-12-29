//! `opry root run tone`: the test source. It is also the smallest example of how a root
//! talks to the trunk.

use std::collections::HashMap;
use std::f64::consts::TAU;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use super::client::keys;
use super::{Env, Failure, complain};
use crate::config;
use crate::pcm::{self, Pace};
use crate::rootlink::{Client, ControlReader, ControlWriter, StateLine};
use crate::store::Kind;
use crate::trunk::{Command, RootState, Trunk};

const EVERY: Duration = Duration::from_millis(20);

/// Runs the tone until the process is stopped, dialling in again whenever the trunk is lost.
pub(super) async fn run(env: Env<'_>, id: &str, flags: &[&str]) -> Result<(), Failure> {
    let (hz, playing) = parse_flags(flags)?;
    let addr = env("OPRY_ROOTS_ADDR").filter(|v| !v.is_empty()).unwrap_or_else(|| config::DEFAULT_ROOTS_ADDR.to_owned());
    let link = Client { addr, root: id.to_owned(), key: crate::secret::Key::from_value(keys(env)?.roots) };
    let mut tone = Tone { hz, phase: 0.0, playing: Arc::new(AtomicBool::new(playing)) };
    loop {
        let lost = tone.session(&link).await;
        complain(&format!("opry: the tone lost the trunk: {lost} - trying again in 2 seconds"));
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Keeps one tone running for every tone root the trunk has, for as long as it is polled.
/// The trunk runs this itself, so adding a test tone on the page is all it takes.
pub(super) async fn supervise(trunk: Trunk, addr: String, key: crate::secret::Key) {
    let mut changes = trunk.subscribe();
    let mut running: HashMap<String, JoinHandle<()>> = HashMap::new();
    loop {
        let wanted: Vec<String> = trunk.snapshot().roots.into_iter().filter(|r| r.kind == Kind::Tone).map(|r| r.id).collect();
        running.retain(|id, task| {
            let keep = wanted.contains(id);
            if !keep {
                task.abort();
            }
            keep
        });
        for id in wanted {
            let link = Client { addr: addr.clone(), root: id.clone(), key: key.clone() };
            running.entry(id).or_insert_with(|| tokio::spawn(forever(link)));
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// One built-in tone: paused until asked, dialling in again whenever the link is lost.
async fn forever(link: Client) {
    let mut tone = Tone { hz: 440.0, phase: 0.0, playing: Arc::new(AtomicBool::new(false)) };
    loop {
        let lost = tone.session(&link).await;
        tracing::debug!(root = %link.root, err = %lost, "the built-in tone lost its link");
        tone.playing.store(false, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn parse_flags(flags: &[&str]) -> Result<(f64, bool), Failure> {
    let (mut hz, mut playing) = (440.0, false);
    let mut rest = flags.iter();
    while let Some(flag) = rest.next() {
        match *flag {
            "-playing" | "--playing" => playing = true,
            "-hz" | "--hz" => hz = rest.next().and_then(|v| v.parse::<f64>().ok()).filter(|v| (20.0..=20_000.0).contains(v)).ok_or(Failure::Usage)?,
            _ => return Err(Failure::Usage),
        }
    }
    Ok((hz, playing))
}

struct Tone {
    hz: f64,
    phase: f64,
    playing: Arc<AtomicBool>,
}

impl Tone {
    /// Connects once and plays until the connection ends. Returns why it ended.
    async fn session(&mut self, link: &Client) -> io::Error {
        let (reader, mut writer) = match link.control(&[Command::Play, Command::Pause]).await {
            Ok(control) => control,
            Err(e) => return e,
        };
        let mut sound = match link.sound().await {
            Ok(sound) => sound,
            Err(e) => return e,
        };
        if let Err(e) = writer.report(&state_line(self.hz, self.playing.load(Ordering::Relaxed))).await {
            return e;
        }
        let mut obeying = tokio::spawn(obey(reader, writer, self.playing.clone(), self.hz));
        let mut tick = tokio::time::interval(EVERY);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut started = tokio::time::Instant::now();
        let mut pace = Pace::new(pcm::BYTES_PER_SEC as u64);
        loop {
            tokio::select! {
                ended = &mut obeying => return ended.unwrap_or_else(|e| io::Error::other(e.to_string())),
                _ = tick.tick() => {}
            }
            if !self.playing.load(Ordering::Relaxed) {
                // A paused root sends nothing, and starts its clock again when it resumes.
                started = tokio::time::Instant::now();
                pace = Pace::new(pcm::BYTES_PER_SEC as u64);
                continue;
            }
            let wave = self.wave(pace.due(started.elapsed() + EVERY));
            if let Err(e) = sound.write_all(&wave).await {
                obeying.abort();
                return e;
            }
        }
    }

    /// Returns `n` bytes of a quiet sine wave, carrying on from where the last call stopped.
    fn wave(&mut self, n: usize) -> Vec<u8> {
        let step = TAU * self.hz / f64::from(pcm::RATE);
        let mut out = Vec::with_capacity(n);
        for _ in 0..n / pcm::BYTES_PER_FRAME {
            // A fifth of full scale: the cast cannot overflow.
            #[allow(clippy::cast_possible_truncation)]
            let sample = (self.phase.sin() * 0.2 * f64::from(i16::MAX)) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
            out.extend_from_slice(&sample.to_le_bytes());
            self.phase = (self.phase + step) % TAU;
        }
        out
    }
}

/// Does what the trunk asks and reports the new state. Returns why the connection ended.
async fn obey(mut reader: ControlReader, mut writer: ControlWriter, playing: Arc<AtomicBool>, hz: f64) -> io::Error {
    loop {
        match reader.next().await {
            Ok(Command::Play) => playing.store(true, Ordering::Relaxed),
            Ok(Command::Pause) => playing.store(false, Ordering::Relaxed),
            Ok(_) => {}
            Err(e) => return e,
        }
        if let Err(e) = writer.report(&state_line(hz, playing.load(Ordering::Relaxed))).await {
            return e;
        }
    }
}

fn state_line(hz: f64, playing: bool) -> StateLine {
    if playing {
        StateLine { state: RootState::Playing, title: format!("Test tone, {hz:.0} Hz"), artist: String::new() }
    } else {
        StateLine { state: RootState::Paused, title: String::new(), artist: String::new() }
    }
}
