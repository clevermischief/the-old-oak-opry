//! Connected direct listeners. A caller hears a title at once and is on trial until it has
//! stayed: until then it is no listener, and nothing is kept of it. The trunk clock
//! controls remote expiry and how long a speaker counts as moving within a title.
use super::{Delivery, Error, Listening, Sound, SourceNow, SpeakerNow, State, Taking, Trunk, activity::Departure};
use crate::{
    direct::{Request, Target},
    lock,
    secret::Key,
    stamp::Stamp,
};
use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// How long after a speaker's stream ends it still counts as moving within the same title
///. A first figure, until a speaker has been timed.
const MOVING_WITHIN: Duration = Duration::from_secs(30);
pub(super) struct Slot {
    account: String,
    book: String,
    title: String,
    label: String,
    source: &'static str,
    ip: IpAddr,
    name: String,
    pub since: Stamp,
    came: Instant,
    delivery: Delivery,
    profile: (u32, u8),
    asking: bool,
    stop: watch::Sender<bool>,
    qualified: bool,
    last: Option<(Instant, u64)>,
    kbps: Option<u32>,
    /// The catalog's id for the address it asked on. None on the Remote Control address.
    stream: Option<String>,
}
#[derive(Default)]
pub(super) struct Pulls {
    slots: BTreeMap<u64, Slot>,
    choices: BTreeMap<(IpAddr, String), Choice>,
    notices: BTreeMap<IpAddr, (Instant, String)>,
}
struct Choice {
    key: Key,
    account: String,
    seq: u64,
    until: Option<Instant>,
    /// When the stream that made this choice ended. None while it is still connected.
    left: Option<Instant>,
    last_seek: Option<Request>,
}
pub(crate) struct Pull {
    trunk: Trunk,
    _reconnecting: Option<std::sync::Arc<()>>,
    id: u64,
    pub ip: IpAddr,
    pub said: String,
    key: Key,
    pub stop: watch::Receiver<bool>,
    request: Option<Request>,
    remote: bool,
    /// The speaker is moving within the title it is playing: a listener at once.
    moving: bool,
    trial: Option<crate::direct::Trial>,
    /// What its address asks of the title, held back until it has stayed.
    held: Option<Request>,
}
impl Drop for Pull {
    fn drop(&mut self) {
        let now = self.trunk.inner.clock.now();
        let mut st = lock(&self.trunk.inner.state);
        let Some(slot) = st.pulls.slots.remove(&self.id) else { return };
        if let Some(choice) = st.pulls.choices.get_mut(&(slot.ip, self.said.clone()))
            && choice.seq == self.id
        {
            choice.until = Some(now + Duration::from_secs(300));
            choice.left = Some(now);
        }
        if slot.delivery.format != crate::encode::Format::DEFAULT && !*slot.stop.borrow() {
            st.known.stayed(Some(slot.ip), now.saturating_duration_since(slot.came), (now, self.trunk.inner.clock.wall()));
        }
        if slot.qualified && !slot.delivery.private {
            st.activity.leave(Departure {
                branch_id: slot.book,
                label: slot.title,
                source: format!("{} · {}", slot.source, slot.label),
                player: Some(slot.ip),
                speaker: slot.name,
                since: slot.since,
                came: slot.came,
                left: Some(now),
            });
        }
    }
}
impl Pull {
    /// Records what the caller's address asks, before anything is started for it.
    pub(crate) fn asked(&mut self, request: Option<Request>, remote: bool, moving: bool) {
        (self.request, self.remote, self.moving) = (request, remote, moving);
        let part = match request {
            Some(Request::Chapter(number)) if !remote => Some(number),
            _ => None,
        };
        let mut st = lock(&self.trunk.inner.state);
        let named = st.direct.lookup(self.key.reveal()).map(|(book, _, account)| super::apps::stream_id(book, account, part));
        if let Some(slot) = st.pulls.slots.get_mut(&self.id).filter(|_| !remote) {
            slot.stream = named;
        }
    }
    /// Checks that the caller may still play this, and says whether what its address asks
    /// is new: a speaker asking for the same thing twice carries on instead.
    fn admitted(&self, st: &State, target: &Target) -> Result<bool, Error> {
        if !st.direct.accounts.get(&target.account_id).is_some_and(|a| a.key.matches(target.account.key.reveal()) && a.items.contains(&target.item)) {
            return Err(Error::Cannot("The listening account has changed.".into()));
        }
        let old = st.pulls.choices.get(&(self.ip, self.said.clone()));
        if self.remote
            && old.is_none_or(|c| {
                c.seq > self.id || !c.key.matches(self.key.reveal()) || c.account != target.account_id || st.browser_choice_since(self.ip, c.seq)
            })
        {
            return Err(Error::Cannot("The speaker selected another recording.".into()));
        }
        if !st.pulls.slots.contains_key(&self.id) {
            return Err(Error::Closed);
        }
        let same = old.is_some_and(|c| c.account == target.account_id && c.key.matches(self.key.reveal()) && c.last_seek == self.request);
        Ok(self.request.is_some() && !same)
    }
    /// Remembers this title as the speaker's choice, for its Remote Control address and for
    /// telling when it moves within the title.
    fn chosen(&self, st: &mut State, target: &Target) {
        let speaker = (self.ip, self.said.clone());
        if st.pulls.choices.get(&speaker).is_none_or(|c| c.seq <= self.id) {
            let (key, account) = (self.key.clone(), target.account_id.clone());
            st.pulls.choices.insert(speaker, Choice { key, account, seq: self.id, until: None, left: None, last_seek: self.request });
        }
        st.pulls.notices.remove(&self.ip);
    }
    /// A listener joins the title's session, and what its address asks is done at once. For
    /// a speaker that has waited out a spoken count, or is moving within the title.
    pub(crate) fn qualify(&self, target: &Target) -> Result<crate::direct::Feed, Error> {
        let mut st = lock(&self.trunk.inner.state);
        let apply = self.admitted(&st, target)?;
        self.chosen(&mut st, target);
        self.trunk.direct_sessions().listen(target.clone(), apply.then_some(self.request).flatten(), self.moving)
    }
    /// The title's sound for a caller from its first moment. A speaker moving within the
    /// title is a listener at once. Anyone else is on trial: it joins what a listener is
    /// already hearing, or starts the title in a session of its own, and nothing is kept.
    pub(crate) async fn start(&mut self, target: &Target) -> Result<crate::direct::Feed, Error> {
        let sessions = self.trunk.direct_sessions().clone();
        sessions.settled(target).await;
        // A speaker on its Remote Control address is known by the title it chose before.
        if self.moving || self.remote {
            let feed = self.qualify(target)?;
            self.heard();
            return Ok(feed);
        }
        let fresh = self.admitted(&lock(&self.trunk.inner.state), target)?;
        self.held = fresh.then_some(self.request).flatten();
        if let Some(feed) = sessions.join(target) {
            return Ok(feed);
        }
        let (trial, feed) = sessions.trial(target.clone(), self.held).await?;
        self.trial = Some(trial);
        Ok(feed)
    }
    /// The caller has stayed: it is a listener. Its trial becomes the listener's session, and
    /// what its address asked of a title others were hearing is done now. Returns the sound to
    /// change to, when it changed.
    pub(crate) fn stay(&mut self, target: &Target) -> Result<Option<crate::direct::Feed>, Error> {
        if self.moving || self.remote {
            return Ok(None);
        }
        {
            let mut st = lock(&self.trunk.inner.state);
            self.admitted(&st, target)?;
            self.chosen(&mut st, target);
        }
        self.heard();
        let sessions = self.trunk.direct_sessions().clone();
        let asked = self.held.take();
        if let Some(mut trial) = self.trial.take() {
            if sessions.promote(&mut trial) {
                return Ok(None);
            }
            // Another caller's session for this listener and title began first: move to it.
        } else if asked.is_none() {
            return Ok(None);
        }
        sessions.listen(target.clone(), asked, false).map(Some)
    }
    pub fn heard(&self) {
        if let Some(slot) = lock(&self.trunk.inner.state).pulls.slots.get_mut(&self.id) {
            slot.qualified = true;
        }
    }
}
impl Trunk {
    pub(crate) fn direct_notice(&self, ip: IpAddr, message: String) {
        let mut st = lock(&self.inner.state);
        let now = self.inner.clock.now();
        st.pulls.notices.retain(|_, (until, _)| *until > now);
        if st.pulls.notices.len() < 64 || st.pulls.notices.contains_key(&ip) {
            st.pulls.notices.insert(ip, (now + Duration::from_secs(300), message));
        }
    }
    pub(crate) fn direct_notices(&self) -> Vec<(IpAddr, String)> {
        let now = self.inner.clock.now();
        lock(&self.inner.state).pulls.notices.iter().filter(|(_, (until, _))| *until > now).map(|(ip, (_, why))| (*ip, why.clone())).collect()
    }
    pub(crate) fn direct_pull(&self, target: &Target, who: (IpAddr, &str), key: &str, (delivery, profile): (Delivery, (u32, u8))) -> Result<Pull, Error> {
        let (ip, said) = who;
        let mut st = lock(&self.inner.state);
        if st.closed || st.pulls.slots.len() >= 64 {
            return Err(Error::Cannot("All direct listener slots are in use.".into()));
        }
        let id = st.next_id();
        let (stop, rx) = watch::channel(false);
        let name = st.known.name_for(Some(ip), said);
        let asking = st.known.asking(Some(ip), said);
        st.pulls.slots.insert(
            id,
            Slot {
                account: target.account_id.clone(),
                book: target.book_id.clone(),
                title: target.title.clone(),
                label: target.account.label.clone(),
                source: target.account.protocol.integration().name,
                ip,
                name,
                since: self.inner.clock.wall(),
                came: self.inner.clock.now(),
                delivery,
                profile,
                asking,
                stop,
                qualified: false,
                kbps: None,
                last: None,
                stream: None,
            },
        );
        Ok(Pull {
            trunk: self.clone(),
            _reconnecting: self.direct_sessions().reconnect(target),
            id,
            ip,
            said: super::registry::clip(said),
            key: Key::from_value(key),
            stop: rx,
            request: None,
            remote: false,
            moving: false,
            trial: None,
            held: None,
        })
    }
    /// Whether this speaker is moving within a title: it last played this title for this
    /// listener, on any of its addresses, and that stream is still connected or ended moments
    /// ago. Such a speaker is a listener at once. Another device asking for the same address
    /// is not.
    pub(crate) fn direct_moving(&self, target: &Target, ip: IpAddr, said: &str) -> bool {
        let now = self.inner.clock.now();
        let st = lock(&self.inner.state);
        let Some(c) = st.pulls.choices.get(&(ip, super::registry::clip(said))) else { return false };
        let same_title = st.direct.lookup(c.key.reveal()).is_some_and(|(book, _, _)| book == target.book_id);
        let recent = c.left.is_none_or(|left| now.saturating_duration_since(left) <= MOVING_WITHIN);
        same_title && c.account == target.account_id && recent && !st.browser_choice_since(ip, c.seq)
    }
    pub(crate) fn direct_choice(&self, ip: IpAddr, said: &str) -> Option<(String, String)> {
        let now = self.inner.clock.now();
        let mut st = lock(&self.inner.state);
        st.pulls.choices.retain(|_, c| c.until.is_none_or(|u| u > now));
        let c = st.pulls.choices.get(&(ip, super::registry::clip(said)))?;
        if st.browser_choice_since(ip, c.seq) {
            return None;
        }
        Some((c.key.reveal().into(), c.account.clone()))
    }
}
impl Pulls {
    /// The catalog's ids of the addresses listeners are hearing one listener's title on.
    pub(super) fn streams(&self, account: &str, book: &str) -> Vec<String> {
        let hearing = |s: &&Slot| s.qualified && s.account == account && s.book == book;
        let ids: std::collections::BTreeSet<&String> = self.slots.values().filter(hearing).filter_map(|s| s.stream.as_ref()).collect();
        ids.into_iter().cloned().collect()
    }
    pub(super) fn stop(&self, id: u64) -> bool {
        self.slots.get(&id).is_some_and(|s| s.stop.send(true).is_ok())
    }
    pub(super) fn close(&self) {
        for s in self.slots.values() {
            let _ = s.stop.send(true);
        }
    }
    pub(super) fn rate(&mut self, now: Instant) {
        self.choices.retain(|_, c| c.until.is_none_or(|until| until > now));
        self.notices.retain(|_, (until, _)| *until > now);
        for s in self.slots.values_mut() {
            let bytes = s.delivery.sent.load(Ordering::Relaxed);
            if let Some((at, before)) = s.last {
                let elapsed = now.saturating_duration_since(at).as_secs_f64();
                if elapsed < 2.0 {
                    continue;
                }
                s.kbps = Some(((bytes.saturating_sub(before) as f64) * 0.008 / elapsed).round() as u32);
            }
            s.last = Some((now, bytes));
        }
    }
}
impl State {
    pub(super) fn direct_activity(&self, sessions: &crate::direct::Sessions, live: &mut Vec<Listening>, playing: &mut Vec<SourceNow>) {
        for (id, s) in &self.pulls.slots {
            let source = format!("{} · {}", s.source, s.label);
            live.push(Listening {
                branch_id: s.book.clone(),
                label: s.title.clone(),
                source: source.clone(),
                from: s.ip.to_string(),
                speaker: s.name.clone(),
                since: s.since,
            });
            let session = format!("{}:{}", s.book, s.account);
            let status = sessions.status(&s.book, &s.account);
            let index = playing.iter().position(|v| v.root_id == session).unwrap_or_else(|| {
                playing.push(SourceNow {
                    root_id: session,
                    kind: "direct".into(),
                    name: source,
                    state: status.as_ref().map(|(state, _, _)| *state),
                    codec: status.as_ref().map(|(_, _, codec)| codec.clone()).unwrap_or_default(),
                    title: s.title.clone(),
                    artist: String::new(),
                    sound: status.as_ref().map(|(_, sound, _)| *sound).unwrap_or(Sound { rate: 0, bits: 0, channels: 0 }),
                    speakers: Vec::new(),
                });
                playing.len() - 1
            });
            let speaker = SpeakerNow {
                listener: Some(*id),
                from: s.ip.to_string(),
                name: s.name.clone(),
                asking: s.asking,
                profile: Some(s.profile),
                branch_id: s.book.clone(),
                label: s.title.clone(),
                taking: if s.qualified && status.is_some_and(|(state, _, _)| state == super::RootState::Playing) { Taking::Playing } else { Taking::Waiting },
                step: None,
                format: s.delivery.format,
                fallback: s.delivery.fallback,
                kbps: s.kbps,
                since: Some(s.since),
            };
            playing[index].speakers.push(speaker);
        }
    }
}
