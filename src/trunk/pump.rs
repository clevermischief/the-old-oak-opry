//! The two tasks of a branch's shared encoder: one feeds it sound in real time, the other hands
//! what it makes to the listeners.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::MissedTickBehavior;

use super::{Inner, RootShared};
use crate::pcm::{self, Pace, Ring};

/// How often sound is handed to the encoder.
const PUMP_EVERY: Duration = Duration::from_millis(20);
/// A pump held up longer than this skips ahead.
const MAX_CATCH_UP: Duration = Duration::from_secs(2);

/// How a session's tasks report that the encoder stopped.
#[derive(Clone)]
pub(super) struct Failed {
    pub(super) trunk: Weak<Inner>,
    pub(super) branch_id: String,
    pub(super) session_id: u64,
}

impl Failed {
    fn report(&self) {
        if let Some(inner) = self.trunk.upgrade() {
            inner.session_failed(&self.branch_id, self.session_id);
        }
    }
}

/// The clock. Every tick it hands the encoder exactly as much sound as time has passed: the
/// root's sound while the root plays, silence otherwise.
pub(super) async fn pump(mut input: Box<dyn AsyncWrite + Send + Unpin>, ring: Arc<Ring>, root: Arc<RootShared>, failed: Failed, lead_in: usize) {
    // Prime FFmpeg's stdin probe block immediately so the first real audio frame leaves ~140 ms sooner.
    if lead_in > 0 && input.write_all(&vec![0u8; lead_in]).await.is_err() {
        failed.report();
        return;
    }
    let limit = pcm::bytes_for(MAX_CATCH_UP);
    let mut pace = Pace::new(limit);
    let mut buf = vec![0u8; usize::try_from(limit).unwrap_or(pcm::BYTES_PER_SEC)];
    let mut tick = tokio::time::interval(PUMP_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let start = tokio::time::Instant::now();
    loop {
        tick.tick().await;
        // The first tick comes at once and owes one tick's worth.
        let due = pace.due(start.elapsed() + PUMP_EVERY).min(buf.len());
        if due == 0 {
            continue;
        }
        let chunk = &mut buf[..due];
        if root.playing.load(Ordering::Relaxed) {
            ring.read(chunk);
        } else {
            // Sound that arrived while the root was not playing is dropped, never kept.
            ring.reset();
            chunk.fill(0);
        }
        if input.write_all(chunk).await.is_err() {
            failed.report();
            return;
        }
    }
}

/// Hands the encoder's output to the listeners.
pub(super) async fn fan_out(mut output: Box<dyn AsyncRead + Send + Unpin>, failed: Failed) {
    // AsyncRead returns immediately on each frame FFmpeg emits; 4 KiB avoids splitting raw PCM test ticks.
    let mut buf = vec![0u8; 4096];
    loop {
        match output.read(&mut buf).await {
            Ok(n) if n > 0 => {
                let Some(inner) = failed.trunk.upgrade() else { return };
                inner.offer(&failed.branch_id, failed.session_id, &Bytes::copy_from_slice(&buf[..n]));
            }
            _ => {
                failed.report();
                return;
            }
        }
    }
}
