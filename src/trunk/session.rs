//! A branch's live stream: its listeners, the encoder most of them share and the ring that
//! feeds it. A listener sent a format of its own takes the root's raw sound instead.

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::activity::Departure;
use super::listener::{Arrival, Delivery, Guest, Listener, Own};
use super::pump::{Failed, fan_out, pump};
use super::registry::{Fallback, clip};
use super::{Error, Inner, Root, State, Trunk};
use crate::encode::{Format, Stopper};
use crate::lock;
use crate::pcm::{self, Ring};
use crate::stamp::Stamp;
use crate::store::Kind;

/// Encoded chunks a listener may fall behind by before it is let go (~0.8–1.5 s at 128 kbit/s).
const LISTENER_QUEUE: usize = 32;
/// Speakers that may play one address at once. Past this a newcomer is refused.
const MAX_LISTENERS: usize = 16;
/// Sound held back for a network receiver so a bursty feed does not stutter.
const RECEIVER_CUSHION: Duration = Duration::from_millis(60);
/// Local sources (browser and built-in tone) send steady 20 ms blocks over a local link.
const LOCAL_CUSHION: Duration = Duration::from_millis(40);
/// How often a listener's reading rate is worked out.
const RATE_EVERY: Duration = Duration::from_secs(2);

/// One branch's stream. Every speaker that fetches the address gets the same sound. Those sent
/// the format every speaker plays share one encoder.
pub(super) struct Session {
    id: u64,
    listeners: Vec<Slot>,
    /// Started for the first listener that takes the shared stream.
    shared: Option<Shared>,
}

/// The encoder a branch's listeners share, and the ring that feeds it.
struct Shared {
    ring: Arc<Ring>,
    tasks: [AbortHandle; 2],
    stopper: Stopper,
}

struct Slot {
    private: bool,
    player: Option<IpAddr>,
    said: String,
    arrival: Arrival,
    id: u64,
    tx: mpsc::Sender<Bytes>,
    since: Stamp,
    came: Instant,
    asked: bool,            // its root has been asked to play on this listener's account
    own: Option<Arc<Ring>>, // its own raw sound, when it does not share the encoder
    format: Format,
    fallback: Option<Fallback>,
    sent: Arc<AtomicU64>,
    mark: (u64, Instant), // bytes sent when the reading rate was last worked out
    kbps: Option<u32>,
}

/// One listener, as the pages show it.
pub(super) struct SlotView<'a> {
    pub id: u64,
    pub player: Option<IpAddr>,
    pub said: &'a str,
    pub since: Stamp,
    pub format: Format,
    pub fallback: Option<Fallback>,
    pub kbps: Option<u32>,
}

impl Session {
    pub(super) fn qualified_players(&self, now: Instant, delay: Duration) -> impl Iterator<Item = (IpAddr, u64)> + '_ {
        self.listeners
            .iter()
            .filter(move |s| now.saturating_duration_since(s.came) >= delay)
            .filter_map(|s| Some((s.player?, if s.arrival == Arrival::Seek { 0 } else { s.id })))
    }

    /// Each listener: who it is, since when, what it is sent and how fast it reads.
    pub(super) fn slots(&self) -> impl Iterator<Item = SlotView<'_>> + '_ {
        self.listeners.iter().map(|slot| SlotView {
            id: slot.id,
            player: slot.player,
            said: &slot.said,
            since: slot.since,
            format: slot.format,
            fallback: slot.fallback,
            kbps: slot.kbps,
        })
    }

    /// Works out how fast each listener has been reading, in kbit/s, every couple of seconds.
    pub(super) fn measure(&mut self, now: Instant) {
        for slot in &mut self.listeners {
            let elapsed = now.saturating_duration_since(slot.mark.1);
            if elapsed >= RATE_EVERY {
                let sent = slot.sent.load(Ordering::Relaxed);
                let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX).max(1);
                slot.kbps = Some(u32::try_from(sent.saturating_sub(slot.mark.0) * 8 / millis).unwrap_or(u32::MAX));
                slot.mark = (sent, now);
            }
        }
    }

    pub(super) fn has(&self, listener_id: u64) -> bool {
        self.listeners.iter().any(|slot| slot.id == listener_id)
    }

    pub(super) fn listener_since(&self) -> Option<Stamp> {
        self.listeners.iter().map(|slot| slot.since).min()
    }

    /// Reports whether some listener has stayed long enough to start a root by itself.
    pub(super) fn stayed(&self, now: Instant, start_after: Duration) -> bool {
        self.listeners.iter().any(|slot| now.saturating_duration_since(slot.came) >= start_after)
    }

    /// Reports, once for each listener, that it has stayed long enough to start a root.
    pub(super) fn due_to_start(&mut self, now: Instant, start_after: Duration) -> bool {
        let mut due = false;
        for slot in self.listeners.iter_mut().filter(|slot| !slot.asked && now.saturating_duration_since(slot.came) >= start_after) {
            slot.asked = true;
            due = true;
        }
        due
    }

    /// Notes that the root was asked to play for every listener so far, so none asks again.
    pub(super) fn mark_asked(&mut self) {
        for slot in &mut self.listeners {
            slot.asked = true;
        }
    }

    /// Stops the stream. Its listeners see the end, and the encoder is stopped.
    pub(super) fn stop(self) {
        let Some(shared) = self.shared else { return };
        for task in &shared.tasks {
            task.abort();
        }
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(shared.stopper.stop())),
            Err(_) => drop(shared.stopper), // dropping it stops the encoder too
        }
    }

    /// Every ring that takes this stream's sound: the shared encoder's, and each listener's own.
    fn rings(&self) -> impl Iterator<Item = Arc<Ring>> + '_ {
        self.shared.iter().map(|shared| shared.ring.clone()).chain(self.listeners.iter().filter_map(|slot| slot.own.clone()))
    }
}

