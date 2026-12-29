//! The rules, from the architecture's "Who decides what":
//!
//! 1. A short fetch never starts a root. A listener that stays does. So does a controller's
//!    hint that the speaker is playing, which is quicker.
//! 2. Pause needs no one's word. Losing the listener, or a hint that the speaker stopped,
//!    is enough.
//! 3. A root that plays with nobody listening is paused after a while.
//! 4. Hints are optional. Without any controller every address is still served and every
//!    rule here still works. The trunk knows nothing about what kind of speaker is listening.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::admin::{no_branch, no_root};
use super::{Branch, Command, Error, Hint, Report, RootState, State, Timings, Trunk};
use crate::lock;

const MAX_SPEAKER: usize = 80;

impl Trunk {
    /// Records a controller's hint: the speaker on this branch is playing, paused or gone.
    /// A controller repeats "playing" while it lasts; only the first one asks the root to
    /// play, so a parent who pauses the source is not overruled.
    pub fn set_listening(&self, branch_id: &str, hint: Hint, speaker: &str) -> Result<(), Error> {
        if speaker.len() > MAX_SPEAKER {
            return Err(Error::Invalid(format!("a speaker's name has at most {MAX_SPEAKER} characters")));
        }
        let inner = &self.inner;
        let now = inner.clock.now();
        let mut st = lock(&inner.state);
        let branch = st.branches.get_mut(branch_id).ok_or_else(|| no_branch(branch_id))?;
        let root_id = branch.root_id().to_owned();
        let held = branch.holds();
        let fresh = branch.word_fresh(now, inner.timings.word_ttl);
        branch.report = Some(Report { hint, speaker: speaker.to_owned(), at: now, wall: inner.clock.wall() });
        if hint == Hint::Playing && branch.has_listener() {
            st.clear_pause(&root_id);
            if !fresh {
                st.ask_play_for(branch_id);
            }
        } else if held && st.holders(&root_id) == 0 {
            st.arm_pause(&root_id, now + inner.timings.pause_after);
        }
        inner.notify();
        Ok(())
    }

    /// Passes on a parent's button.
    pub fn command(&self, root_id: &str, cmd: Command) -> Result<(), Error> {
        let st = lock(&self.inner.state);
        let root = st.roots.get(root_id).ok_or_else(|| no_root(root_id))?;
        if !root.def.enabled && cmd != Command::Pause {
            return Err(Error::Cannot(format!("{root_id:?} is switched off")));
        }
        st.send_to(root_id, cmd)
    }

    /// Applies the timed rules. A listener that has stayed starts its root. A root whose
    /// pause time has come is asked to pause, if it still plays and still has nobody
    /// listening.
    pub fn tick(&self, now: Instant) {
        let idle_pause = self.inner.timings.idle_pause;
        let start_after = self.inner.timings.start_after;
        let visit_after = self.inner.timings.visit_after;
        let mut st = lock(&self.inner.state);
        st.update_remote(now, start_after);
        st.settle_holds(now);
        let wall = self.inner.clock.wall();
        let added_visits = st.settle_activity(now, visit_after, wall);
        st.formats.settle(now);
        let days = st.activity.days();
        self.inner.persist_visits(&added_visits, days, wall);
        st.known.settle(days, wall);
        st.measure(now);
        let stayed: Vec<String> = st
            .branches
            .values_mut()
            .filter_map(|b| {
                let due = b.session.as_mut().is_some_and(|s| s.due_to_start(now, start_after));
                due.then(|| b.def.id.clone())
            })
            .collect();
        for branch_id in stayed {
            // Not if a controller has said the speaker stopped.
            if st.branches.get(&branch_id).is_some_and(Branch::holds) {
                st.ask_play_for(&branch_id);
            }
        }
        let due: Vec<String> = st.roots.values().filter(|r| r.pause_at.is_some_and(|at| now >= at)).map(|r| r.def.id.clone()).collect();
        for id in due {
            st.clear_pause(&id);
            if st.holders(&id) == 0 && st.send_to(&id, Command::Pause).is_ok() {
                // Ask again if it keeps playing to nobody.
                st.arm_pause(&id, now + idle_pause);
            }
        }
        if st.activity.take_unsaved() | st.known.take_unsaved() {
            // A speaker first counts just as its title starts. Keep audio moving even
            // when writing the collection takes longer than a browser sound block allows.
            let write = self.inner.prepare_save(&st);
            drop(st);
            let _ = write();
        }
    }
}

