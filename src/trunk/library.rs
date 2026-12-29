use super::{Error, Root, Trunk};
use crate::{
    browser::ROOT,
    lock,
    store::{AudioLoan, CatalogIssue, CatalogPage, Kind, LibrarySetup, LoanCatalog, LoanChanges},
};

impl LibrarySetup {
    pub fn origin(&self) -> Result<String, Error> {
        let origin = site(&self.welcome)?;
        if !self.loan_path.starts_with('/')
            || !self.loan_path.ends_with('/')
            || self.loan_path.len() < 3
            || self.loan_path.len() > 128
            || !self.loan_path.bytes().all(|c| c.is_ascii_alphanumeric() || b"/-_".contains(&c))
        {
            return Err(Error::Invalid("Supply the listening page's path prefix.".into()));
        }
        if self.name.trim().is_empty() || self.name.len() > 80 || self.name.chars().any(char::is_control) || site(&self.libraries)? != origin {
            return Err(Error::Invalid("Supply a name and two page addresses on the same site.".into()));
        }
        if let Some(paths) = &self.catalog {
            let valid = |s: &str| {
                s.len() <= 256
                    && s.strip_prefix('/').is_some_and(|rest| {
                        !rest.is_empty()
                            && !rest.contains("//")
                            && !rest.starts_with('/')
                            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b))
                    })
            };
            if ![&paths.cards, &paths.loans, &paths.journey_path].into_iter().chain(&paths.library_page).all(|path| valid(path))
                || paths.cards == paths.loans
                || paths.loans.ends_with('/')
                || !paths.journey_path.ends_with('/')
            {
                return Err(Error::Invalid("Use distinct catalog page paths and a journey path ending in a slash.".into()));
            }
        }
        Ok(origin)
    }
}

fn site(address: &str) -> Result<String, Error> {
    let invalid = || Error::Invalid("Use a full web address without credentials.".into());
    if address.len() > 2048 || address.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\') {
        return Err(invalid());
    }
    let uri: axum::http::Uri = address.split('#').next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let scheme = uri.scheme_str().filter(|s| matches!(*s, "https" | "http")).ok_or_else(invalid)?;
    let host = uri.authority().filter(|a| !a.host().is_empty() && !a.as_str().contains(['@', '%'])).ok_or_else(invalid)?;
    Ok(format!("{scheme}://{}", host.as_str().to_ascii_lowercase()))
}

/// A saved definition for a site Opry ships an integration for is that integration, as this
/// build has it: a newer build brings what it has learnt about the site with it.
pub(super) fn current(mut def: crate::store::Root) -> crate::store::Root {
    if let Some((_, setup)) = def.library.as_ref().and_then(crate::integrations::of) {
        def.library = Some(setup);
    }
    def
}

fn store_key(root_id: &str, id: &str) -> String {
    let primary = crate::browser::primary_root_of(root_id).unwrap_or_else(|| ROOT.to_owned());
    format!("store:{primary}/{id}")
}

impl Trunk {
    pub(crate) fn books_installed_for(&self, root_id: &str, id: &str) -> bool {
        lock(&self.inner.state).has_book_integration(root_id, id)
    }

    /// Keeps which of a site's stores the household chose.
    pub(crate) fn choose_store(&self, root_id: &str, id: &str, store: &str) -> Result<(), Error> {
        self.inner.db.meta_set(&store_key(root_id, id), store).map_err(|_| Error::Internal("the bridge could not save that".into()))
    }

    /// The store an installed integration reads.
    pub(crate) fn store_of(&self, root_id: &str, id: &str) -> Option<String> {
        self.books_installed_for(root_id, id).then(|| self.inner.db.meta_get(&store_key(root_id, id)).ok().flatten()).flatten()
    }

    pub(crate) fn install_books_for(&self, root_id: &str, id: &str) -> Result<(), Error> {
        let primary = crate::browser::primary_root_of(root_id).unwrap_or_else(|| ROOT.to_owned());
        let mut state = lock(&self.inner.state);
        let created = self.ensure_browser_root(&mut state, &primary)?;
        let added = state.book_integrations.entry(primary.clone()).or_default().insert(id.into());
        if !added && !created {
            return Ok(());
        }
        if let Err(error) = self.inner.save(&state) {
            if added && let Some(set) = state.book_integrations.get_mut(&primary) {
                set.remove(id);
            }
            if created {
                state.roots.remove(&primary);
            }
            return Err(error);
        }
        self.inner.notify();
        Ok(())
    }

