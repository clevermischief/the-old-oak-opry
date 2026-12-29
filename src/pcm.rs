//! The one raw sound format the bridge carries, and a small ring for it.

use std::sync::Mutex;
use std::time::Duration;

use crate::lock;

/// The raw format on every root's sound connection: 44.1 kHz, 16-bit, stereo, little-endian.
pub const RATE: u32 = 44_100;
pub const CHANNELS: u32 = 2;
pub const BYTES_PER_FRAME: usize = 4;
pub const BYTES_PER_SEC: usize = 176_400;

/// Returns how many bytes of whole frames fill `d`.
pub fn bytes_for(d: Duration) -> u64 {
    let rate = u64::from(RATE);
    let frames = d.as_secs() * rate + u64::from(d.subsec_nanos()) * rate / 1_000_000_000;
    frames * BYTES_PER_FRAME as u64
}

/// Says how much sound is due as time passes, so that a stream keeps real time however
/// unevenly it is asked. After a hold-up longer than its limit it skips ahead instead of
/// sending everything it missed.
pub struct Pace {
    limit: u64,
    sent: u64,
}

impl Pace {
    /// `limit` is the most to hand over at once, in bytes.
    pub fn new(limit: u64) -> Self {
        Self { limit, sent: 0 }
    }

    /// Returns the bytes of whole frames owed once `elapsed` has passed since the start.
    pub fn due(&mut self, elapsed: Duration) -> usize {
        let mut due = bytes_for(elapsed).saturating_sub(self.sent);
        if due > self.limit {
            self.sent += due - self.limit;
            due = self.limit;
        }
        self.sent += due;
        usize::try_from(due).unwrap_or(usize::MAX)
    }
}

/// The clock of one listener's own stream. Every tick it says how much sound real time now
/// owes, so the stream neither runs ahead of the speaker nor falls behind it.
pub struct Beat {
    tick: tokio::time::Interval,
    pace: Pace,
    start: tokio::time::Instant,
}

impl Beat {
    /// How often sound is handed on.
    pub const EVERY: Duration = Duration::from_millis(20);
    /// A stream held up longer than this skips ahead.
    const MAX_CATCH_UP: Duration = Duration::from_secs(2);

    /// Starts the clock. Call it from inside the async runtime.
    pub fn start() -> Self {
        let mut tick = tokio::time::interval(Self::EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Self { tick, pace: Pace::new(bytes_for(Self::MAX_CATCH_UP)), start: tokio::time::Instant::now() }
    }

    /// Waits for the next tick that owes something and returns how many bytes it owes.
    pub async fn due(&mut self) -> usize {
        loop {
            self.tick.tick().await;
            // The first tick comes at once and owes one tick's worth.
            let due = self.pace.due(self.start.elapsed() + Self::EVERY);
            if due > 0 {
                return due;
            }
        }
    }
}

/// Keeps the newest sound from a root, never more than its capacity. It hands sound on only
/// after a small cushion has built up, so a feed that arrives in bursts does not stutter.
/// Nothing here is a pause buffer: old sound is dropped, not kept.
pub struct Ring {
    inner: Mutex<RingState>,
}

struct RingState {
    buf: Vec<u8>,
    head: usize, // next byte to read
    held: usize,
    cushion: usize,
    primed: bool,
    dropped_bytes: u64,
}

impl Ring {
    /// Makes a ring that holds `capacity` bytes and waits for `cushion` bytes before it gives any.
    pub fn new(capacity: usize, cushion: usize) -> Self {
        let capacity = (capacity - capacity % BYTES_PER_FRAME).max(BYTES_PER_FRAME);
        let state = RingState { buf: vec![0; capacity], head: 0, held: 0, cushion: cushion.min(capacity), primed: false, dropped_bytes: 0 };
        Self { inner: Mutex::new(state) }
    }

    /// Adds whole frames. When the ring is full the oldest sound is dropped and counted.
    pub fn write(&self, mut p: &[u8]) {
        let mut r = lock(&self.inner);
        let cap = r.buf.len();
        if p.len() >= cap {
            let discarded = r.held + (p.len() - cap);
            r.dropped_bytes = r.dropped_bytes.saturating_add(discarded as u64);
            p = &p[p.len() - cap..];
            r.head = 0;
            r.held = 0;
        } else if r.held + p.len() > cap {
            let over = r.held + p.len() - cap;
            r.dropped_bytes = r.dropped_bytes.saturating_add(over as u64);
            r.head = (r.head + over) % cap;
            r.held -= over;
        }
        let tail = (r.head + r.held) % cap;
        let first = p.len().min(cap - tail);
        r.buf[tail..tail + first].copy_from_slice(&p[..first]);
        r.buf[..p.len() - first].copy_from_slice(&p[first..]);
        r.held += p.len();
    }

    /// Total bytes of older audio discarded because the ring filled faster than it was read.
    pub fn dropped_bytes(&self) -> u64 {
        lock(&self.inner).dropped_bytes
    }

    /// Fills `out`. Whatever the ring cannot supply is silence. Returns the bytes of real sound.
    pub fn read(&self, out: &mut [u8]) -> usize {
        let mut r = lock(&self.inner);
        if !r.primed && r.held < r.cushion {
            out.fill(0);
            return 0;
        }
        r.primed = true;
        let cap = r.buf.len();
        let n = r.held.min(out.len());
        let first = n.min(cap - r.head);
        out[..first].copy_from_slice(&r.buf[r.head..r.head + first]);
        out[first..n].copy_from_slice(&r.buf[..n - first]);
        r.head = (r.head + n) % cap;
        r.held -= n;
        if n < out.len() {
            out[n..].fill(0);
            r.primed = false;
        }
        n
    }

    /// Drops everything held.
    pub fn reset(&self) {
        let mut r = lock(&self.inner);
        r.head = 0;
        r.held = 0;
        r.primed = false;
    }
}
