//! Reserve the shared browser at qualified demand and gate each book's audio ring.
use super::{Branch, Error, State, Trunk};
use crate::{lock, store::Kind};
use std::{sync::Arc, time::Instant};
use tokio::sync::RwLock;

#[derive(Default)]
pub(super) struct BrowserSession {
    pub navigation: Arc<RwLock<()>>,
    /// The title that has this lane's tab. It keeps the lane until another title needs it,
    /// or until the tab is gone.
    pub holder: Option<String>,
    /// Set while the holder only borrows the lane: its listener has yet to stay (`lanes.rs`).
    pub loan: Option<super::lanes::Loan>,
    /// Since when no listener and no starting title has used the lane.
    pub vacant_since: Option<Instant>,
    pub selection: Option<Selection>,
    pub last_book: Option<(String, String)>,
    /// The loans were read again since this lane's tab opened its page. A loan may have ended, so the page is opened afresh.
    pub stale: bool,
    pub idle_since: Option<Instant>,
    /// A loan sync reads in this lane's tab (`chores.rs`). A starting title takes another lane first.
    pub chore: bool,
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct Selection {
    pub title: String,
    pub token: u64,
    pub copies: Vec<CopyAddress>,
    pub current: Option<String>,
    /// Open the listening page anew, even if the tab already shows it.
    pub reopen: bool,
    pub(super) silent: bool,
    pub(super) branch: String,
    /// What the title's own player said last, while it plays.
    pub(super) heard: Option<super::heard::Heard>,
    /// The speed the title's player last confirmed, in percent.
    pub(super) rate: Option<u16>,
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct CopyAddress {
    pub address: String,
    pub checkout: Option<String>,
}

fn opening_reference<'a>(checkout: &'a str, item: &str, compound: bool) -> Option<&'a str> {
    if !safe_part(checkout) || !safe_part(item) {
        return None;
    }
    if !compound {
        return Some(checkout);
    }
    let (reference, suffix) = checkout.rsplit_once('-')?;
    (suffix == item && safe_part(reference)).then_some(reference)
}

fn remaining(label: &str) -> Option<u64> {
    let label = label.trim().to_ascii_lowercase();
    match label.as_str() {
        "due today" => Some(0),
        "due tomorrow" => Some(86400),
        _ => {
            let (n, unit) = label.trim_end_matches('.').strip_prefix("due in ")?.split_once(' ')?;
            n.parse::<u64>().ok()?.checked_mul(match unit {
                "day" | "days" => 86400,
                "hour" | "hours" => 3600,
                "minute" | "minutes" => 60,
                _ => return None,
            })
        }
    }
}

