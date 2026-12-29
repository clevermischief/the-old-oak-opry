//! Who listened, and when. The household chooses how many days are kept, or that
//! nothing is kept at all. A visit lives in the state file and on the Activity page: it is
//! never logged.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::now::{Listening, SourceNow};
use super::{Error, State, Trunk};
use crate::stamp::Stamp;
use crate::{lock, store};

/// The longest a visit may be kept.
pub const MOST_ACTIVITY_DAYS: u32 = 365;
/// More than this many visits are never kept, however many days were asked for.
const MOST: usize = 1000;
const DAY: i64 = 86_400;

/// A listener that has just left. Its visit is written at the next tick, when the time is known.
pub(super) struct Departure {
    pub branch_id: String,
    pub label: String,
    pub source: String,
    pub player: Option<IpAddr>,
    /// What a parent calls that speaker, if they named it.
    pub speaker: String,
    pub since: Stamp,
    pub came: Instant,
    /// When it left, where that was known. A stream that was stopped leaves at the next tick.
    pub left: Option<Instant>,
}

/// The visits the household keeps.
pub(super) struct Log {
    days: u32,
    chosen: Option<u32>,            // a parent's own choice, which outlasts the installation's setting
    visits: VecDeque<store::Visit>, // oldest first
    leaving: Vec<Departure>,
    unsaved: bool,
}

impl Log {
    /// Takes up what the state file held. A parent's choice of days wins over the installation's;
    /// keeping no days forgets what was held.
    pub(super) fn new(installed: u32, chosen: Option<u32>, saved: Vec<store::Visit>, now: Stamp) -> Self {
        let held = saved.len();
        let mut log = Self { days: chosen.unwrap_or(installed), chosen, visits: saved.into(), leaving: Vec::new(), unsaved: false };
        log.prune(now);
        log.unsaved = log.visits.len() != held;
        log
    }

    /// Drops what is older than the household keeps, and anything past the most that is kept.
    fn prune(&mut self, now: Stamp) {
        let oldest = now.0 - i64::from(self.days) * DAY;
        self.visits.retain(|visit| self.days > 0 && visit.ended.0 >= oldest);
        while self.visits.len() > MOST {
            self.visits.pop_front();
        }
    }

    /// Takes a parent's choice of days. What is older is forgotten at once.
    fn choose(&mut self, days: u32, now: Stamp) {
        (self.days, self.chosen) = (days, Some(days));
        self.prune(now);
        self.unsaved = true;
    }

    pub(super) fn chosen(&self) -> Option<u32> {
        self.chosen
    }

    /// How many days of visits are kept now. Zero keeps none.
    pub(super) fn days(&self) -> u32 {
        self.days
    }

    /// Notes a listener that left. Nothing is noted when nothing is kept.
    pub(super) fn leave(&mut self, departure: Departure) {
        if self.days > 0 {
            self.leaving.push(departure);
        }
    }

    /// Turns the listeners that left into visits. A fetch too short to start a root is not a visit.
    /// Returns the newly recorded visits so the caller can persist them to `opry.db`.
    pub(super) fn settle(&mut self, now: Instant, stay: Duration, wall: Stamp) -> Vec<store::Visit> {
        let mut added_visits = Vec::new();
        for gone in self.leaving.drain(..).filter(|gone| gone.left.unwrap_or(now).saturating_duration_since(gone.came) >= stay) {
            let from = gone.player.map(|ip| ip.to_string()).unwrap_or_default();
            let (branch_id, label, source, speaker) = (gone.branch_id, gone.label, gone.source, gone.speaker);
            let visit = store::Visit { branch_id, label, source, from, speaker, began: gone.since, ended: wall };
            self.visits.push_back(visit.clone());
            added_visits.push(visit);
        }
        let added = !added_visits.is_empty();
        let held = self.visits.len();
        self.prune(wall);
        self.unsaved |= added || self.visits.len() != held;
        added_visits
    }

    pub(super) fn mark_unsaved(&mut self) {
        self.unsaved = true;
    }

    /// Reports, once, that the state file is behind.
    pub(super) fn take_unsaved(&mut self) -> bool {
        std::mem::take(&mut self.unsaved)
    }

