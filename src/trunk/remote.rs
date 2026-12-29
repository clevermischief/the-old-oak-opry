//! A player's verified title is remembered until five minutes after its own listener leaves.
use super::listener::{Arrival, Delivery, Guest};
use super::{Error, Listener, State, Trunk};
use crate::stamp::Stamp;
use crate::{browser::SeekTarget, lock};
use std::{
    collections::HashMap,
    net::IpAddr,
    time::{Duration, Instant},
};

pub(super) const WINDOW: Duration = Duration::from_secs(300);

/// What kind of immediate spoken cue introduces a browser-played stream before its audio begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntroKind {
    None,
    Audiobook,
    Music,
    WebStream,
}

#[derive(Default)]
pub(super) struct Remote {
    choices: HashMap<IpAddr, Choice>,
    pending: HashMap<u64, Pending>,
    seeking: HashMap<String, (u64, String)>,
}

/// A speaker's request that is announcing or counting down before it listens.
struct Pending {
    player: IpAddr,
    until: Instant,
    said: String,
    branch: String,
    came: Stamp,
}

/// A speaker counting down to its title, as the Activity page shows it.
pub(super) struct Waiting<'a> {
    pub player: IpAddr,
    pub said: &'a str,
    pub branch: &'a str,
    pub came: Stamp,
}

struct Choice {
    branch: String,
    until: Option<Instant>,
    // A qualified title or Resume fetch enables a new intentional seek to the same target.
    neutral: u64,
    action: Option<(u64, SeekTarget, bool)>,
}

pub(crate) struct RemoteRequest {
    trunk: Trunk,
    player: IpAddr,
    token: u64,
    qualified_at: Instant,
    branch: String,
    root: String,
    connection: u64,
    said: String,
    delivery: Delivery, // what the player is sent
    pub announcement: String,
}

impl Drop for RemoteRequest {
    fn drop(&mut self) {
        let mut st = lock(&self.trunk.inner.state);
        st.remote.pending.remove(&self.token);
        if st.remote.seeking.get(&self.root).is_some_and(|(id, _)| *id == self.token) {
            st.remote.seeking.remove(&self.root);
        }
    }
}

impl RemoteRequest {
    pub fn qualification_wait(&self) -> Duration {
        self.qualified_at.saturating_duration_since(self.trunk.inner.clock.now())
    }
    /// What the listeners this request makes are sent: a player with a format of its own
    /// takes the root's raw sound.
    pub fn delivered(mut self, delivery: Delivery) -> Self {
        self.delivery = delivery;
        self
    }

    pub fn listen(&self) -> Result<Listener, Error> {
        let mut st = lock(&self.trunk.inner.state);
        self.check(&st)?;
        let from = self.player.to_string();
        let guest = Guest { from: &from, said: &self.said, arrival: Arrival::Resume, delivery: self.delivery.clone() };
        self.trunk.attach_branch(&mut st, self.branch.clone(), guest)
    }

    fn check(&self, st: &State) -> Result<(), Error> {
        let current = st.remote.pending.get(&self.token).is_some_and(|pending| pending.until > self.trunk.inner.clock.now());
        let same_connection = st.roots.get(&self.root).and_then(|root| root.link.as_ref()).is_some_and(|link| link.token == self.connection);
        if !current || !same_connection || !st.remote.choices.get(&self.player).is_some_and(|c| c.branch == self.branch) {
            return Err(Error::Cannot("Select a title to listen.".into()));
        }
        Ok(())
    }

