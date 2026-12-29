//! Adding, changing and removing roots and branches.

use std::sync::atomic::Ordering;

use super::{Branch, BranchView, Command, Error, Root, RootState, RootView, State, Trunk};
use crate::lock;
use crate::secret::{self, Key};
use crate::store::{self, Kind};

const MAX_NAME: usize = 80;
const MAX_ID: usize = 40;

impl Trunk {
    /// Adds a sound source. Without an id, one is made from the name.
    pub fn add_root(&self, name: &str, kind: Kind, id: Option<&str>) -> Result<RootView, Error> {
        let name = checked_name(name)?;
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let id = match id.filter(|id| !id.is_empty()) {
            None => free_id(&st, &slug(&name)),
            Some(id) if slug(id) != id => {
                return Err(Error::Invalid(format!("a root's id uses a-z, 0-9 and dashes, at most {MAX_ID} characters")));
            }
            Some(id) if st.roots.contains_key(id) => return Err(Error::Invalid(format!("a root called {id:?} already exists"))),
            Some(id) => id.to_owned(),
        };
        let def = store::Root { id: id.clone(), name, kind, enabled: true, created_at: inner.clock.wall(), library: None, catalog: None, catalog_issue: None };
        st.roots.insert(id.clone(), Root::new(def));
        if let Err(e) = inner.save(&st) {
            st.roots.remove(&id);
            return Err(e);
        }
        tracing::info!(root = %id, kind = kind.as_str(), "root added");
        inner.notify();
        view_of(self, &st, &id)
    }

    /// Renames a root or switches it on or off. `None` leaves that part alone.
    pub fn update_root(&self, id: &str, name: Option<&str>, enabled: Option<bool>) -> Result<RootView, Error> {
        let name = name.map(checked_name).transpose()?;
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let root = st.roots.get_mut(id).ok_or_else(|| no_root(id))?;
        let old = root.def.clone();
        if let Some(name) = name {
            root.def.name = name;
        }
        if let Some(enabled) = enabled {
            root.def.enabled = enabled;
        }
        if let Err(e) = inner.save(&st) {
            if let Some(root) = st.roots.get_mut(id) {
                root.def = old;
            }
            return Err(e);
        }
        let Some(root) = st.roots.get(id) else { return Err(no_root(id)) };
        let (now_enabled, playing) = (root.def.enabled, root.state == RootState::Playing);
        root.shared.playing.store(now_enabled && playing, Ordering::Relaxed);
        if old.enabled && !now_enabled && playing {
            let _ = st.send_to(id, Command::Pause); // switching a source off stops it
        }
        if !now_enabled {
            st.stop_book(id);
        }
        tracing::info!(root = id, enabled = now_enabled, "root changed");
        inner.notify();
        view_of(self, &st, id)
    }

    /// Removes a root and every branch on it.
    pub fn remove_root(&self, id: &str) -> Result<(), Error> {
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let root = st.roots.remove(id).ok_or_else(|| no_root(id))?;
        let gone: Vec<String> = st.branches.values().filter(|b| b.def.root_id == id && b.def.book.is_none()).map(|b| b.def.id.clone()).collect();
        let mut removed: Vec<Branch> = gone.iter().filter_map(|branch_id| st.forget(branch_id)).collect();
        if let Err(e) = inner.save(&st) {
            st.roots.insert(id.to_owned(), root);
            for branch in removed {
                st.remember(branch);
            }
            return Err(e);
        }
        if let Some(selection) = &root.browser.selection {
            st.end_session(&selection.branch);
        }
        for branch in &mut removed {
            if let Some(session) = branch.session.take() {
                st.stop_session(&branch.def, session);
            }
        }
        root.shared.sound_gen.fetch_add(1, Ordering::Relaxed);
        root.shared.playing.store(false, Ordering::Relaxed);
        if let Some(link) = root.link {
            link.ctl.close();
        }
        tracing::info!(root = id, branches = removed.len(), "root removed");
        inner.notify();
        Ok(())
    }

    pub(crate) fn provision_browser(&self, id: &str, name: &str) -> Result<(), Error> {
        match lock(&self.inner.state).roots.get(id).map(|root| root.def.kind) {
            Some(Kind::Browser) => return Ok(()),
            Some(_) => return Err(Error::Cannot("The browser source ID is already in use.".into())),
            None => {}
        }
        self.add_root(name, Kind::Browser, Some(id)).map(|_| ())
    }

    /// Makes a new stream address on a root.
    pub fn add_branch(&self, root_id: &str, label: &str) -> Result<BranchView, Error> {
        self.make_branch(&mut lock(&self.inner.state), root_id, label)
    }