    pub(super) fn to_store(&self) -> Vec<store::Visit> {
        self.visits.iter().cloned().collect()
    }
}

/// What the Activity page shows.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActivityView {
    /// How many days of visits are kept. Zero means none are.
    pub days: u32,
    /// Listeners connected now, longest first.
    pub now: Vec<Listening>,
    /// The sources playing now, each with its speakers.
    #[serde(default)]
    pub playing: Vec<SourceNow>,
    /// Finished visits, newest first.
    pub past: Vec<store::Visit>,
    /// What connected apps asked to copy, newest first.
    #[serde(default)]
    pub downloads: Vec<super::downloads::Download>,
}

impl State {
    /// Writes the visits of the listeners that have left since the last tick.
    pub(super) fn settle_activity(&mut self, now: Instant, stay: Duration, wall: Stamp) -> Vec<store::Visit> {
        self.activity.settle(now, stay, wall)
    }

    /// Where a visit's sound came from, by name. A title came from its integration; any other
    /// address came from its source.
    pub(super) fn source_name(&self, root_id: &str, site: Option<&str>) -> String {
        let Some(root) = self.roots.get(root_id) else { return String::new() };
        if let Some(saved) = site.and_then(|site| self.saved_book_source_for(root_id, site)) {
            return saved.name;
        }
        let integration = root.def.library.as_ref().filter(|s| site.is_some_and(|site| s.origin().is_ok_and(|origin| origin == site))).map(|s| s.name.clone());
        integration.unwrap_or_else(|| root.def.name.clone())
    }
}

impl Trunk {
    pub(crate) fn retention_days(&self) -> u32 {
        lock(&self.inner.state).activity.days
    }

    /// Who is listening now, and who has listened in the days the household keeps.
    pub fn activity(&self) -> ActivityView {
        let st = lock(&self.inner.state);
        let mut now = st.listening();
        let mut playing = st.playing();
        st.direct_activity(self.direct_sessions(), &mut now, &mut playing);
        let (days, past) = (st.activity.days, st.activity.to_store().into_iter().rev().collect());
        drop(st);
        ActivityView { days, now, playing, past, downloads: self.downloads(days) }
    }

    /// Keeps visits for as many days as a parent chose on the Settings page. Zero keeps none,
    /// and forgets what was kept.
    pub fn keep_activity(&self, days: u32) -> Result<ActivityView, Error> {
        if days > MOST_ACTIVITY_DAYS {
            return Err(Error::Invalid(format!("history is kept for 0 to {MOST_ACTIVITY_DAYS} days")));
        }
        {
            let wall = self.inner.clock.wall();
            let mut st = lock(&self.inner.state);
            st.activity.choose(days, wall);
            // If this save fails the next tick tries again: the choice is still marked unsaved.
            self.inner.save(&st)?;
            let _ = self.inner.db.prune_visits(days, wall, MOST);
            st.activity.take_unsaved();
        }
        self.inner.notify();
        Ok(self.activity())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Kind, LibrarySetup, Root};

    #[test]
    fn a_title_comes_from_its_integration_and_any_other_address_from_its_source() {
        let library = LibrarySetup {
            name: "County books".into(),
            welcome: "https://books.test/".into(),
            libraries: "https://books.test/find".into(),
            loan_path: "/listen/".into(),
            catalog: None,
        };
        let root = |name: &str, library| Root {
            id: name.into(),
            name: name.into(),
            kind: Kind::Browser,
            enabled: true,
            created_at: Stamp(1),
            library,
            catalog: None,
            catalog_issue: None,
        };
        let mut state = State::blank();
        state.roots.insert("Browser trial".into(), super::super::Root::new(root("Browser trial", Some(library))));
        state.roots.insert("Test tone".into(), super::super::Root::new(root("Test tone", None)));
        assert_eq!(state.source_name("Browser trial", Some("https://books.test")), "County books");
        assert_eq!(state.source_name("Browser trial", None), "Browser trial", "a plain address on the browser source is not a title");
        assert_eq!(state.source_name("Test tone", Some("https://books.test")), "Test tone", "a source with no integration names itself");
        assert_eq!(state.source_name("gone", Some("https://books.test")), "");
    }
}
