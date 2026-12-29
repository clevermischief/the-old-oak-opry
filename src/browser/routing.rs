//! Which stream of sound belongs to which tab. The browser gives every tab its own stream
//! but does not say whose it is, and it hands an idle stream to whichever tab starts next. So a
//! stream is tied to a tab only on evidence, and the tie is dropped as soon as it could be wrong.
//! This never inspects sound: it reads what the sound server and the tab strip report.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

pub(super) type Tab = u64;
pub(super) type Stream = u32;

/// One stream and one audible tab without a stream must stay the only such pair this long.
const ALONE_FOR: Duration = Duration::from_millis(300);
/// A stream and a tab that started within this of each other may be a pair.
/// Covers Chrome's ~800 ms lag between creating a PulseAudio sink-input and marking the tab audible.
const NEAR: Duration = Duration::from_millis(1200);
/// Another tab that opened or became audible this close makes the pairing a guess, so it is not made.
const RIVAL: Duration = Duration::from_millis(1500);
/// Wait this long after a tab becomes audible, so that every stream of that moment has been seen.
const SETTLE: Duration = Duration::from_millis(800);
/// An audible tab with no stream after this long needs help: see `stuck`. It is long enough for a
/// tab that started just after it to become audible and take its own stream out of the question.
const STUCK_AFTER: Duration = Duration::from_secs(6);

/// What the tab strip and the agent say about one tab.
#[derive(Clone, Copy, Debug)]
pub(super) struct Seen {
    pub audible: bool,
    /// Its sound should reach its own output now.
    pub wanted: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// Move this stream to this tab's own output.
    Out(Stream, Tab),
    /// Move this stream to the output nobody hears.
    Park(Stream),
}

#[derive(Default)]
pub(super) struct Routing {
    owner: HashMap<Stream, Tab>,
    out: HashSet<Stream>,
    stream_since: HashMap<Stream, Instant>,
    audible_since: HashMap<Tab, Instant>,
    /// Since when each audible tab has had no stream.
    without_since: HashMap<Tab, Instant>,
    /// When each tab was first seen, which is within a moment of when it was opened.
    tab_since: HashMap<Tab, Instant>,
    /// For each tab with exactly one candidate stream: that stream, and since when.
    alone: HashMap<Tab, (Stream, Instant)>,
}

fn apart(a: Instant, b: Instant) -> Duration {
    if a > b { a - b } else { b - a }
}

impl Routing {
    /// One look at the world. `live` are the streams that are running, `disturbed` the ones the
    /// sound server changed without our asking since the last look.
    pub fn step(&mut self, now: Instant, live: &BTreeSet<Stream>, disturbed: &HashSet<Stream>, tabs: &BTreeMap<Tab, Seen>) -> Vec<Place> {
        // A stream the server touched may be another tab's from this moment, so it counts as new.
        self.stream_since.retain(|stream, _| live.contains(stream) && !disturbed.contains(stream));
        for stream in live {
            self.stream_since.entry(*stream).or_insert(now);
        }
        self.audible_since.retain(|tab, _| tabs.get(tab).is_some_and(|seen| seen.audible));
        self.tab_since.retain(|tab, _| tabs.contains_key(tab));
        for (tab, seen) in tabs {
            self.tab_since.entry(*tab).or_insert(now);
            if seen.audible {
                self.audible_since.entry(*tab).or_insert(now);
            }
        }
        let mut places = Vec::new();
        // A stream that stopped, or that the server touched, may come back as another tab's.
        self.owner.retain(|stream, tab| live.contains(stream) && !disturbed.contains(stream) && tabs.contains_key(tab));
        let (owner, out) = (&self.owner, &mut self.out);
        out.retain(|stream| {
            let kept = owner.contains_key(stream);
            if !kept && live.contains(stream) {
                places.push(Place::Park(*stream));
            }
            kept
        });
        self.pair(now, live, tabs);
        let without = self.without_a_stream(tabs);
        self.without_since.retain(|tab, _| without.contains(tab));
        for tab in without {
            self.without_since.entry(tab).or_insert(now);
        }
        for (stream, tab) in &self.owner {
            let wanted = tabs.get(tab).is_some_and(|seen| seen.wanted);
            if wanted && self.out.insert(*stream) {
                places.push(Place::Out(*stream, *tab));
            } else if !wanted && self.out.remove(stream) {
                places.push(Place::Park(*stream));
            }
        }
        places.sort_by_key(|place| match place {
            Place::Park(stream) => (0, *stream),
            Place::Out(stream, _) => (1, *stream),
        });
        places
    }

