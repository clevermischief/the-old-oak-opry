//! When each library was last read in full, and when reading it last failed. Kept beside the
//! accounts in `opry.db`, where an older Opry ignores it.

use super::{State, Trunk};
use crate::{lock, stamp::Stamp, store::db::Db};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct LastSync {
    pub synced_at: Option<Stamp>,
    /// Only while no sync has succeeded since.
    pub failed_at: Option<Stamp>,
    /// The site asked the household browser for a sign-in, and no sync has succeeded since.
    pub signed_out: bool,
}

/// What is known of the browser's libraries beyond what they list, by the name each is filed under.
#[derive(Default)]
pub(super) struct Shelves {
    /// The site asked for a sign-in. Its titles cannot be played, so they are not offered.
    signed_out: BTreeSet<String>,
    /// A title did not start, so the sign-in is worth a look.
    doubted: BTreeSet<String>,
}

impl Shelves {
    pub(super) fn load(db: &Db, installed: &BTreeMap<String, BTreeSet<String>>) -> Self {
        let names = installed.iter().flat_map(|(root, ids)| ids.iter().map(move |id| shelf(root, id)));
        let signed_out = names.filter(|name| db.meta_get(&key("out", name)).is_ok_and(|kept| kept.is_some())).collect();
        Self { signed_out, doubted: BTreeSet::new() }
    }
}

impl State {
    fn shelf_of(&self, root_id: &str, site: &str) -> Option<String> {
        let reads = |id: &&str| crate::integrations::find(id).and_then(|built| built.books()).is_some_and(|books| books.origin() == site);
        let id = self.book_integrations_for(root_id).find(reads)?;
        Some(shelf(&crate::browser::primary_root_of(root_id)?, id))
    }

    /// Whether the library that holds this title waits for a sign-in.
    pub(super) fn signed_out(&self, root_id: &str, site: &str) -> bool {
        !self.shelves.signed_out.is_empty() && self.shelf_of(root_id, site).is_some_and(|name| self.shelves.signed_out.contains(&name))
    }
}

fn key(kind: &str, library: &str) -> String {
    format!("sync:{kind}:{library}")
}

/// What an account on a personal server is filed under.
pub(crate) fn account(id: &str) -> String {
    format!("account/{id}")
}

/// What a browser's integration is filed under.
pub(crate) fn shelf(root_id: &str, integration: &str) -> String {
    format!("{root_id}/{integration}")
}

impl Trunk {
    pub(crate) fn now(&self) -> Stamp {
        self.inner.clock.wall()
    }

    pub(crate) fn note_sync(&self, library: &str, done: bool) {
        let now = self.inner.clock.wall();
        if self.inner.db.meta_set(&key(if done { "done" } else { "failed" }, library), &now.to_string()).is_err() {
            tracing::warn!("the time of a sync could not be kept");
        }
        let mut state = lock(&self.inner.state);
        state.shelves.doubted.remove(library);
        if done && state.shelves.signed_out.remove(library) {
            let _ = self.inner.db.meta_forget(&[&key("out", library)]);
        }
    }

    /// The library's site asks for a sign-in. Its titles are kept and not offered until a sync succeeds.
    pub(crate) fn note_signed_out(&self, library: &str) {
        lock(&self.inner.state).shelves.signed_out.insert(library.to_owned());
        if self.inner.db.meta_set(&key("out", library), &self.inner.clock.wall().to_string()).is_err() {
            tracing::warn!("a library's missing sign-in could not be kept");
        }
    }

    /// A title did not start in this lane: its library's sign-in is worth a look.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn doubt(&self, root: &str, token: u64) {
        let mut state = lock(&self.inner.state);
        let name = state.selection(root).filter(|s| s.token == token).and_then(|s| state.branches.get(&s.branch)).and_then(|branch| {
            let site = &branch.def.book.as_ref()?.editions.first()?.site;
            state.shelf_of(&branch.def.root_id, site)
        });
        state.shelves.doubted.extend(name);
    }

    pub(crate) fn doubted(&self, library: &str) -> bool {
        lock(&self.inner.state).shelves.doubted.contains(library)
    }

    pub(crate) fn forget_sync(&self, library: &str) {
        let _ = self.inner.db.meta_forget(&[&key("done", library), &key("failed", library), &key("out", library)]);
    }

    pub(crate) fn last_sync(&self, library: &str) -> LastSync {
        let read = |kind| self.inner.db.meta_get(&key(kind, library)).ok().flatten().and_then(|text| Stamp::parse(&text));
        let (synced_at, failed_at) = (read("done"), read("failed"));
        let signed_out = lock(&self.inner.state).shelves.signed_out.contains(library);
        LastSync { synced_at, failed_at: failed_at.filter(|failed| synced_at.is_none_or(|done| *failed > done)), signed_out }
    }

    /// When a browser's integration was last read. `loans` says it is the one whose catalog keeps its own time.
    pub(crate) fn shelf_sync(&self, root_id: &str, integration: &str, loans: bool) -> LastSync {
        if !loans {
            return self.last_sync(&shelf(root_id, integration));
        }
        let state = lock(&self.inner.state);
        let Some(root) = state.roots.get(root_id) else { return LastSync::default() };
        LastSync {
            synced_at: root.def.catalog.as_ref().map(|loans| loans.checked),
            failed_at: root.def.catalog_issue.map(|issue| issue.checked),
            signed_out: false,
        }
    }

    /// One answer for every listener's account with an integration: the one that was read longest ago.
    pub(crate) fn accounts_sync(&self, integration: &str, allowed: Option<&BTreeSet<String>>) -> LastSync {
        let ids: Vec<String> = {
            let state = lock(&self.inner.state);
            let ours = state
                .direct
                .accounts
                .iter()
                .filter(|(id, account)| account.protocol.integration().id == integration && allowed.is_none_or(|set| set.contains(*id)));
            ours.map(|(id, _)| id.clone()).collect()
        };
        let each: Vec<LastSync> = ids.iter().map(|id| self.last_sync(&account(id))).collect();
        let synced_at = each.iter().map(|sync| sync.synced_at).min().flatten();
        LastSync { synced_at, failed_at: each.iter().filter_map(|sync| sync.failed_at).max(), signed_out: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::ROOT;

    #[test]
    fn a_library_that_waits_for_a_sign_in_is_remembered_and_only_its_own_titles_are_held_back() {
        let db = Db::in_memory().unwrap();
        let installed = BTreeMap::from([(ROOT.to_owned(), BTreeSet::from(["librofm".to_owned(), "spotify".to_owned()]))]);
        assert!(Shelves::load(&db, &installed).signed_out.is_empty());
        db.meta_set(&key("out", &shelf(ROOT, "librofm")), "2026-12-20T00:00:00Z").unwrap();
        let mut state = State::blank();
        (state.shelves, state.book_integrations) = (Shelves::load(&db, &installed), installed);
        let site = |id| crate::integrations::find(id).unwrap().books().unwrap().origin().to_owned();
        assert!(state.signed_out(ROOT, &site("librofm")));
        assert!(!state.signed_out(ROOT, &site("spotify")));
        assert!(!state.signed_out(ROOT, "https://elsewhere.example"));
    }
}
