//! A loan sync reads pages in a tab of its own browser pool, never in a tab a listener is using
//! and never in another browser pool.

use super::{Error, State, Trunk, library::idle_token};
use crate::browser::{DEFAULT_POOL, pool_of_root, pool_primary_root};
use crate::{lock, store::Kind};

/// A lane lent to a sync, given back when this is dropped.
pub(crate) struct Chore {
    trunk: Trunk,
    lane: String,
    token: u64,
}

impl Chore {
    /// The lane whose tab the sync reads in.
    pub(crate) fn lane(&self) -> &str {
        &self.lane
    }

    /// The token of that lane's link, which says the browser has not reconnected since.
    pub(crate) fn token(&self) -> u64 {
        self.token
    }
}

impl Drop for Chore {
    fn drop(&mut self) {
        if let Some(root) = lock(&self.trunk.inner.state).roots.get_mut(&self.lane) {
            root.browser.chore = false;
        }
    }
}

fn in_pool(root_id: &str, pool: &str) -> bool {
    pool_of_root(root_id).as_deref() == Some(pool)
}

impl State {
    /// The free lane a sync for `home` reads in: `home` itself first, then a lane in the SAME pool no title holds.
    fn chore_lane(&self, home: &str) -> Result<(String, u64), Error> {
        let pool = pool_of_root(home).unwrap_or_else(|| DEFAULT_POOL.to_owned());
        let primary = pool_primary_root(&pool);
        // One sync at a time per browser pool.
        if self.roots.iter().any(|(id, root)| in_pool(id, &pool) && root.browser.chore) {
            return Err(Error::Cannot("The browser is busy. Wait a moment and sync again.".into()));
        }
        let own = idle_token(self, home);
        let free = self
            .roots
            .iter()
            .filter(|(id, root)| root.def.kind == Kind::Browser && in_pool(id, &pool) && !root.browser.chore)
            .filter_map(|(id, root)| idle_token(self, id).ok().map(|token| (id, token, root)));
        let pick = free.min_by_key(|(id, _, root)| (*id != home, root.browser.holder.is_some(), **id != primary, (*id).clone()));
        match pick {
            Some((id, token, _)) => Ok((id.clone(), token)),
            None => Err(own.err().unwrap_or_else(|| Error::Cannot("The browser is busy. Wait a moment and sync again.".into()))),
        }
    }

    /// Whether no title plays or is starting in any lane of `home`'s browser pool.
    fn browser_quiet_for(&self, home: &str) -> bool {
        let pool = pool_of_root(home).unwrap_or_else(|| DEFAULT_POOL.to_owned());
        let lanes = self.roots.iter().filter(|(id, root)| root.def.kind == Kind::Browser && in_pool(id, &pool) && root.def.enabled && root.link.is_some());
        lanes.into_iter().all(|(id, root)| !root.browser.chore && idle_token(self, id).is_ok())
    }
}

impl Trunk {
    /// State is shared by all browser pools. Include listeners still in the countdown,
    /// before the player has been asked to start.
    pub(crate) async fn wait_for_browser_listener(&self) {
        let mut changes = self.subscribe();
        loop {
            {
                let st = lock(&self.inner.state);
                if st.branches.values().any(|b| b.has_listener() && st.roots.get(b.root_id()).is_some_and(|r| r.def.kind == Kind::Browser)) {
                    return;
                }
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    /// Lend a sync for the integration on `home` a free lane in `home`'s pool, until dropped.
    pub(crate) fn sync_lane(&self, home: &str) -> Result<Chore, Error> {
        let mut st = lock(&self.inner.state);
        let (lane, token) = st.chore_lane(home)?;
        st.drop_hold(&lane);
        if let Some(root) = st.roots.get_mut(&lane) {
            root.browser.chore = true;
        }
        Ok(Chore { trunk: self.clone(), lane, token })
    }

    /// Whether nothing plays in `home`'s browser pool, so a book's player may be opened without
    /// a second tab of sound beside a listener's (`browser/routing.rs`).
    pub(crate) fn browser_quiet_for(&self, home: &str) -> bool {
        lock(&self.inner.state).browser_quiet_for(home)
    }

    /// Whether nothing plays in the default browser pool.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn browser_quiet(&self) -> bool {
        self.browser_quiet_for(crate::browser::ROOT)
    }
}

#[cfg(test)]
mod tests {
    use crate::browser::ROOT;
    use crate::trunk::lanes::tests::{add_pool, start, state};

    #[test]
    fn a_sync_reads_in_its_own_lane_while_that_lane_is_free() {
        let mut st = state(3, 2);
        let lane = st.take_lane("t1").unwrap();
        assert_eq!(lane, ROOT);
        assert_eq!(st.chore_lane(ROOT).unwrap(), (ROOT.to_owned(), 1));
        assert!(st.browser_quiet_for(ROOT));
    }

    #[test]
    fn a_sync_borrows_a_free_lane_while_a_title_plays_in_its_own() {
        let mut st = state(3, 2);
        let lane = st.take_lane("t1").unwrap();
        start(&mut st, &lane, "t1");
        assert!(!st.browser_quiet_for(ROOT));
        assert_eq!(st.chore_lane(ROOT).unwrap(), ("browser-2".to_owned(), 2));
        st.roots.get_mut("browser-2").unwrap().browser.holder = Some("t2".into());
        assert_eq!(st.chore_lane(ROOT).unwrap(), ("browser-3".to_owned(), 3));
        st.roots.get_mut("browser-3").unwrap().browser.chore = true;
        assert!(st.chore_lane(ROOT).is_err());
    }

    #[test]
    fn a_sync_is_refused_only_when_every_lane_in_its_pool_is_in_use() {
        let mut st = state(2, 2);
        add_pool(&mut st, "kids", 1, 1, "k");
        for title in ["t1", "t2"] {
            let lane = st.take_lane(title).unwrap();
            start(&mut st, &lane, title);
        }
        // Default pool is full, so syncing default fails even though kids pool is free.
        assert!(st.chore_lane(ROOT).is_err());
        // Kids pool is still quiet and can sync independently!
        assert!(st.browser_quiet_for("browser-kids"));
        assert_eq!(st.chore_lane("browser-kids").unwrap().0, "browser-kids");
    }

    #[test]
    fn a_starting_title_takes_a_lane_a_sync_is_not_reading_in() {
        let mut st = state(2, 1);
        st.roots.get_mut(ROOT).unwrap().browser.chore = true;
        assert_eq!(st.take_lane("t1").unwrap(), "browser-2");
    }
}