    /// The unplaced streams that could be this tab's: those that began once the tab was open. A
    /// stream already running before a tab existed is not that tab's, and an audible tab's own stream
    /// is always among them.
    fn candidates(&self, tab: Tab, unknown: &[Stream]) -> Vec<Stream> {
        let Some(opened) = self.tab_since.get(&tab) else { return Vec::new() };
        unknown.iter().copied().filter(|stream| self.stream_since.get(stream).is_some_and(|at| at >= opened)).collect()
    }

    fn pair(&mut self, now: Instant, live: &BTreeSet<Stream>, tabs: &BTreeMap<Tab, Seen>) {
        let mut unknown: Vec<Stream> = live.iter().copied().filter(|stream| !self.owner.contains_key(stream)).collect();
        let mut need = self.without_a_stream(tabs);
        // A tab with exactly one candidate has found its stream, once that has held for a moment and
        // provided no other tab has that stream as its only candidate too. Each pairing can leave
        // another tab with one candidate, so this repeats.
        let mut held = HashMap::new();
        loop {
            let only: Vec<(Tab, Stream)> =
                need.iter().filter_map(|tab| if let &[stream] = self.candidates(*tab, &unknown).as_slice() { Some((*tab, stream)) } else { None }).collect();
            let mut paired = false;
            for (tab, stream) in &only {
                if only.iter().any(|(other, same)| other != tab && same == stream) {
                    continue;
                }
                let since = self.alone.get(tab).filter(|(known, _)| known == stream).map_or(now, |(_, since)| *since);
                if now.saturating_duration_since(since) >= ALONE_FOR {
                    self.owner.insert(*stream, *tab);
                    unknown.retain(|s| s != stream);
                    need.retain(|t| t != tab);
                    paired = true;
                    break;
                }
                held.insert(*tab, (*stream, since));
            }
            if !paired {
                break;
            }
        }
        self.alone = held;
        self.pair_near(now, tabs, &need, &mut unknown);
    }

    fn pair_near(&mut self, now: Instant, tabs: &BTreeMap<Tab, Seen>, need: &[Tab], unknown: &mut Vec<Stream>) {
        for tab in need {
            let Some(began) = self.audible_since.get(tab).copied() else { continue };
            if now.saturating_duration_since(began) < SETTLE {
                continue;
            }
            let opened = self.tab_since.get(tab).copied();
            let near: Vec<Stream> = unknown
                .iter()
                .copied()
                .filter(|s| self.stream_since.get(s).is_some_and(|at| opened.is_some_and(|o| *at >= o) && apart(*at, began) <= NEAR))
                .collect();
            let rival = need.iter().any(|other| other != tab && self.audible_since.get(other).is_some_and(|at| apart(*at, began) <= RIVAL));
            let fresh_other = tabs.keys().any(|other| other != tab && self.tab_since.get(other).is_some_and(|at| apart(*at, began) <= RIVAL));
            // A single web player can open two PulseAudio streams together on Play; when this is the
            // sole audible tab and no other tab just opened, every near stream belongs to it.
            if !rival && (near.len() == 1 || (!near.is_empty() && need.len() == 1 && !fresh_other)) {
                for stream in near {
                    self.owner.insert(stream, *tab);
                    unknown.retain(|s| *s != stream);
                }
            }
        }
    }

    fn without_a_stream(&self, tabs: &BTreeMap<Tab, Seen>) -> Vec<Tab> {
        let have: HashSet<Tab> = self.owner.values().copied().collect();
        tabs.iter().filter(|(tab, seen)| seen.audible && !have.contains(tab)).map(|(tab, _)| *tab).collect()
    }

