//! One browser pool plays several titles at once. Each plays in a lane: a browser root,
//! which is one tab with one output of its own in that pool's browser. A title takes a free lane
//! from its own browser pool when a listener arrives and keeps it while its tab may still be open.

use std::collections::BTreeMap;
use std::time::Instant;

use serde::Serialize;

use super::{Branch, Error, State, Trunk};
use crate::browser::{DEFAULT_POOL, pool_of_root, pool_primary_root};
use crate::{lock, store::Kind};

/// How many browser streams each browser pool may play at once.
pub(super) struct Streams {
    default_ceiling: u32,
    ceilings: BTreeMap<String, u32>,
    chosen: BTreeMap<String, u32>,
}

impl Streams {
    pub(super) fn new(default_ceiling: u32, default_chosen: Option<u32>, extra_chosen: &BTreeMap<String, u32>) -> Self {
        let mut ceilings = BTreeMap::new();
        ceilings.insert(DEFAULT_POOL.to_owned(), default_ceiling.max(1));
        let mut chosen = extra_chosen.clone();
        if let Some(limit) = default_chosen {
            chosen.insert(DEFAULT_POOL.to_owned(), limit);
        }
        Self { default_ceiling: default_ceiling.max(1), ceilings, chosen }
    }

    pub(super) fn set_ceiling(&mut self, pool: &str, ceiling: u32) {
        self.ceilings.insert(pool.to_owned(), ceiling.max(1));
    }

    pub(super) fn ceiling_for(&self, pool: &str) -> u32 {
        self.ceilings.get(pool).copied().unwrap_or(self.default_ceiling).max(1)
    }

    pub(super) fn limit_for(&self, pool: &str) -> u32 {
        let ceiling = self.ceiling_for(pool);
        self.chosen.get(pool).copied().map_or(ceiling, |chosen| chosen.clamp(1, ceiling))
    }

    pub(super) fn default_chosen(&self) -> Option<u32> {
        self.chosen.get(DEFAULT_POOL).copied()
    }

    pub(super) fn extra_chosen(&self) -> BTreeMap<String, u32> {
        self.chosen.iter().filter(|(k, _)| k.as_str() != DEFAULT_POOL).map(|(k, v)| (k.clone(), *v)).collect()
    }
}

/// The limit and how much of it is in use, for the pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct StreamsView {
    pub limit: u32,
    pub most: u32,
    pub in_use: u32,
}

impl Branch {
    /// The root that serves this address now: its lane if it has one, else the root it was made on.
    pub(super) fn root_id(&self) -> &str {
        self.lane.as_deref().unwrap_or(&self.def.root_id)
    }
}

fn in_pool(root_id: &str, pool: &str) -> bool {
    pool_of_root(root_id).as_deref() == Some(pool)
}

impl State {
    /// A lane is in use while a stream is open on it or a title is being started in it.
    fn lane_busy(&self, root_id: &str) -> bool {
        self.roots.get(root_id).is_some_and(|root| root.browser.selection.is_some())
            || self.branches.values().any(|branch| branch.root_id() == root_id && branch.session.is_some())
    }

    #[cfg(test)]
    pub(super) fn streams_view(&self) -> StreamsView {
        self.streams_view_for(DEFAULT_POOL)
    }

    pub(super) fn streams_view_for(&self, pool: &str) -> StreamsView {
        let lanes = self.roots.values().filter(|root| root.def.kind == Kind::Browser && in_pool(&root.def.id, pool));
        let in_use = lanes.filter(|root| self.lane_busy(&root.def.id)).count();
        StreamsView { limit: self.streams.limit_for(pool), most: self.streams.ceiling_for(pool), in_use: u32::try_from(in_use).unwrap_or(u32::MAX) }
    }