impl Trunk {
    /// Reports whether a key names a branch. It starts nothing.
    pub fn has_key(&self, key: &str) -> bool {
        lock(&self.inner.state).keys.contains_key(key)
    }

    /// Connects a listener to the branch a key names. Attaching starts nothing by itself: the
    /// listener hears silence until the root plays. The root is asked to play once the
    /// listener has stayed, or at once on a controller's hint. Call it from inside the async
    /// runtime.
    pub fn attach(&self, key: &str, from: &str) -> Result<Listener, Error> {
        self.attach_guest(key, Guest { from, said: "", arrival: Arrival::Title, delivery: Delivery::usual() })
    }

    /// Connects a listener with what it is sent. One with a format of its own takes its
    /// root's raw sound from `Listener::sound`, and the caller encodes it. The rules treat it
    /// as any other listener.
    pub fn attach_guest(&self, key: &str, guest: Guest<'_>) -> Result<Listener, Error> {
        let mut st = lock(&self.inner.state);
        let branch_id = st.keys.get(key).cloned().ok_or_else(|| Error::NotFound("no such address".into()))?;
        self.attach_branch(&mut st, branch_id, guest)
    }

    pub(super) fn attach_branch(&self, st: &mut State, branch_id: String, guest: Guest<'_>) -> Result<Listener, Error> {
        let inner = &self.inner;
        if st.closed {
            return Err(Error::Closed);
        }
        let unknown = || Error::NotFound("no such address".to_owned());
        // A title takes a lane of the browser here, before anything is started for it.
        let root_id = st.take_lane(&branch_id)?;
        st.check_title_use(st.branches.get(&branch_id).ok_or_else(unknown)?)?;
        let root = st.roots.get(&root_id).ok_or_else(unknown)?;
        let own = guest.delivery.own();
        let ring = own.then(|| root.audio_ring());
        let root = root.shared.clone();
        self.open_session(st, &branch_id, &root_id, own)?;
        let id = st.next_id();
        let (tx, rx) = mpsc::channel(LISTENER_QUEUE);
        let now = inner.clock.now();
        let qualified = guest.arrival != Arrival::Title;
        let came = if qualified { now.checked_sub(inner.timings.start_after).unwrap_or(now) } else { now };
        let Delivery { format, fallback, sent, private } = guest.delivery;
        let mark = (sent.load(Ordering::Relaxed), now);
        let (player, said, since) = (guest.from.parse().ok(), clip(guest.said), inner.clock.wall());
        let slot = Slot {
            player,
            said,
            arrival: guest.arrival,
            id,
            tx,
            since,
            came,
            asked: false,
            own: ring.clone(),
            format,
            fallback,
            sent,
            mark,
            kbps: None,
            private,
        };
        let session = st.branches.get_mut(&branch_id).and_then(|b| b.session.as_mut()).ok_or_else(unknown)?;
        if session.listeners.len() >= MAX_LISTENERS {
            return Err(Error::Cannot(format!("an address plays to at most {MAX_LISTENERS} speakers at once")));
        }
        let session_id = session.id;
        session.listeners.push(slot);
        let count = session.listeners.len();
        if own {
            st.resink(&root_id);
        }
        self.listener_arrived(st, &branch_id, &root_id);
        if qualified {
            st.ask_play_for(&branch_id);
        }
        tracing::info!(branch = %branch_id, root = %root_id, from = guest.from, listeners = count, "listener attached");
        inner.notify();
        Ok(Listener { branch_id, session_id, id, rx, trunk: Arc::downgrade(inner), own: ring.map(|ring| Own { ring, root }) })
    }