    /// The streams no tab has been given, each with how long it has run, for the log.
    pub fn unplaced(&self, now: Instant) -> Vec<(Stream, u128)> {
        let age = |at: &Instant| now.saturating_duration_since(*at).as_millis();
        self.stream_since.iter().filter(|(stream, _)| !self.owner.contains_key(stream)).map(|(stream, at)| (*stream, age(at))).collect()
    }

    /// Whether a stream that could be this tab's is running, placed or not. Until then another
    /// tab should not be started: its stream could not be told from this one's.
    pub fn has_stream(&self, tab: Tab) -> bool {
        let unknown: Vec<Stream> = self.stream_since.keys().copied().filter(|stream| !self.owner.contains_key(stream)).collect();
        self.owner.values().any(|held| *held == tab) || !self.candidates(tab, &unknown).is_empty()
    }

    /// Whether this tab's sound is on its own output.
    pub fn placed(&self, tab: Tab) -> bool {
        self.out.iter().any(|stream| self.owner.get(stream) == Some(&tab))
    }

    /// Audible tabs whose stream could not be told apart. Pausing one until its stream stops,
    /// then playing it alone, settles it.
    pub fn stuck(&self, now: Instant, tabs: &BTreeMap<Tab, Seen>) -> Vec<Tab> {
        // With no stream unplaced there is nothing to tell apart: the tab strip calls a tab audible for a
        // moment after it has stopped.
        if self.stream_since.keys().all(|stream| self.owner.contains_key(stream)) {
            return Vec::new();
        }
        // A tab whose stream was only just taken from it is found again within a moment. Stuck is longer than that.
        let waiting = |tab: &Tab| self.without_since.get(tab).is_some_and(|at| now.saturating_duration_since(*at) >= STUCK_AFTER);
        self.without_a_stream(tabs).into_iter().filter(waiting).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Seen = Seen { audible: true, wanted: true };
    const OFF: Seen = Seen { audible: false, wanted: false };

    struct World {
        routing: Routing,
        start: Instant,
        live: BTreeSet<Stream>,
        tabs: BTreeMap<Tab, Seen>,
    }

    impl World {
        fn new() -> Self {
            Self { routing: Routing::default(), start: Instant::now(), live: BTreeSet::new(), tabs: BTreeMap::new() }
        }

        fn at(&mut self, millis: u64) -> Vec<Place> {
            self.routing.step(self.start + Duration::from_millis(millis), &self.live, &HashSet::new(), &self.tabs)
        }
    }

    #[test]
    fn a_lone_stream_goes_to_the_lone_audible_tab_after_a_moment() {
        let mut w = World::new();
        w.live.insert(7);
        w.tabs.insert(1, ON);
        assert_eq!(w.at(0), vec![]);
        assert_eq!(w.at(200), vec![]);
        assert_eq!(w.at(300), vec![Place::Out(7, 1)]);
        assert!(w.routing.placed(1));
        assert_eq!(w.at(450), vec![]);
    }

    #[test]
    fn two_tabs_that_start_together_are_not_guessed_at() {
        let mut w = World::new();
        w.live.extend([7, 8]);
        w.tabs.extend([(1, ON), (2, ON)]);
        for millis in [0, 300, 900, 2000] {
            assert_eq!(w.at(millis), vec![]);
        }
        assert_eq!(w.at(6100), vec![]);
        let late = w.start + Duration::from_millis(6100);
        assert_eq!(w.routing.stuck(late, &w.tabs), vec![1, 2]);
        // One of them is paused until its stream stops. The other is then alone.
        w.tabs.insert(1, OFF);
        w.live.remove(&7);
        assert_eq!(w.at(6200), vec![Place::Out(8, 2)]);
    }

    #[test]
    fn tabs_opened_one_after_the_other_each_get_the_stream_that_began_after_them() {
        let mut w = World::new();
        w.tabs.insert(1, OFF);
        w.at(0);
        w.live.insert(5); // the first page readies its stream as it loads, long before it is heard
        w.at(500);
        w.tabs.insert(2, OFF);
        w.at(2000);
        w.live.insert(6);
        w.at(2500);
        w.tabs.extend([(1, ON), (2, ON)]);
        assert_eq!(w.at(4000), vec![]);
        // The second tab was opened after stream 5 began, so only stream 6 can be its own.
        assert_eq!(w.at(4300), vec![Place::Out(6, 2)]);
        // That leaves one stream for the first tab.
        assert_eq!(w.at(4600), vec![Place::Out(5, 1)]);
    }

    #[test]
    fn a_tab_is_matched_by_when_it_started_while_another_tabs_stream_idles() {
        let mut w = World::new();
        w.tabs.extend([(1, OFF), (2, OFF)]);
        w.at(0);
        w.live.insert(7); // one of the two readies a stream and stays silent
        assert_eq!(w.at(1000), vec![]);
        w.live.insert(5);
        w.tabs.insert(1, ON);
        // Either stream began after tab 1 was opened. Only one began when tab 1 became audible.
        assert_eq!(w.at(5000), vec![]);
        assert_eq!(w.at(5700), vec![]);
        assert_eq!(w.at(5800), vec![Place::Out(5, 1)]);
        assert!(!w.routing.placed(2));
    }

    #[test]
    fn a_second_tab_starting_within_a_second_makes_the_first_wait() {
        let mut w = World::new();
        w.tabs.extend([(1, OFF), (2, OFF)]);
        w.at(0);
        w.live.insert(5);
        w.tabs.insert(1, ON);
        assert_eq!(w.at(1000), vec![]);
        // The tab strip can be slow to call a tab audible, so the stream may be the second tab's.
        w.tabs.insert(2, ON);
        w.live.insert(6);
        for millis in [1700, 1900, 2600] {
            assert_eq!(w.at(millis), vec![]);
        }
    }

    #[test]
    fn a_stream_the_server_touched_is_parked_and_forgotten() {
        let mut w = World::new();
        w.live.insert(7);
        w.tabs.insert(1, ON);
        w.at(0);
        assert_eq!(w.at(300), vec![Place::Out(7, 1)]);
        // Ten seconds on, the server touches the stream while some other stream idles unplaced.
        w.live.insert(9);
        let now = w.start + Duration::from_millis(10_000);
        assert_eq!(w.routing.step(now, &w.live, &HashSet::from([7]), &w.tabs), vec![Place::Park(7)]);
        assert!(!w.routing.placed(1));
        // The tab has been audible for long but without its stream for no time: it is not stuck.
        assert_eq!(w.routing.stuck(now, &w.tabs), Vec::<Tab>::new());
        w.live.remove(&9);
        // It is found again only on fresh evidence.
        assert_eq!(w.at(10_100), vec![]);
        assert_eq!(w.at(10_400), vec![Place::Out(7, 1)]);
    }

    #[test]
    fn an_idle_stream_taken_by_another_tab_follows_that_tab() {
        let mut w = World::new();
        w.live.insert(7);
        w.tabs.insert(1, ON);
        w.at(0);
        assert_eq!(w.at(300), vec![Place::Out(7, 1)]);
        // Tab 1 falls silent: its stream is parked but still known.
        w.tabs.insert(1, OFF);
        assert_eq!(w.at(3000), vec![Place::Park(7)]);
        // The browser stops the stream, then hands it to tab 2.
        w.live.remove(&7);
        assert_eq!(w.at(11_000), vec![]);
        w.live.insert(7);
        w.tabs.insert(2, ON);
        assert_eq!(w.at(12_000), vec![]);
        assert_eq!(w.at(12_300), vec![Place::Out(7, 2)]);
        assert!(!w.routing.placed(1));
    }

    #[test]
    fn a_parked_stream_returns_at_once_when_its_tab_is_wanted_again() {
        let mut w = World::new();
        w.live.insert(7);
        w.tabs.insert(1, ON);
        w.at(0);
        w.at(300);
        w.tabs.insert(1, Seen { audible: false, wanted: false });
        assert_eq!(w.at(9000), vec![Place::Park(7)]);
        w.tabs.insert(1, ON);
        assert_eq!(w.at(9500), vec![Place::Out(7, 1)]);
    }

    #[test]
    fn a_tab_still_called_audible_after_its_stream_stopped_is_not_stuck() {
        let mut w = World::new();
        w.live.insert(7);
        w.tabs.insert(1, ON);
        w.at(0);
        assert_eq!(w.at(300), vec![Place::Out(7, 1)]);
        w.live.remove(&7);
        assert_eq!(w.at(4000), vec![]);
        let late = w.start + Duration::from_millis(4000);
        assert_eq!(w.routing.stuck(late, &w.tabs), Vec::<Tab>::new());
        // A stream nobody owns beside it is another matter.
        w.live.extend([8, 9]);
        w.tabs.insert(2, ON);
        w.at(4100);
        assert_eq!(w.routing.stuck(w.start + Duration::from_millis(11_000), &w.tabs), vec![1, 2]);
    }

    #[test]
    fn a_stream_older_than_a_tab_is_not_that_tabs() {
        let mut w = World::new();
        w.live.insert(5); // silence from some tab that is not audible
        assert_eq!(w.at(0), vec![]);
        w.tabs.insert(1, OFF); // a tab is opened
        assert_eq!(w.at(1000), vec![]);
        w.live.insert(6); // its page readies a stream well before it makes a sound
        assert_eq!(w.at(1200), vec![]);
        w.tabs.insert(1, ON);
        assert_eq!(w.at(3000), vec![]);
        assert_eq!(w.at(3300), vec![Place::Out(6, 1)]);
        // Two streams since the tab opened leave it open which is which.
        let mut two = World::new();
        two.tabs.insert(1, OFF);
        two.at(0);
        two.live.extend([6, 7]);
        two.at(100);
        two.tabs.insert(1, ON);
        for millis in [3000, 3300, 3900] {
            assert_eq!(two.at(millis), vec![]);
        }
    }

    #[test]
    fn a_closed_tab_gives_up_its_stream() {
        let mut w = World::new();
        w.live.insert(7);
        w.tabs.insert(1, ON);
        w.at(0);
        w.at(300);
        w.tabs.remove(&1);
        assert_eq!(w.at(400), vec![Place::Park(7)]);
    }

    #[test]
    fn a_sole_audible_tab_that_opens_two_streams_together_gets_both() {
        let mut w = World::new();
        w.tabs.insert(1, OFF);
        w.at(0);
        w.tabs.insert(2, OFF);
        w.at(4_000);
        // Chrome creates two sink-inputs 20 ms apart on Play, then marks tab 2 audible ~825 ms later.
        w.live.insert(1);
        w.at(8_500);
        w.live.insert(0);
        w.at(8_520);
        w.tabs.insert(2, ON);
        assert_eq!(w.at(9_325), vec![]);
        assert_eq!(w.at(10_000), vec![]);
        assert_eq!(w.at(10_125), vec![Place::Out(0, 2), Place::Out(1, 2)]);
        assert!(w.routing.placed(2));
        // When Chrome later drops the transient stream, the primary stream stays placed.
        w.live.remove(&1);
        assert_eq!(w.at(20_000), vec![]);
        assert!(w.routing.placed(2));
        // Pausing parks the remaining stream cleanly.
        w.tabs.insert(2, OFF);
        assert_eq!(w.at(21_000), vec![Place::Park(0)]);
    }

    #[test]
    fn multi_stream_pairing_never_guesses_when_a_rival_tab_is_also_audible() {
        let mut w = World::new();
        w.tabs.extend([(1, OFF), (2, OFF)]);
        w.at(0);
        w.live.extend([0, 1]);
        w.at(4_000);
        w.tabs.extend([(1, ON), (2, ON)]);
        for millis in [4_800, 5_600, 7_000] {
            assert_eq!(w.at(millis), vec![]);
        }
        assert!(!w.routing.placed(1) && !w.routing.placed(2));
    }
}