    fn ensure_browser_root(&self, state: &mut super::State, primary: &str) -> Result<bool, Error> {
        let created = !state.roots.contains_key(primary);
        let display_name = if primary == ROOT { "Browser trial".to_owned() } else { format!("Browser ({})", primary.trim_start_matches("browser-")) };
        let root = state.roots.entry(primary.to_owned()).or_insert_with(|| {
            Root::new(crate::store::Root {
                id: primary.into(),
                kind: Kind::Browser,
                name: display_name,
                enabled: true,
                created_at: self.inner.clock.wall(),
                library: None,
                catalog: None,
                catalog_issue: None,
            })
        });
        if root.def.kind != Kind::Browser {
            return Err(Error::Cannot("The browser source ID is already in use.".into()));
        }
        Ok(created)
    }

    pub fn library_setup(&self) -> Option<LibrarySetup> {
        self.library_setup_for(ROOT)
    }

    pub(crate) fn library_setup_for(&self, root: &str) -> Option<LibrarySetup> {
        lock(&self.inner.state).roots.get(root).and_then(|root| root.def.library.clone())
    }

    /// A retried install is harmless. Never silently replace the site of an existing profile.
    pub fn install_library(&self, setup: LibrarySetup) -> Result<(), Error> {
        self.install_library_for(ROOT, setup)
    }

    pub(crate) fn install_library_for(&self, root_id: &str, setup: LibrarySetup) -> Result<(), Error> {
        setup.origin()?;
        let mut state = lock(&self.inner.state);
        let created = root_id == ROOT && self.ensure_browser_root(&mut state, ROOT)?;
        let root = state.roots.get_mut(root_id).ok_or_else(|| Error::NotFound("Browser source removed.".into()))?;
        if let Some(installed) = &root.def.library {
            let mut base = setup.clone();
            base.catalog.clone_from(&installed.catalog);
            let same_routes = installed
                .catalog
                .as_ref()
                .zip(setup.catalog.as_ref())
                .is_none_or(|(old, new)| old.cards == new.cards && old.loans == new.loans && old.journey_path == new.journey_path);
            if &base != installed || !same_routes {
                return Err(Error::Cannot("A different library integration is already installed.".into()));
            }
            if setup.catalog.is_none() || installed == &setup {
                return Ok(());
            }
        }
        let previous = root.def.library.replace(setup);
        if let Err(error) = self.inner.save(&state) {
            if created {
                state.roots.remove(ROOT);
            } else if let Some(root) = state.roots.get_mut(root_id) {
                root.def.library = previous;
            }
            return Err(error);
        }
        self.inner.notify();
        Ok(())
    }
}

impl Trunk {
    pub(crate) fn loan_catalog(&self, root_id: &str) -> Option<LoanCatalog> {
        lock(&self.inner.state).roots.get(root_id)?.def.catalog.clone()
    }

    pub(crate) fn catalog_issue(&self, root_id: &str) -> Option<CatalogIssue> {
        lock(&self.inner.state).roots.get(root_id)?.def.catalog_issue
    }

