//! One speaker's connection to a branch, and what it is sent.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use bytes::Bytes;
use tokio::sync::mpsc;

use super::registry::Fallback;
use super::{Inner, RootShared};
use crate::encode::Format;
use crate::lock;
use crate::pcm::Ring;

/// One speaker's connection to a branch. Dropping it lets the listener go; losing the last
/// listener is enough to pause the root.
pub struct Listener {
    pub(super) branch_id: String,
    pub(super) session_id: u64,
    pub(super) id: u64,
    pub(super) rx: mpsc::Receiver<Bytes>,
    pub(super) trunk: Weak<Inner>,
    pub(super) own: Option<Own>,
}

/// The raw sound of a listener that is sent a format of its own: its root's sound, not encoded.
pub(super) struct Own {
    pub(super) ring: Arc<Ring>,
    pub(super) root: Arc<RootShared>,
}

impl Listener {
    pub(crate) fn delivering_title(&self) -> bool {
        self.trunk.upgrade().is_some_and(|inner| {
            let st = lock(&inner.state);
            st.branches.get(&self.branch_id).is_some_and(|b| st.audible(b) && st.roots.get(b.root_id()).is_some_and(|r| r.state == super::RootState::Playing))
        })
    }

    pub(crate) fn discard_waiting_audio(&mut self) {
        while self.rx.try_recv().is_ok() {}
        if let Some(own) = &self.own {
            own.ring.reset();
        }
    }

    /// Fills `out` with this listener's own raw sound: its root's while the root plays, silence
    /// otherwise. It returns false once the trunk has let the listener go, and for a listener
    /// that shares its branch's encoder and so has no sound of its own.
    pub(crate) fn sound(&mut self, out: &mut [u8]) -> bool {
        let Some(own) = &self.own else { return false };
        if matches!(self.rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)) {
            return false;
        }
        if own.root.playing.load(Ordering::Relaxed) {
            own.ring.read(out);
        } else {
            // Sound that arrived while the root was not playing is dropped, never kept.
            own.ring.reset();
            out.fill(0);
        }
        true
    }

    /// Waits for the next piece of the encoded stream. `None` means the trunk has let the
    /// listener go: it fell behind, its branch was removed, a parent disconnected it or the
    /// stream ended.
    pub async fn next(&mut self) -> Option<Bytes> {
        self.rx.recv().await
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(inner) = self.trunk.upgrade() {
            let mut st = lock(&inner.state);
            inner.remove_listener(&mut st, &self.branch_id, self.session_id, self.id);
        }
    }
}

/// What a listener is sent: its format, why that is not the speaker's own when it
/// has one, and a count of the bytes that have gone out to it.
#[derive(Clone, Debug)]
pub struct Delivery {
    pub(crate) private: bool,
    pub format: Format,
    pub fallback: Option<Fallback>,
    /// Counted as the speaker reads, so it shows how fast the speaker takes the stream.
    pub sent: Arc<AtomicU64>,
}

impl Delivery {
    pub fn new(format: Format, fallback: Option<Fallback>) -> Self {
        Self { format, fallback, sent: Arc::default(), private: false }
    }

    pub(crate) fn private(mut self, private: bool) -> Self {
        self.private = private;
        self
    }

    /// The format every speaker plays, from the encoder a branch's listeners share.
    pub fn usual() -> Self {
        Self::new(Format::DEFAULT, None)
    }

    /// The listener takes its root's raw sound and has an encoder of its own.
    pub(super) fn own(&self) -> bool {
        self.format != Format::DEFAULT
    }
}

/// Who is attaching, and how.
pub struct Guest<'a> {
    /// Its address on the home network.
    pub from: &'a str,
    /// How it named itself.
    pub said: &'a str,
    pub arrival: Arrival,
    pub delivery: Delivery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    Title,
    Resume,
    Seek,
}