    /// Ends one listener's stream at a parent's word. The speaker may ask again.
    pub fn disconnect(&self, listener_id: u64) -> Result<(), Error> {
        let mut st = lock(&self.inner.state);
        if st.pulls.stop(listener_id) {
            return Ok(());
        }
        let found = st.branches.iter().find_map(|(id, b)| b.session.as_ref().filter(|s| s.has(listener_id)).map(|s| (id.clone(), s.id)));
        let (branch_id, session_id) = found.ok_or_else(|| Error::NotFound("That speaker is no longer listening.".into()))?;
        tracing::info!(branch = %branch_id, "a parent disconnected a listener");
        self.inner.remove_listener(&mut st, &branch_id, session_id, listener_id);
        Ok(())
    }

    /// A branch got a listener. That cancels a planned pause, and starts the root at once
    /// if a controller's hint is fresh. Otherwise the root waits for the listener to stay.
    fn listener_arrived(&self, st: &mut State, branch_id: &str, root_id: &str) {
        let Some(branch) = st.branches.get(branch_id) else { return };
        let (holds, fresh) = (branch.holds(), branch.word_fresh(self.inner.clock.now(), self.inner.timings.word_ttl));
        if holds && st.serves(branch) {
            st.clear_pause(root_id);
        }
        if fresh {
            st.ask_play_for(branch_id);
        }
    }

    /// Makes sure a branch has a stream, and that the stream has its shared encoder when this
    /// listener takes it. A listener with a format of its own starts no encoder here.
    fn open_session(&self, st: &mut State, branch_id: &str, root_id: &str, own: bool) -> Result<(), Error> {
        let existing = st.branches.get(branch_id).and_then(|b| b.session.as_ref()).map(|s| (s.id, s.shared.is_some()));
        if existing.is_some_and(|(_, shared)| shared || own) {
            return Ok(());
        }
        let id = existing.map_or_else(|| st.next_id(), |(id, _)| id);
        let root = st.roots.get(root_id).ok_or_else(|| Error::NotFound("no such address".to_owned()))?;
        let shared = if own { None } else { Some(self.share(branch_id, id, root)?) };
        let Some(branch) = st.branches.get_mut(branch_id) else { return Ok(()) };
        match branch.session.as_mut() {
            Some(session) => session.shared = shared,
            None => branch.session = Some(Session { id, listeners: Vec::new(), shared }),
        }
        st.resink(root_id);
        Ok(())
    }

    /// Starts the encoder a branch's listeners share and the two tasks that feed and drain it.
    fn share(&self, branch_id: &str, session_id: u64, root: &Root) -> Result<Shared, Error> {
        let encoder = (self.inner.encoder)(Format::DEFAULT).map_err(|e| {
            tracing::error!(err = %e, "a stream could not start");
            Error::Internal("the stream could not start".to_owned())
        })?;
        let ring = root.audio_ring();
        let failed = Failed { trunk: Arc::downgrade(&self.inner), branch_id: branch_id.to_owned(), session_id };
        let lead = if encoder.prime_shared { encoder.lead_in } else { 0 };
        let pump = tokio::spawn(pump(encoder.input, ring.clone(), root.shared.clone(), failed.clone(), lead));
        let fan = tokio::spawn(fan_out(encoder.output, failed));
        Ok(Shared { ring, tasks: [pump.abort_handle(), fan.abort_handle()], stopper: encoder.stopper })
    }
}

impl Root {
    fn audio_ring(&self) -> Arc<Ring> {
        let cushion = if self.def.kind == Kind::Receiver { RECEIVER_CUSHION } else { LOCAL_CUSHION };
        Arc::new(Ring::new(pcm::BYTES_PER_SEC, usize::try_from(pcm::bytes_for(cushion)).unwrap_or(0)))
    }
}

impl Inner {
    /// Takes a listener out of its session, whether it left or was let go.
    pub(super) fn remove_listener(&self, st: &mut State, branch_id: &str, session_id: u64, listener_id: u64) {
        let now = self.clock.now();
        st.update_remote(now, self.timings.start_after);
        let served = st.branches.get(branch_id).is_some_and(|b| st.serves(b));
        let Some(branch) = st.branches.get_mut(branch_id) else { return };
        let held = served && branch.holds();
        let (root_id, label, site) = (branch.root_id().to_owned(), branch.def.label.clone(), branch.def.book_site().map(str::to_owned));
        let Some(session) = branch.session.as_mut().filter(|s| s.id == session_id) else { return };
        let asked = session.listeners.iter().any(|slot| slot.id == listener_id && slot.asked);
        let Some(at) = session.listeners.iter().position(|slot| slot.id == listener_id) else { return }; // already let go
        let slot = session.listeners.remove(at);
        if session.listeners.is_empty() {
            st.end_session(branch_id);
        } else if slot.own.is_some() {
            st.resink(&root_id); // its own ring takes no more sound
        }
        if held && st.holders(&root_id) == 0 {
            st.arm_departure(&root_id, now + self.timings.pause_after, asked);
        }
        st.update_remote(now, self.timings.start_after);
        if slot.own.is_some() {
            st.known.stayed(slot.player, now.saturating_duration_since(slot.came), (now, self.clock.wall()));
        }
        let (source, speaker) = (st.source_name(&root_id, site.as_deref()), st.known.name_for(slot.player, &slot.said));
        let departure =
            Departure { branch_id: branch_id.to_owned(), label, source, player: slot.player, speaker, since: slot.since, came: slot.came, left: Some(now) };
        if !slot.private {
            st.activity.leave(departure);
        }
        tracing::info!(branch = branch_id, root = %root_id, "listener left");
        self.notify();
    }