    /// The root that serves an address, giving a title a lane in its own browser pool when it has none.
    /// An address that is not a title stays on the root it was made on.
    pub(super) fn take_lane(&mut self, branch_id: &str) -> Result<String, Error> {
        let branch = self.branches.get(branch_id).ok_or_else(|| Error::NotFound("no such address".to_owned()))?;
        let home = branch.def.root_id.clone();
        let title_of_the_browser = branch.def.book.is_some() && self.roots.get(&home).is_none_or(|root| root.def.kind == Kind::Browser);
        if !title_of_the_browser {
            return Ok(home);
        }
        let pool = pool_of_root(&home).unwrap_or_else(|| DEFAULT_POOL.to_owned());
        let primary = pool_primary_root(&pool);
        let view = self.streams_view_for(&pool);
        let full = || Error::Cannot(format!("All {} browser streams are in use.", view.limit));
        let held = self.roots.iter().find(|(id, root)| in_pool(id, &pool) && root.browser.holder.as_deref() == Some(branch_id)).map(|(id, _)| id.clone());
        if let Some(lane) = held {
            // Its own lane, with its tab perhaps still open. More listeners on a title that plays cost no stream.
            return if self.lane_busy(&lane) || view.in_use < view.limit { Ok(lane) } else { Err(full()) };
        }
        let ready = |root: &&super::Root| root.def.kind == Kind::Browser && in_pool(&root.def.id, &pool) && root.def.enabled && root.link.is_some();
        if !self.roots.values().any(|root| ready(&root)) {
            return Err(Error::Cannot("Connect the browser to listen.".into()));
        }
        // A lane with no title is taken first, and the pool's primary lane before the others.
        let free = self.roots.values().filter(ready).filter(|root| !self.lane_busy(&root.def.id));
        let pick = free
            .min_by_key(|root| (root.browser.chore, root.browser.holder.is_some(), root.def.id != primary, root.def.id.clone()))
            .map(|root| root.def.id.clone());
        let Some(lane) = pick.filter(|_| view.in_use < view.limit) else { return Err(full()) };
        // Only borrowed until the listener stays: a check that hangs up gives the lane back.
        let before = self.roots.get_mut(&lane).and_then(|root| {
            let before = root.browser.holder.replace(branch_id.to_owned());
            root.browser.loan = Some(Loan { before: before.clone() });
            before
        });
        if let Some(other) = before.and_then(|before| self.branches.get_mut(&before)) {
            other.lane = None;
        }
        if let Some(branch) = self.branches.get_mut(branch_id) {
            branch.lane = Some(lane.clone());
        }
        Ok(lane)
    }

    /// A title's stream ended. If its listener never stayed, it only borrowed the lane, and the
    /// lane goes back to the title that held it before, so a short fetch leaves nothing behind.
    pub(super) fn return_lane(&mut self, branch_id: &str) {
        let Some(lane) = self.branches.get(branch_id).and_then(|branch| branch.lane.clone()) else { return };
        let Some(root) = self.roots.get_mut(&lane).filter(|root| root.browser.holder.as_deref() == Some(branch_id)) else { return };
        let Some(loan) = root.browser.loan.take() else { return };
        // The title it was lent from may have taken another lane meanwhile.
        let before = loan.before.filter(|before| self.branches.get(before).is_some_and(|branch| branch.lane.is_none()));
        root.browser.holder.clone_from(&before);
        if let Some(branch) = self.branches.get_mut(branch_id) {
            branch.lane = None;
        }
        if let Some(branch) = before.and_then(|before| self.branches.get_mut(&before)) {
            branch.lane = Some(lane);
        }
    }

    /// No title holds a lane whose tab is gone.
    pub(super) fn drop_hold(&mut self, lane: &str) {
        let Some(root) = self.roots.get_mut(lane) else { return };
        root.browser.loan = None;
        root.browser.vacant_since = None;
        if let Some(branch) = root.browser.holder.take().and_then(|holder| self.branches.get_mut(&holder)) {
            branch.lane = None;
        }
    }