fn safe_part(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

impl State {
    pub(super) fn candidates(&self, branch: &Branch) -> Vec<CopyAddress> {
        let Some(book) = &branch.def.book else {
            return vec![];
        };
        if let Some(edition) = book.editions.first()
            && let Some(saved) = self.saved_book_source_for(&branch.def.root_id, &edition.site)
        {
            return saved.saved_address(&edition.item).into_iter().map(|address| CopyAddress { address, checkout: None }).collect();
        }
        let Some(root) = self.roots.get(&branch.def.root_id) else {
            return vec![];
        };
        let (Some(setup), Some(cat)) = (&root.def.library, &root.def.catalog) else {
            return vec![];
        };
        let Ok(site) = setup.origin() else {
            return vec![];
        };
        let Some(edition) = book.editions.first().filter(|e| e.site == site) else {
            return vec![];
        };
        let mut loans: Vec<_> = cat.audiobooks.iter().filter(|l| l.recording == edition.item).collect();
        loans.sort_by_key(|l| (edition.last_copy.as_ref() != Some(&l.checkout), std::cmp::Reverse(remaining(&l.due)), &l.checkout));
        let compound = setup.catalog.as_ref().is_some_and(|r| r.checkout_includes_recording);
        loans
            .into_iter()
            .filter_map(|l| {
                let reference = opening_reference(&l.checkout, &l.recording, compound)?;
                Some(CopyAddress { address: format!("{site}{}{reference}/{}", setup.loan_path, l.recording), checkout: Some(l.checkout.clone()) })
            })
            .collect()
    }

    pub(super) fn check_title_use(&self, branch: &Branch) -> Result<(), Error> {
        let root_id = branch.root_id();
        let id = &branch.def.id;
        let Some(root) = self.roots.get(root_id) else {
            return Err(Error::Cannot("Connect the browser to listen.".into()));
        };
        if root.def.kind != Kind::Browser {
            return Ok(());
        }
        if self.seeking_other_title(root_id, id) || root.browser.selection.as_ref().is_some_and(|s| &s.branch != id) {
            return Err(Error::Cannot("The browser is playing another title.".into()));
        }
        if branch.def.book.is_none() {
            if self.branches.values().any(|b| b.root_id() == root_id && b.def.book.is_some() && b.has_listener()) {
                return Err(Error::Cannot("The browser is in use.".into()));
            }
            return Ok(());
        }
        if !root.def.enabled || root.link.is_none() {
            return Err(Error::Cannot("Connect the browser to listen.".into()));
        }
        if self.branches.values().any(|b| b.root_id() == root_id && &b.def.id != id && b.has_listener()) {
            return Err(Error::Cannot("The browser is in use.".into()));
        }
        if self.candidates(branch).is_empty() {
            return Err(Error::Cannot("No available copy.".into()));
        }
        Ok(())
    }

    pub(super) fn request_title(&mut self, id: &str) {
        let Some(branch) = self.branches.get(id) else { return };
        let root_id = branch.root_id().to_owned();
        if let Some(s) = self.selection(&root_id) {
            if s.branch == id && s.current.is_some() {
                self.ask_play(&root_id);
            }
            return;
        }
        if self.check_title_use(branch).is_err() {
            self.end_session(id);
            return;
        }
        let copies = self.candidates(branch);
        let title = branch.def.label.clone();
        let token = self.next_id();
        if let Some(root) = self.roots.get_mut(&root_id) {
            root.browser.last_book = None;
            root.browser.idle_since = None;
            // The listener stayed: the title now holds the lane it borrowed.
            root.browser.loan = None;
            let reopen = std::mem::take(&mut root.browser.stale);
            root.browser.selection = Some(Selection { title, token, branch: id.into(), copies, current: None, reopen, silent: false, heard: None, rate: None });
        }
    }

    pub(super) fn serves(&self, branch: &Branch) -> bool {
        branch.def.book.is_none() || self.selection(branch.root_id()).is_some_and(|s| s.branch == branch.def.id && s.current.is_some())
    }

    pub(super) fn audible(&self, branch: &Branch) -> bool {
        self.serves(branch) && self.selection(branch.root_id()).is_none_or(|s| s.branch != branch.def.id || !s.silent)
    }
    pub(super) fn release_title(&mut self, id: &str) {
        let Some(root) = self.branches.get(id).map(|branch| branch.root_id().to_owned()) else { return };
        self.release_root_title(&root, id);
    }
    pub(super) fn release_root_title(&mut self, root: &str, id: &str) {
        let Some(root) = self.roots.get_mut(root) else { return };
        if root.browser.selection.as_ref().is_some_and(|s| s.branch == id) {
            root.browser.selection = None;
        }
    }
    /// Ends what a lane plays. Its tab is gone, or about to be, so no title holds the lane after.
    pub(super) fn stop_book(&mut self, id: &str) {
        let Some(root) = self.roots.get_mut(id) else { return };
        root.browser.last_book = None;
        root.browser.idle_since = None;
        if let Some(s) = root.browser.selection.take() {
            self.end_session(&s.branch);
        }
        self.drop_hold(id);
    }

    pub(super) fn selection(&self, root: &str) -> Option<&Selection> {
        self.roots.get(root)?.browser.selection.as_ref()
    }
}

impl Trunk {
    #[cfg(unix)]
    pub(crate) fn music_output(&self, root: &str, token: u64, local: bool) {
        if let Some(selection) =
            lock(&self.inner.state).roots.get_mut(root).and_then(|r| r.browser.selection.as_mut()).filter(|selection| selection.token == token)
        {
            selection.silent = !local;
        }
    }
    #[cfg(unix)]
    pub(crate) fn last_book(&self, root: &str) -> Option<(String, String)> {
        lock(&self.inner.state).roots.get(root)?.browser.last_book.clone()
    }
    pub(crate) fn player_addresses(&self, id: &str) -> Result<(String, Vec<String>), Error> {
        self.player_candidates(id, false)
    }
    pub(crate) fn player_view_addresses(&self, id: &str) -> Result<(String, Vec<String>), Error> {
        self.player_candidates(id, true)
    }
    fn player_candidates(&self, id: &str, viewing: bool) -> Result<(String, Vec<String>), Error> {
        let st = lock(&self.inner.state);
        let branch = st.branches.get(id).filter(|b| b.def.book.is_some()).ok_or_else(|| Error::NotFound("Unknown title.".into()))?;
        if let Some(s) = st.selection(branch.root_id()) {
            if s.branch != id {
                return Err(Error::Cannot("A different title is using the browser.".into()));
            }
            if !viewing || s.current.is_some() {
                return Ok((branch.def.label.clone(), s.current.iter().cloned().collect()));
            }
        }
        let addresses = st.candidates(branch).into_iter().map(|c| c.address).collect();
        Ok((branch.def.label.clone(), addresses))
    }
    #[cfg(unix)]
    pub(crate) fn browser_has_listener(&self, root: &str) -> bool {
        lock(&self.inner.state).branches.values().any(|b| b.root_id() == root && b.has_listener())
    }
    pub(crate) fn book_in_use(&self, root: &str) -> bool {
        lock(&self.inner.state).selection(root).is_some()
    }
    #[cfg(unix)]
    pub(crate) fn selection(&self, root: &str) -> Option<Selection> {
        lock(&self.inner.state).selection(root).cloned()
    }
    /// The title a lane plays or is starting with this token.
    #[cfg(unix)]
    pub(crate) fn selected_title(&self, root: &str, token: u64) -> Option<String> {
        lock(&self.inner.state).selection(root).filter(|s| s.token == token).map(|s| s.branch.clone())
    }
    /// The title being started, if its exact length is not yet known.
    #[cfg(unix)]
    pub(crate) fn title_missing_length(&self, root: &str, token: u64) -> Option<String> {
        let mut st = lock(&self.inner.state);
        let id = st.selection(root).filter(|s| s.token == token)?.branch.clone();
        let details = &st.edition_mut(&id)?.details;
        (details.seconds.is_none() || details.approximate).then_some(id)
    }
    #[cfg(unix)]
    pub(crate) fn confirm_selection(&self, root: &str, token: u64, address: String) -> bool {
        let mut st = lock(&self.inner.state);
        let Some(session) = st.roots.get_mut(root).map(|r| &mut r.browser) else { return false };
        let Some(s) = session.selection.as_mut().filter(|s| s.token == token) else {
            return false;
        };
        let id = s.branch.clone();
        let Some(copy) = s.copies.iter().find(|c| c.address == address) else { return false };
        let checkout = copy.checkout.clone();
        let title = s.title.clone();
        s.current = Some(address.clone());
        session.last_book = Some((address, title));
        let pending_save = if let Some(e) = st.edition_mut(&id)
            && checkout != e.last_copy
        {
            let old = std::mem::replace(&mut e.last_copy, checkout);
            Some((id, old, self.inner.prepare_save(&st)))
        } else {
            None
        };
        st.clear_pause(root);
        st.resink(root);
        self.inner.notify();
        drop(st);
        if let Some((id, old, write)) = pending_save
            && write().is_err()
            && let Some(e) = lock(&self.inner.state).edition_mut(&id)
        {
            e.last_copy = old;
        }
        true
    }
    #[cfg(unix)]
    pub(crate) fn fail_selection(&self, root: &str, token: u64) {
        let mut st = lock(&self.inner.state);
        let Some(id) = st.selection(root).filter(|s| s.token == token).map(|s| s.branch.clone()) else {
            return;
        };
        st.end_session(&id);
        self.inner.notify();
    }
    /// The title reached the end of its book: its stream ends and its listeners are let go.
    #[cfg(unix)]
    pub(crate) fn finish_selection(&self, root: &str, token: u64) -> bool {
        let mut st = lock(&self.inner.state);
        let Some(id) = st.selection(root).filter(|s| s.token == token).map(|s| s.branch.clone()) else {
            return false;
        };
        st.end_session(&id);
        // The browser is paused by whoever rewinds the book. This is for a pause that was not taken.
        st.arm_pause(root, self.inner.clock.now() + self.inner.timings.idle_pause);
        tracing::info!(branch = %id, %root, "the book ended; its stream was ended");
        self.inner.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::opening_reference;
    #[test]
    fn listening_reference_obeys_the_configured_checkout_format() {
        assert_eq!(opening_reference("123-456", "456", true), Some("123"));
        assert_eq!(opening_reference("123-456", "456", false), Some("123-456"));
        assert_eq!(opening_reference("123-457", "456", true), None);
        assert_eq!(opening_reference("-456", "456", true), None);
    }
}
