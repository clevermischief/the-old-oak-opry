//! A root's side of the trunk: its control connection, its state and its sound.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::admin::no_root;
use super::{Command, Control, Error, Link, RootShared, RootState, Trunk};
use crate::lock;

impl Trunk {
    /// Registers a root's control connection and what the root can do. A newer connection
    /// replaces an older one. The token names this connection in later calls.
    pub fn root_up(&self, id: &str, can: &[Command], ctl: Box<dyn Control>) -> Result<u64, Error> {
        let mut st = lock(&self.inner.state);
        if st.closed {
            return Err(Error::Closed);
        }
        if !st.roots.contains_key(id) {
            return Err(no_root(id));
        }
        st.stop_book(id);
        let token = st.next_id();
        if let Some(root) = st.roots.get_mut(id) {
            if let Some(old) = root.link.take() {
                old.ctl.close();
            }
            root.link = Some(Link { token, ctl, can: can.to_vec(), unheard: true });
            tracing::info!(root = id, kind = root.def.kind.as_str(), can = ?can.iter().map(|c| c.as_str()).collect::<Vec<_>>(), "root connected");
        }
        st.set_root_state(id, RootState::Unknown, "", "");
        self.inner.notify();
        Ok(token)
    }

    /// Forgets a control connection that has closed.
    pub fn root_down(&self, id: &str, token: u64) {
        let mut st = lock(&self.inner.state);
        let Some(root) = st.roots.get_mut(id) else { return };
        if root.link.as_ref().is_none_or(|link| link.token != token) {
            return;
        }
        root.link = None;
        st.stop_book(id);
        st.set_root_state(id, RootState::Unknown, "", "");
        tracing::info!(root = id, "root disconnected");
        self.inner.notify();
    }

    /// Records what a root says it is doing. Title and artist are shown live and are never
    /// saved or logged.
    pub fn root_state(&self, id: &str, token: u64, report: RootReport<'_>) -> Result<(), Error> {
        let RootReport { state, title, artist } = report;
        if state == RootState::Unknown {
            return Err(Error::Invalid("a root's state is playing, paused or nothing".to_owned()));
        }
        let inner = &self.inner;
        let now = inner.clock.now();
        let mut st = lock(&inner.state);
        let stale = || Error::NotFound(format!("that connection is no longer the root {id:?}"));
        let root = st.roots.get_mut(id).ok_or_else(stale)?;
        let link = root.link.as_mut().filter(|link| link.token == token).ok_or_else(stale)?;
        let first = std::mem::replace(&mut link.unheard, false);
        let was = root.state;
        st.set_root_state(id, state, title, artist);
        if state == RootState::Playing && was != RootState::Playing && st.holders(id) == 0 {
            // Playing to nobody: allowed for a while, for setting up.
            st.arm_pause(id, now + inner.timings.idle_pause);
        }
        if first && state != RootState::Playing && st.wanted(id, now, &inner.timings) {
            st.ask_play(id); // the add-on came back while a speaker was listening
        }
        if was != state {
            tracing::info!(root = id, state = ?state, "root state");
        }
        inner.notify();
        Ok(())
    }

    /// Returns where a root's sound connection feeds whole frames.
    pub fn sound_sink(&self, id: &str) -> Result<SoundSink, Error> {
        let st = lock(&self.inner.state);
        let root = st.roots.get(id).ok_or_else(|| no_root(id))?;
        let generation = root.shared.sound_gen.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(SoundSink { shared: root.shared.clone(), generation })
    }
}

/// What a root says about itself on its control connection.
#[derive(Clone, Copy, Debug)]
pub struct RootReport<'a> {
    pub state: RootState,
    pub title: &'a str,
    pub artist: &'a str,
}

impl RootReport<'_> {
    /// A report with no title and no artist.
    pub fn state(state: RootState) -> Self {
        Self { state, title: "", artist: "" }
    }
}

/// Where one sound connection feeds a root's sound.
pub struct SoundSink {
    shared: Arc<RootShared>,
    generation: u64,
}

impl SoundSink {
    /// Takes whole frames. It returns false once a newer sound connection has taken over,
    /// or the root is gone. Sound that arrives while the root is not playing is dropped,
    /// never kept for later.
    pub fn feed(&self, frames: &[u8]) -> bool {
        if self.shared.sound_gen.load(Ordering::Relaxed) != self.generation {
            return false;
        }
        if self.shared.playing.load(Ordering::Relaxed) {
            for ring in lock(&self.shared.sinks).iter() {
                ring.write(frames);
            }
        }
        true
    }
}