    pub fn recording(&self) -> (&Trunk, &str) {
        (&self.trunk, &self.branch)
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn navigation(&self) -> Result<std::sync::Arc<tokio::sync::RwLock<()>>, Error> {
        self.trunk.browser_navigation(&self.root)
    }

    /// None means a previously applied seek track is reconnecting.
    pub fn begin_seek(&self, target: SeekTarget) -> Result<Option<(String, Vec<String>)>, Error> {
        let mut st = lock(&self.trunk.inner.state);
        st.update_remote(self.trunk.inner.clock.now(), self.trunk.inner.timings.start_after);
        self.check(&st)?;
        let choice = st.remote.choices.get(&self.player).ok_or(Error::Closed)?;
        if choice.neutral > self.token {
            return Err(Error::Cannot("The selected track changed.".into()));
        }
        let branch = st.branches.get(&self.branch).ok_or(Error::Closed)?;
        st.check_title_use(branch)?;
        if let Some((issued, previous, confirmed)) = choice.action.filter(|(issued, _, _)| *issued > choice.neutral) {
            if previous == target && confirmed {
                return Ok(None);
            }
            if self.token < issued || previous == target {
                return Err(Error::Cannot("Select the title again before seeking.".into()));
            }
        }
        let title = branch.def.label.clone();
        let current = st.selection(&self.root).filter(|s| s.branch == self.branch).and_then(|s| s.current.clone());
        let addresses = current.map(|a| vec![a]).unwrap_or_else(|| st.candidates(branch).into_iter().map(|c| c.address).collect());
        st.remote.seeking.insert(self.root.clone(), (self.token, self.branch.clone()));
        Ok(Some((title, addresses)))
    }

    pub fn mark_seek_sent(&self, target: SeekTarget) -> Result<(), Error> {
        let mut st = lock(&self.trunk.inner.state);
        self.check(&st)?;
        let choice = st.remote.choices.get_mut(&self.player).ok_or(Error::Closed)?;
        if choice.neutral > self.token {
            return Err(Error::Cannot("The selected track changed.".into()));
        }
        choice.action = Some((self.token, target, false));
        Ok(())
    }

    pub fn seek_confirmed(&self, target: SeekTarget) {
        let mut st = lock(&self.trunk.inner.state);
        if let Some(choice) = st.remote.choices.get_mut(&self.player)
            && choice.action == Some((self.token, target, false))
        {
            choice.action = Some((self.token, target, true));
        }
    }

    pub fn listen_after_seek(&self, preferred: Option<&str>) -> Result<Listener, Error> {
        let mut st = lock(&self.trunk.inner.state);
        self.check(&st)?;
        let from = self.player.to_string();
        let guest = Guest { from: &from, said: &self.said, arrival: Arrival::Seek, delivery: self.delivery.clone() };
        let listener = self.trunk.attach_branch(&mut st, self.branch.clone(), guest)?;
        if let Some(address) = preferred
            && let Some(s) = st.roots.get_mut(&self.root).and_then(|r| r.browser.selection.as_mut()).filter(|s| s.branch == self.branch && s.current.is_none())
            && let Some(i) = s.copies.iter().position(|c| c.address == address)
        {
            s.copies.swap(0, i);
        }
        Ok(listener)
    }
}

impl State {
    /// The speakers announcing or counting down before they listen.
    pub(super) fn waiting(&self) -> impl Iterator<Item = Waiting<'_>> + '_ {
        self.remote.pending.values().map(|p| Waiting { player: p.player, said: &p.said, branch: &p.branch, came: p.came })
    }

    pub(super) fn seeking_other_title(&self, root: &str, id: &str) -> bool {
        self.remote.seeking.get(root).is_some_and(|(_, branch)| branch != id)
    }
    fn announcement(&self, id: &str) -> Option<String> {
        let branch = self.branches.get(id)?;
        let name = self.source_name(&branch.def.root_id, branch.def.book_site());
        Some(format!("You were listening to {} on {}. To keep listening, stay here. Resuming in", branch.def.label, name))
    }

    pub(super) fn browser_choice_since(&self, ip: IpAddr, seq: u64) -> bool {
        self.remote.choices.get(&ip).is_some_and(|c| c.neutral > seq)
    }
    pub(super) fn update_remote(&mut self, now: Instant, delay: Duration) {
        self.pulls.rate(now);
        let mut active = HashMap::<IpAddr, (&str, u64)>::new();
        for selection in self.roots.values().filter_map(|r| r.browser.selection.as_ref()).filter(|s| s.current.is_some()) {
            let Some(session) = self.branches.get(&selection.branch).and_then(|b| b.session.as_ref()) else { continue };
            for (ip, id) in session.qualified_players(now, delay) {
                let entry = active.entry(ip).or_insert((&selection.branch, id));
                if id > entry.1 {
                    *entry = (&selection.branch, id);
                }
            }
        }
        self.remote.pending.retain(|_, pending| pending.until > now);
        self.remote.choices.retain(|ip, c| {
            if !active.contains_key(ip) {
                c.until.get_or_insert(now + WINDOW);
            }
            c.until.is_none_or(|until| until > now) || self.remote.pending.values().any(|pending| pending.player == *ip)
        });
        for (ip, (branch, neutral)) in active {
            if self.remote.choices.get(&ip).is_some_and(|c| c.branch != branch) {
                self.remote.pending.retain(|_, pending| pending.player != ip);
                self.remote.choices.remove(&ip);
            }
            let choice = self.remote.choices.entry(ip).or_insert_with(|| Choice { branch: branch.into(), until: None, neutral, action: None });
            choice.neutral = choice.neutral.max(neutral);
            choice.until = None;
        }
        for root in self.roots.values_mut().filter(|r| r.browser.last_book.is_some()) {
            let occupied = self.branches.values().any(|b| b.root_id() == root.def.id && b.has_listener());
            if occupied {
                root.browser.idle_since = None;
            } else {
                root.browser.idle_since.get_or_insert(now);
            }
        }
    }
}

impl Trunk {
    pub(crate) fn remote_key_matches(&self, key: &str) -> bool {
        lock(&self.inner.state).remote_key.matches(key)
    }