impl Branch {
    pub(super) fn has_listener(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.listener_since().is_some())
    }

    /// Reports whether this branch keeps its root playing: a listener is attached and
    /// no controller has said the speaker stopped.
    pub(super) fn holds(&self) -> bool {
        let stopped = self.report.as_ref().is_some_and(|r| r.hint != Hint::Playing);
        self.has_listener() && !stopped
    }

    /// Reports whether a controller's "playing" is recent enough to start a root.
    pub(super) fn word_fresh(&self, now: Instant, ttl: Duration) -> bool {
        self.report.as_ref().is_some_and(|r| r.hint == Hint::Playing && now.saturating_duration_since(r.at) < ttl)
    }
}

impl State {
    pub(super) fn holders(&self, root_id: &str) -> usize {
        self.branches.values().filter(|b| b.root_id() == root_id && self.serves(b) && b.holds()).count()
    }

    /// Reports whether some branch asks for a root: a listener is attached, and either
    /// a controller's hint is fresh or the listener has stayed and the speaker has not stopped.
    pub(super) fn wanted(&self, root_id: &str, now: Instant, timings: &Timings) -> bool {
        self.branches.values().filter(|b| b.root_id() == root_id && b.def.book.is_none() && b.has_listener()).any(|b| {
            let stayed = b.session.as_ref().is_some_and(|s| s.stayed(now, timings.start_after));
            b.word_fresh(now, timings.word_ttl) || (stayed && b.holds())
        })
    }

    /// Plans a pause, keeping an earlier plan if there is one.
    pub(super) fn arm_pause(&mut self, root_id: &str, at: Instant) {
        self.arm_departure(root_id, at, false);
    }

    /// A qualified listener can leave after Play was issued but before its state report arrives.
    pub(super) fn arm_departure(&mut self, root_id: &str, at: Instant, asked: bool) {
        let Some(root) = self.roots.get_mut(root_id) else { return };
        if root.state == RootState::Playing || asked {
            root.pause_at = Some(root.pause_at.map_or(at, |planned| planned.min(at)));
        }
    }

    pub(super) fn clear_pause(&mut self, root_id: &str) {
        if let Some(root) = self.roots.get_mut(root_id) {
            root.pause_at = None;
        }
    }

    /// Asks a branch's root to play, and notes that this listener has had its ask.
    pub(super) fn ask_play_for(&mut self, branch_id: &str) {
        let Some(branch) = self.branches.get_mut(branch_id) else { return };
        if let Some(session) = branch.session.as_mut() {
            session.mark_asked();
        }
        let root_id = branch.root_id().to_owned();
        if branch.def.book.is_some() {
            self.request_title(branch_id);
        } else {
            if let Some(root) = self.roots.get_mut(&root_id) {
                root.browser.last_book = None;
            }
            self.ask_play(&root_id);
        }
    }

    /// Asks a root to play, unless it is switched off or already playing.
    pub(super) fn ask_play(&self, root_id: &str) {
        let Some(root) = self.roots.get(root_id) else { return };
        if root.def.enabled && root.state != RootState::Playing {
            let _ = self.send_to(root_id, Command::Play);
        }
    }

    /// Sends one command to a root's add-on, if it is there and able.
    pub(super) fn send_to(&self, root_id: &str, cmd: Command) -> Result<(), Error> {
        let root = self.roots.get(root_id).ok_or_else(|| no_root(root_id))?;
        let word = cmd.as_str();
        let link = root.link.as_ref().ok_or_else(|| Error::Cannot(format!("{root_id:?} is not running")))?;
        if !link.can.contains(&cmd) {
            return Err(Error::Cannot(format!("{root_id:?} does not take {word:?}")));
        }
        link.ctl.send(cmd).map_err(|e| Error::Cannot(format!("{root_id:?} did not take {word:?}: {e}")))?;
        tracing::info!(root = root_id, cmd = word, "root asked");
        Ok(())
    }

    /// Updates a root's state and what follows from it.
    pub(super) fn set_root_state(&mut self, root_id: &str, state: RootState, title: &str, artist: &str) {
        let Some(root) = self.roots.get_mut(root_id) else { return };
        let stopped = root.state == RootState::Playing && state != RootState::Playing;
        root.state = state;
        root.title = clip(title);
        root.artist = clip(artist);
        root.shared.playing.store(root.def.enabled && state == RootState::Playing, Ordering::Relaxed);
        // A root that has stopped needs no pause. One that only went from nothing to paused may still be
        // starting for a listener who has already left, and the pause planned for it stands.
        if stopped {
            root.pause_at = None;
        }
    }
}

/// Keeps a title to a sensible length without cutting a character in half.
fn clip(text: &str) -> String {
    const MAX: usize = 200;
    let mut end = text.len().min(MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