    /// A hold ends once its lane has gone unused for as long as the browser keeps an unused tab.
    pub(super) fn settle_holds(&mut self, now: Instant) {
        let held: Vec<String> = self.roots.iter().filter(|(_, root)| root.browser.holder.is_some()).map(|(id, _)| id.clone()).collect();
        for lane in held {
            let busy = self.lane_busy(&lane);
            let Some(root) = self.roots.get_mut(&lane) else { continue };
            if busy {
                root.browser.vacant_since = None;
            } else if now.saturating_duration_since(*root.browser.vacant_since.get_or_insert(now)) >= super::remote::WINDOW {
                self.drop_hold(&lane);
            }
        }
    }
}

/// A lane lent to a title whose listener has yet to stay, and the title that held it before.
pub(crate) struct Loan {
    before: Option<String>,
}

/// A title and the lane whose tab it has.
pub(crate) struct Held {
    pub lane: String,
    pub id: String,
    pub label: String,
}

impl Trunk {
    /// The lane that answers for a title: the one it holds, or its home lane while it holds none.
    /// A lane is taken only when a listener arrives.
    pub(crate) fn title_lane(&self, id: &str) -> Result<String, Error> {
        Ok(lock(&self.inner.state).title_root(id)?.to_owned())
    }

    pub(crate) fn lane_titles(&self) -> Vec<Held> {
        let st = lock(&self.inner.state);
        let held = st.roots.iter().filter_map(|(lane, root)| {
            let branch = st.branches.get(root.browser.holder.as_ref()?)?;
            Some(Held { lane: lane.clone(), id: branch.def.id.clone(), label: branch.def.label.clone() })
        });
        held.collect()
    }

    /// The stream limit and how many lanes are in use for the default browser pool.
    pub fn streams(&self) -> StreamsView {
        self.streams_for(DEFAULT_POOL)
    }

    /// The stream limit and how many lanes are in use for one named browser pool.
    pub fn streams_for(&self, pool: &str) -> StreamsView {
        lock(&self.inner.state).streams_view_for(pool)
    }

    /// Sets how many browser streams may play at once on the default pool.
    pub fn limit_streams(&self, limit: u32) -> Result<StreamsView, Error> {
        self.limit_streams_for(DEFAULT_POOL, limit)
    }