    /// Sound Check accepts its dedicated `check_key` and keeps `remote_key` as a legacy alias.
    pub(crate) fn check_key_matches(&self, key: &str) -> bool {
        let st = lock(&self.inner.state);
        let matches_check = st.check_key.matches(key);
        let matches_remote = st.remote_key.matches(key);
        matches_check || matches_remote
    }

    /// A speaker asked for the household's remote stream or one of its tracks. `said` is how it
    /// named itself.
    pub(crate) fn remote_request(&self, player: IpAddr, said: &str) -> Option<RemoteRequest> {
        let mut st = lock(&self.inner.state);
        let now = self.inner.clock.now();
        st.update_remote(now, self.inner.timings.start_after);
        let choice = st.remote.choices.get(&player).filter(|c| c.until.is_none_or(|u| u > now))?;
        if st.remote.pending.len() >= 128 {
            return None;
        }
        let branch = choice.branch.clone();
        let announcement = st.announcement(&branch)?;
        let root = st.branches.get(&branch)?.root_id().to_owned();
        let connection = st.roots.get(&root)?.link.as_ref()?.token;
        let token = st.next_id();
        let said = super::registry::clip(said);
        let pending = Pending { player, until: now + Duration::from_secs(90), said: said.clone(), branch: branch.clone(), came: self.inner.clock.wall() };
        st.remote.pending.insert(token, pending);
        let qualified_at = now + self.inner.timings.start_after;
        let delivery = Delivery::usual();
        Some(RemoteRequest { trunk: self.clone(), player, token, qualified_at, branch, root, connection, said, delivery, announcement })
    }

    pub(crate) fn available_announcements(&self) -> Vec<String> {
        let st = lock(&self.inner.state);
        st.branches.values().filter(|b| b.def.book.is_some() && !st.candidates(b).is_empty()).filter_map(|b| st.announcement(&b.def.id)).collect()
    }

    pub(crate) fn title_intro(&self, key: &str) -> IntroKind {
        let st = lock(&self.inner.state);
        let Some(branch) = st.keys.get(key).and_then(|id| st.branches.get(id)) else {
            return IntroKind::None;
        };
        if let Some(book) = &branch.def.book {
            if st.serves(branch) {
                return IntroKind::None;
            }
            let is_music = book.editions.first().is_some_and(|e| e.music.is_some());
            return if is_music { IntroKind::Music } else { IntroKind::Audiobook };
        }
        let browser_idle = st.roots.get(branch.root_id()).is_some_and(|r| r.def.kind == crate::store::Kind::Browser && r.state != super::RootState::Playing);
        if browser_idle { IntroKind::WebStream } else { IntroKind::None }
    }

    #[cfg(unix)]
    pub(crate) fn idle_book(&self, root: &str) -> Option<(String, String)> {
        let mut st = lock(&self.inner.state);
        let now = self.inner.clock.now();
        st.update_remote(now, self.inner.timings.start_after);
        let browser = &st.roots.get(root)?.browser;
        let pending_here = st
            .remote
            .pending
            .values()
            .any(|pending| st.remote.choices.get(&pending.player).and_then(|choice| st.branches.get(&choice.branch)).is_some_and(|b| b.root_id() == root));
        if pending_here || !browser.idle_since.is_some_and(|since| now.saturating_duration_since(since) >= WINDOW) {
            return None;
        }
        browser.last_book.clone()
    }

    #[cfg(unix)]
    pub(crate) fn retired_book(&self, root: &str, book: &(String, String)) {
        let mut st = lock(&self.inner.state);
        if let Some(browser) = st.roots.get_mut(root).map(|r| &mut r.browser)
            && browser.selection.is_none()
            && browser.last_book.as_ref() == Some(book)
        {
            browser.last_book = None;
            browser.idle_since = None;
            st.drop_hold(root); // its tab no longer holds the title
        }
    }
}