    pub(crate) fn record_catalog_issue(&self, root_id: &str, token: u64, page: CatalogPage) -> Result<(), Error> {
        let mut state = lock(&self.inner.state);
        if !still_idle(&state, token) {
            return Err(Error::Cannot("The browser reconnected. Sync again.".into()));
        }
        let root = state.roots.get_mut(root_id).ok_or_else(|| Error::NotFound("Browser source removed.".into()))?;
        let previous = root.def.catalog_issue.replace(CatalogIssue { checked: self.inner.clock.wall(), page });
        if let Err(err) = self.inner.save(&state) {
            if let Some(root) = state.roots.get_mut(root_id) {
                root.def.catalog_issue = previous;
            }
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn idle_library_token(&self, root_id: &str) -> Result<u64, Error> {
        let state = lock(&self.inner.state);
        idle_token(&state, root_id)
    }

    pub(crate) fn save_loans(&self, root_id: &str, token: u64, scope: crate::browser::CardScope, mut audiobooks: Vec<AudioLoan>) -> Result<LoanCatalog, Error> {
        let crate::browser::CardScope { library, total, art, colors, mut libraries } = scope;
        let mut state = lock(&self.inner.state);
        if !still_idle(&state, token) {
            return Err(Error::Cannot("The browser reconnected. Sync again.".into()));
        }
        let root = state.roots.get(root_id).ok_or_else(|| Error::NotFound("Browser source removed.".into()))?;
        let origin = root.def.library.as_ref().ok_or_else(|| Error::Cannot("Install the integration first.".into()))?.origin()?;
        let fresh = super::collection::discover(&state, root_id, &origin, &audiobooks, self.inner.clock.wall())?;
        let visible_covers = Some(audiobooks.iter().filter(|loan| loan.cover.is_some()).count());
        let covers = state.update_covers(root_id, &origin, &mut audiobooks);
        let root = state.roots.get_mut(root_id).ok_or_else(|| Error::NotFound("Browser source removed.".into()))?;
        let previous = root.def.catalog.as_ref().map_or(&[][..], |c| c.audiobooks.as_slice());
        let changes = loan_changes(previous, &audiobooks);
        let card_art = art.or_else(|| root.def.catalog.as_ref().filter(|c| c.library == library).and_then(|c| c.card_art.clone()));
        if let Some(old) = &root.def.catalog {
            for l in &mut libraries {
                if l.colors.is_empty() {
                    l.colors = old.libraries.iter().find(|p| p.name == l.name).map(|p| p.colors.clone()).unwrap_or_default();
                }
                if l.art.is_none() {
                    l.art = old.libraries.iter().find(|p| p.name == l.name).and_then(|p| p.art.clone());
                }
            }
        }
        let card_colors = if colors.is_empty() {
            root.def.catalog.as_ref().filter(|c| c.library == library).map(|c| c.card_colors.clone()).unwrap_or_default()
        } else {
            colors
        };
        let saved = LoanCatalog { visible_covers, card_colors, libraries, checked: self.inner.clock.wall(), library, total, audiobooks, changes, card_art };
        let previous_issue = root.def.catalog_issue.take();
        let previous = root.def.catalog.replace(saved.clone());
        let ids = state.add_books(fresh);
        // A tab in this browser pool that a title left open shows a page from before this sync.
        let pool = crate::browser::pool_of_root(root_id);
        for lane in state.roots.values_mut().filter(|lane| lane.browser.last_book.is_some() && crate::browser::pool_of_root(&lane.def.id) == pool) {
            lane.browser.stale = true;
        }
        if let Err(error) = self.inner.save(&state) {
            state.undo_books(ids);
            state.restore_covers(covers);
            if let Some(root) = state.roots.get_mut(root_id) {
                root.def.catalog = previous;
                root.def.catalog_issue = previous_issue;
            }
            return Err(error);
        }
        self.inner.notify();
        Ok(saved)
    }
}

pub(super) fn idle_token(state: &super::State, root_id: &str) -> Result<u64, Error> {
    let token = state
        .roots
        .get(root_id)
        .filter(|r| r.def.kind == Kind::Browser && r.def.enabled)
        .and_then(|r| r.link.as_ref().map(|l| (l.token, r.state)))
        .ok_or_else(|| Error::Cannot("Connect and enable the browser source, then sync again.".into()))?;
    if state.selection(root_id).is_some()
        || token.1 == super::RootState::Playing
        || state.branches.values().any(|b| b.root_id() == root_id && b.session.as_ref().is_some_and(|s| s.listener_since().is_some()))
    {
        return Err(Error::Cannot("The browser is in use. Sync after listening finishes.".into()));
    }
    Ok(token.0)
}

/// Whether the lane a reading was taken in, known by its link's token, is still connected and
/// free. A sync may read in a lane other than the integration's own (`chores.rs`).
pub(super) fn still_idle(state: &super::State, token: u64) -> bool {
    state.roots.iter().filter(|(_, root)| root.link.as_ref().is_some_and(|link| link.token == token)).any(|(id, _)| idle_token(state, id) == Ok(token))
}

fn loan_changes(old: &[AudioLoan], new: &[AudioLoan]) -> LoanChanges {
    let mut changes = LoanChanges::default();
    for loan in new {
        match old.iter().find(|item| item.checkout == loan.checkout && item.recording == loan.recording) {
            None => changes.added += 1,
            Some(item) if item.due != loan.due => changes.due_changed += 1,
            _ => {}
        }
    }
    changes.removed = old.len() - (new.len() - changes.added);
    changes
}