    /// Prepare the phone listener while the browser view opens, before its first tap.
    pub(crate) fn browser_address(&self, id: &str) -> Result<BranchView, Error> {
        let mut st = lock(&self.inner.state);
        let root = st.roots.get(id).filter(|r| r.def.kind == Kind::Browser).ok_or_else(|| no_root(id))?;
        if !root.def.enabled {
            return Err(Error::Cannot("The household browser is switched off.".into()));
        }
        let direct = st.branches.values().filter(|b| b.def.root_id == id && b.def.book.is_none());
        if let Some(branch) = direct.min_by_key(|b| (b.def.created_at, &b.def.id)) {
            return Ok(self.inner.branch_view(branch));
        }
        self.make_branch(&mut st, id, "Browser audio")
    }

    fn make_branch(&self, st: &mut State, root_id: &str, label: &str) -> Result<BranchView, Error> {
        let label = label.trim();
        if label.len() > MAX_NAME {
            return Err(Error::Invalid(format!("a label has at most {MAX_NAME} characters")));
        }
        let random = |e: std::io::Error| Error::Internal(e.to_string());
        let key = Key::short().map_err(random)?;
        let id = secret::branch_id().map_err(random)?;
        let inner = &self.inner;
        if !st.roots.contains_key(root_id) {
            return Err(no_root(root_id));
        }
        if st.keys.contains_key(key.reveal()) || st.branches.contains_key(&id) {
            return Err(Error::Cannot("Address collision. Try again.".into()));
        }
        let def = store::Branch {
            id: id.clone(),
            root_id: root_id.to_owned(),
            label: label.to_owned(),
            key,
            created_at: inner.clock.wall(),
            speaker: None,
            book: None,
        };
        st.remember(Branch { def, report: None, session: None, lane: None });
        if let Err(e) = inner.save(st) {
            st.forget(&id);
            return Err(e);
        }
        tracing::info!(branch = %id, root = root_id, "branch added");
        inner.notify();
        st.branches.get(&id).map(|b| inner.branch_view(b)).ok_or_else(|| no_branch(&id))
    }

    /// Removes a stream address. Its key stops working at once.
    pub fn remove_branch(&self, id: &str) -> Result<(), Error> {
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let held = st.branches.get(id).ok_or_else(|| no_branch(id))?.holds();
        let Some(mut branch) = st.forget(id) else { return Err(no_branch(id)) };
        if let Err(e) = inner.save(&st) {
            st.remember(branch);
            return Err(e);
        }
        let root_id = branch.def.root_id.clone();
        st.release_root_title(&root_id, id);
        if let Some(session) = branch.session.take() {
            st.stop_session(&branch.def, session);
        }
        st.resink(&root_id);
        if held && st.holders(&root_id) == 0 {
            st.arm_pause(&root_id, inner.clock.now() + inner.timings.pause_after);
        }
        tracing::info!(branch = id, root = %root_id, "branch removed");
        inner.notify();
        Ok(())
    }
}

impl State {
    pub(super) fn remember(&mut self, branch: Branch) {
        self.keys.insert(branch.def.key.reveal().to_owned(), branch.def.id.clone());
        self.branches.insert(branch.def.id.clone(), branch);
    }

    pub(super) fn forget(&mut self, branch_id: &str) -> Option<Branch> {
        let branch = self.branches.remove(branch_id)?;
        self.keys.remove(branch.def.key.reveal());
        Some(branch)
    }
}

fn view_of(trunk: &Trunk, st: &State, id: &str) -> Result<RootView, Error> {
    st.roots.get(id).map(|r| trunk.inner.root_view(st, r)).ok_or_else(|| no_root(id))
}

pub(super) fn no_root(id: &str) -> Error {
    Error::NotFound(format!("no root called {id:?}"))
}

pub(super) fn no_branch(id: &str) -> Error {
    Error::NotFound(format!("no branch called {id:?}"))
}

fn checked_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_NAME {
        return Err(Error::Invalid(format!("a root needs a name of at most {MAX_NAME} characters")));
    }
    Ok(name.to_owned())
}

/// Returns `base`, or `base` with a number, whichever no root uses yet.
fn free_id(st: &State, base: &str) -> String {
    let base = if base.is_empty() { "root" } else { base };
    if !st.roots.contains_key(base) {
        return base.to_owned();
    }
    (2u32..)
        .map(|n| {
            let suffix = format!("-{n}");
            format!("{}{suffix}", &base[..base.len().min(MAX_ID - suffix.len())])
        })
        .find(|id| !st.roots.contains_key(id))
        .unwrap_or_else(|| base.to_owned())
}

/// Turns a name into an id: a-z, 0-9 and single dashes.
fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars().flat_map(char::to_lowercase) {
        if out.len() >= MAX_ID {
            break;
        }
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
    }
    out.truncate(MAX_ID);
    out.trim_end_matches('-').to_owned()
}
