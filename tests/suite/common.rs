//! A trunk for tests: a clock the test moves, an encoder that hands sound on unchanged, and
//! a control connection that records what it is sent.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opry::encode::{self, Encoder};
use opry::secret::Key;
use opry::stamp::Stamp;
use opry::store::{self, Kind};
use opry::trunk::{Clock, Command, Control, Listener, Options, RootReport, RootState, Timings, Trunk};

pub const API_KEY: &str = "test-api-key";
pub const ROOTS_KEY: &str = "test-roots-key";
pub const PUBLIC_URL: &str = "https://opry.test";

/// A trunk with its test doubles.
pub struct Harness {
    pub trunk: Trunk,
    pub clock: Arc<ManualClock>,
    pub encoders_started: Arc<AtomicUsize>,
    pub writes_blocked: Arc<AtomicBool>,
    saved: Arc<Mutex<store::State>>,
}

/// The waits the rules use.
pub fn timings() -> Timings {
    Timings::default()
}

impl Harness {
    pub fn new() -> Self {
        Self::from_state(store::State {
            version: 2,
            api_key: Key::from_value(API_KEY),
            roots_key: Key::from_value(ROOTS_KEY),
            remote_key: Key::from_value("test-remote-key"),
            check_key: Key::from_value("test-check-key"),
            ..Default::default()
        })
    }

    pub fn from_state(state: store::State) -> Self {
        Self::keeping(state, 30)
    }

    /// A trunk that keeps finished visits for this many days.
    pub fn keeping(state: store::State, activity_days: u32) -> Self {
        let clock = Arc::new(ManualClock::default());
        let saved = Arc::new(Mutex::new(state.clone()));
        let sink = saved.clone();
        let writes_blocked = Arc::new(AtomicBool::new(false));
        let blocked = writes_blocked.clone();
        let encoders_started = Arc::new(AtomicUsize::new(0));
        let count = encoders_started.clone();
        let encode = passthrough();
        let trunk = Trunk::new(Options {
            state,
            save: Box::new(move |state| {
                if blocked.load(Ordering::Relaxed) {
                    return Err(std::io::ErrorKind::PermissionDenied.into());
                }
                *sink.lock().unwrap() = state.clone();
                Ok(())
            }),
            encoder: Arc::new(move |format| {
                count.fetch_add(1, Ordering::Relaxed);
                encode(format)
            }),
            decoder: decoded(),
            timings: timings(),
            public_url: PUBLIC_URL.to_owned(),
            clock: clock.clone(),
            activity_days,
            browser_streams: 4,
        });
        Self { trunk, clock, saved, encoders_started, writes_blocked }
    }

    /// The state the trunk last saved.
    pub fn saved(&self) -> store::State {
        self.saved.lock().unwrap().clone()
    }

    /// Adds a tone root and returns its id.
    pub fn root(&self, name: &str) -> String {
        self.trunk.add_root(name, Kind::Tone, None).unwrap().id
    }

    /// Adds a branch and returns its id and its key.
    pub fn branch(&self, root_id: &str) -> (String, String) {
        let view = self.trunk.add_branch(root_id, "card").unwrap();
        (view.id, key_of(&view.address))
    }

    /// Registers a control connection for a root that can play and pause, and reports the
    /// given state on it.
    pub fn connect(&self, root_id: &str, state: RootState) -> (Recorder, u64) {
        let ctl = Recorder::default();
        let token = self.trunk.root_up(root_id, &[Command::Play, Command::Pause], Box::new(ctl.clone())).unwrap();
        self.trunk.root_state(root_id, token, RootReport::state(state)).unwrap();
        (ctl, token)
    }

    /// Reports a root's state with no title.
    pub fn report(&self, root_id: &str, token: u64, state: RootState) {
        self.trunk.root_state(root_id, token, RootReport::state(state)).unwrap();
    }

    /// Connects a listener from a speaker's address.
    pub fn attach(&self, key: &str) -> Listener {
        self.trunk.attach(key, "192.168.1.20").unwrap()
    }

    /// Moves the clock on and applies the timed rules.
    pub fn tick_after(&self, d: Duration) {
        self.trunk.tick(self.clock.add(d));
    }
}

/// Pulls the key out of a stream address.
pub fn key_of(address: &str) -> String {
    let rest = address.strip_prefix(&format!("{PUBLIC_URL}/s/")).unwrap_or_else(|| panic!("address {address:?} is not under {PUBLIC_URL}/s/"));
    assert!(rest.len() == opry::secret::SHORT_LEN && rest.bytes().all(|b| b.is_ascii_alphanumeric()), "address {address:?} is not /s/ and a short key");
    rest.to_owned()
}

/// A clock the test moves by hand.
pub struct ManualClock {
    now: Mutex<Instant>,
    started: Instant,
}

impl Default for ManualClock {
    fn default() -> Self {
        let started = Instant::now();
        Self { now: Mutex::new(started), started }
    }
}

impl ManualClock {
    /// Moves the clock forward and returns the new time.
    pub fn add(&self, d: Duration) -> Instant {
        let mut now = self.now.lock().unwrap();
        *now += d;
        *now
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap()
    }

    fn wall(&self) -> Stamp {
        // 2026-11-23T12:00:00Z, plus however far the test has moved the clock.
        let moved = self.now().duration_since(self.started).as_secs();
        Stamp(1_795_435_200 + i64::try_from(moved).unwrap())
    }
}

/// Records the commands the trunk sends to a root.
#[derive(Clone, Default)]
pub struct Recorder {
    sent: Arc<Mutex<Vec<Command>>>,
    closed: Arc<AtomicBool>,
}

impl Recorder {
    pub fn sent(&self) -> Vec<Command> {
        self.sent.lock().unwrap().clone()
    }

    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}

impl Control for Recorder {
    fn send(&self, cmd: Command) -> Result<(), String> {
        self.sent.lock().unwrap().push(cmd);
        Ok(())
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

/// An encoder that hands on exactly the bytes it is given, so a test can tell silence
/// (zeros) from sound.
pub fn passthrough() -> encode::Factory {
    Arc::new(|_| {
        let (input, output) = tokio::io::duplex(64 * 1024);
        Ok(Encoder::from_parts(input, output))
    })
}

/// What the test decoder makes of every prompt: a short stretch of raw sound no root sends.
pub const PROMPT: [u8; 4] = [0x7A, 0x01, 0x7A, 0x01];

/// A decoder that turns any prompt into half a second of `PROMPT`.
pub fn decoded() -> encode::Decoder {
    Arc::new(|_| Box::pin(async { Ok(bytes::Bytes::from(PROMPT.repeat(opry::pcm::BYTES_PER_SEC / 8))) }))
}

/// Reads a listener's stream for `d` and returns what arrived.
pub async fn collect(listener: &mut Listener, d: Duration) -> Vec<u8> {
    let until = tokio::time::Instant::now() + d;
    let mut out = Vec::new();
    while let Ok(Some(chunk)) = tokio::time::timeout_at(until, listener.next()).await {
        out.extend_from_slice(&chunk);
    }
    out
}

/// Keeps a listener reading in the background so it is never let go for falling behind.
/// The task ends when the trunk lets the listener go.
pub fn drain(mut listener: Listener) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move { while listener.next().await.is_some() {} })
}

/// Reports whether `b` holds anything but silence.
pub fn loud(b: &[u8]) -> bool {
    b.iter().any(|v| *v != 0)
}

/// Returns `n` bytes of whole frames that are not silence.
pub fn sound(n: usize) -> Vec<u8> {
    [0x11, 0x22, 0x33, 0x44].repeat(n / 4)
}