    /// Hands a piece of the encoded stream to a session's listeners. A listener whose queue
    /// is full has stopped reading: it is let go, not buffered.
    pub(super) fn offer(&self, branch_id: &str, session_id: u64, chunk: &Bytes) {
        let mut st = lock(&self.state);
        let Some(session) = st.session_mut(branch_id, session_id) else { return };
        let behind: Vec<u64> = session
            .listeners
            .iter()
            .filter(|slot| slot.own.is_none() && matches!(slot.tx.try_send(chunk.clone()), Err(mpsc::error::TrySendError::Full(_))))
            .map(|slot| slot.id)
            .collect();
        for listener_id in behind {
            static DROPPED_LISTENERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dropped = DROPPED_LISTENERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            tracing::info!(branch = branch_id, dropped_listeners = dropped, "a listener stopped reading");
            self.remove_listener(&mut st, branch_id, session_id, listener_id);
        }
    }

    /// The encoder stopped by itself. The stream ends; a speaker that still wants it fetches again.
    pub(super) fn session_failed(&self, branch_id: &str, session_id: u64) {
        let mut st = lock(&self.state);
        if st.session_mut(branch_id, session_id).is_none() {
            return;
        }
        let Some(branch) = st.branches.get(branch_id) else { return };
        let (held, root_id) = (branch.holds(), branch.root_id().to_owned());
        let asked = branch.session.as_ref().is_some_and(|s| s.listeners.iter().any(|slot| slot.asked));
        st.end_session(branch_id);
        if held && st.holders(&root_id) == 0 {
            st.arm_departure(&root_id, self.clock.now() + self.timings.pause_after, asked);
        }
        tracing::warn!(branch = branch_id, "the encoder stopped; the stream was ended");
        self.notify();
    }
}

impl State {
    fn session_mut(&mut self, branch_id: &str, session_id: u64) -> Option<&mut Session> {
        self.branches.get_mut(branch_id)?.session.as_mut().filter(|s| s.id == session_id)
    }

    /// Stops a branch's stream and lets its listeners go.
    pub(super) fn end_session(&mut self, branch_id: &str) {
        self.release_title(branch_id);
        let Some(branch) = self.branches.get_mut(branch_id) else { return };
        let Some(session) = branch.session.take() else { return };
        let (def, root_id) = (branch.def.clone(), branch.root_id().to_owned());
        self.stop_session(&def, session);
        self.resink(&root_id);
        self.return_lane(branch_id);
    }

    /// Stops a stream. The listeners still connected to it have left, and are noted as such.
    pub(super) fn stop_session(&mut self, def: &crate::store::Branch, session: Session) {
        let source = self.source_name(&def.root_id, def.book_site());
        for slot in session.listeners.iter().filter(|s| !s.private) {
            let (branch_id, label, speaker) = (def.id.clone(), def.label.clone(), self.known.name_for(slot.player, &slot.said));
            let (player, since, came) = (slot.player, slot.since, slot.came);
            self.activity.leave(Departure { branch_id, label, source: source.clone(), player, speaker, since, came, left: None });
        }
        session.stop();
    }

    /// Works out how fast every listener has been reading.
    pub(super) fn measure(&mut self, now: Instant) {
        for session in self.branches.values_mut().filter_map(|b| b.session.as_mut()) {
            session.measure(now);
        }
    }

    /// Tells a root's sound path which streams take its sound now.
    pub(super) fn resink(&mut self, root_id: &str) {
        let rings: Vec<Arc<Ring>> =
            self.branches.values().filter(|b| b.root_id() == root_id && self.audible(b)).filter_map(|b| b.session.as_ref()).flat_map(Session::rings).collect();
        if let Some(root) = self.roots.get(root_id) {
            *lock(&root.shared.sinks) = rings;
        }
    }
}