    /// Sets how many browser streams may play at once on one named pool.
    pub fn limit_streams_for(&self, pool: &str, limit: u32) -> Result<StreamsView, Error> {
        let mut st = lock(&self.inner.state);
        let ceiling = st.streams.ceiling_for(pool);
        if limit == 0 || limit > ceiling {
            return Err(Error::Invalid(format!("this installation plays 1 to {ceiling} browser streams at once")));
        }
        let before = st.streams.chosen.insert(pool.to_owned(), limit);
        if let Err(e) = self.inner.save(&st) {
            match before {
                Some(prev) => {
                    st.streams.chosen.insert(pool.to_owned(), prev);
                }
                None => {
                    st.streams.chosen.remove(pool);
                }
            }
            return Err(e);
        }
        self.inner.notify();
        Ok(st.streams_view_for(pool))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::browser::ROOT;
    use crate::secret::Key;
    use crate::stamp::Stamp;
    use crate::store;
    use crate::trunk::selection::Selection;
    use crate::trunk::{Command, Control, Link, Root};

    struct Quiet;

    impl Control for Quiet {
        fn send(&self, _: Command) -> Result<(), String> {
            Ok(())
        }

        fn close(&self) {}
    }

    /// A trunk with this many lanes of the default browser connected and this many titles.
    pub(in crate::trunk) fn state(lanes: u32, titles: u32) -> State {
        let mut st = State::blank();
        st.streams = Streams::new(lanes, None, &BTreeMap::new());
        add_pool(&mut st, DEFAULT_POOL, lanes, titles, "t");
        st
    }

    pub(in crate::trunk) fn add_pool(st: &mut State, pool: &str, lanes: u32, titles: u32, prefix: &str) {
        st.streams.set_ceiling(pool, lanes);
        let primary = pool_primary_root(pool);
        for number in 1..=lanes {
            let id = crate::browser::pool_lane_id(pool, number as usize);
            let def = store::Root {
                id: id.clone(),
                name: id.clone(),
                kind: Kind::Browser,
                enabled: true,
                created_at: Stamp(0),
                library: None,
                catalog: None,
                catalog_issue: None,
            };
            let mut root = Root::new(def);
            let token = st.next_id();
            root.link = Some(Link { token, ctl: Box::new(Quiet), can: Vec::new(), unheard: false });
            st.roots.insert(id, root);
        }
        for number in 1..=titles {
            let book = Some(store::Book { editions: Vec::new() });
            let key = Key::from_value(format!("key-{prefix}{number}"));
            let def = store::Branch {
                id: format!("{prefix}{number}"),
                root_id: primary.clone(),
                label: format!("Title {prefix}{number}"),
                key,
                created_at: Stamp(0),
                speaker: None,
                book,
            };
            st.branches.insert(def.id.clone(), Branch { def, report: None, session: None, lane: None });
        }
    }

    /// Marks a lane as starting this title, which is what a listener that stays does.
    pub(in crate::trunk) fn start(st: &mut State, lane: &str, title: &str) {
        let selection = Selection {
            title: title.into(),
            token: 1,
            copies: Vec::new(),
            current: None,
            reopen: false,
            silent: false,
            branch: title.into(),
            heard: None,
            rate: None,
        };
        st.roots.get_mut(lane).unwrap().browser.selection = Some(selection);
    }

    #[test]
    fn each_title_takes_a_lane_of_its_own_and_the_first_lane_goes_first() {
        let mut st = state(3, 3);
        for (title, lane) in [("t1", ROOT), ("t2", "browser-2"), ("t3", "browser-3")] {
            assert_eq!(st.take_lane(title).unwrap(), lane);
            assert_eq!(st.branches[title].root_id(), lane);
            start(&mut st, lane, title);
        }
        assert_eq!(st.streams_view(), StreamsView { limit: 3, most: 3, in_use: 3 });
    }

    #[test]
    fn a_title_returns_to_its_lane_until_another_title_needs_it() {
        let mut st = state(2, 3);
        assert_eq!(st.take_lane("t1").unwrap(), ROOT);
        assert_eq!(st.take_lane("t1").unwrap(), ROOT);
        assert_eq!(st.take_lane("t2").unwrap(), "browser-2");
        assert_eq!(st.take_lane("t3").unwrap(), ROOT);
        assert!(st.branches["t1"].lane.is_none());
        assert_eq!(st.branches["t3"].root_id(), ROOT);
        assert_eq!(st.streams_view().in_use, 0);
    }

    #[test]
    fn one_title_too_many_is_refused_and_more_listeners_on_a_playing_title_are_not() {
        let mut st = state(3, 2);
        st.streams.chosen.insert(DEFAULT_POOL.to_owned(), 1);
        let lane = st.take_lane("t1").unwrap();
        start(&mut st, &lane, "t1");
        assert_eq!(st.take_lane("t2"), Err(Error::Cannot("All 1 browser streams are in use.".into())));
        assert_eq!(st.take_lane("t1").unwrap(), lane);
        st.roots.get_mut(&lane).unwrap().browser.selection = None;
        let other = st.roots.keys().find(|id| **id != lane).cloned().unwrap();
        st.roots.get_mut(&other).unwrap().browser.holder = Some("t2".into());
        start(&mut st, &other, "t2");
        assert_eq!(st.take_lane("t1"), Err(Error::Cannot("All 1 browser streams are in use.".into())));
    }

    #[test]
    fn browser_pools_do_not_borrow_lanes_from_each_other() {
        let mut st = state(2, 2);
        add_pool(&mut st, "kids", 1, 2, "k");
        assert_eq!(st.take_lane("k1").unwrap(), "browser-kids");
        start(&mut st, "browser-kids", "k1");
        // Default pool still has 2 completely free lanes, but kids pool is full (1/1).
        assert_eq!(st.take_lane("k2"), Err(Error::Cannot("All 1 browser streams are in use.".into())));
        assert_eq!(st.take_lane("t1").unwrap(), ROOT);
    }

    fn stay(st: &mut State, lane: &str) {
        st.roots.get_mut(lane).unwrap().browser.loan = None;
    }

    fn holder(st: &State, lane: &str) -> Option<String> {
        st.roots[lane].browser.holder.clone()
    }

    #[test]
    fn a_check_that_hangs_up_leaves_no_title_holding_a_lane() {
        let mut st = state(2, 1);
        assert_eq!(st.take_lane("t1").unwrap(), ROOT);
        st.return_lane("t1");
        assert_eq!(holder(&st, ROOT), None);
        assert!(st.branches["t1"].lane.is_none());
        assert_eq!(st.branches["t1"].root_id(), ROOT);
    }

    #[test]
    fn a_check_gives_a_lane_back_to_the_title_whose_tab_it_was() {
        let mut st = state(1, 2);
        assert_eq!(st.take_lane("t1").unwrap(), ROOT);
        stay(&mut st, ROOT);
        st.return_lane("t1");
        assert_eq!(holder(&st, ROOT).as_deref(), Some("t1"));
        assert_eq!(st.take_lane("t2").unwrap(), ROOT);
        assert!(st.branches["t1"].lane.is_none());
        st.return_lane("t2");
        assert_eq!(holder(&st, ROOT).as_deref(), Some("t1"));
        assert_eq!(st.branches["t1"].lane.as_deref(), Some(ROOT));
        assert!(st.branches["t2"].lane.is_none());
    }

    #[test]
    fn a_title_that_found_another_lane_meanwhile_is_not_given_two() {
        let mut st = state(2, 2);
        st.take_lane("t1").unwrap();
        stay(&mut st, ROOT);
        st.roots.get_mut("browser-2").unwrap().browser.holder = Some("other".into());
        assert_eq!(st.take_lane("t2").unwrap(), ROOT);
        st.branches.get_mut("t1").unwrap().lane = Some("browser-2".into());
        st.return_lane("t2");
        assert_eq!(holder(&st, ROOT), None);
        assert_eq!(st.branches["t1"].lane.as_deref(), Some("browser-2"));
    }

    #[test]
    fn a_hold_ends_when_the_lane_goes_unused_as_long_as_the_browser_keeps_a_tab() {
        let mut st = state(1, 1);
        st.take_lane("t1").unwrap();
        stay(&mut st, ROOT);
        let t0 = Instant::now();
        st.settle_holds(t0);
        st.settle_holds(t0 + super::super::remote::WINDOW - std::time::Duration::from_secs(1));
        assert_eq!(holder(&st, ROOT).as_deref(), Some("t1"));
        st.settle_holds(t0 + super::super::remote::WINDOW);
        assert_eq!(holder(&st, ROOT), None);
        assert!(st.branches["t1"].lane.is_none());
        st.take_lane("t1").unwrap();
        start(&mut st, ROOT, "t1");
        st.settle_holds(t0 + super::super::remote::WINDOW * 3);
        assert_eq!(holder(&st, ROOT).as_deref(), Some("t1"));
    }

    #[test]
    fn an_address_that_is_not_a_title_stays_on_its_root_and_a_title_needs_a_connected_browser() {
        let mut st = state(2, 1);
        st.branches.get_mut("t1").unwrap().def.book = None;
        assert_eq!(st.take_lane("t1").unwrap(), ROOT);
        assert!(st.roots.values().all(|root| root.browser.holder.is_none()));
        let mut away = state(2, 1);
        for root in away.roots.values_mut() {
            root.link = None;
        }
        assert_eq!(away.take_lane("t1"), Err(Error::Cannot("Connect the browser to listen.".into())));
        assert_eq!(away.take_lane("gone"), Err(Error::NotFound("no such address".into())));
    }
}
