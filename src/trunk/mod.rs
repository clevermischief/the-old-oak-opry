//! The bridge core. It joins roots (sound sources) to branches (stream addresses) and
//! applies the rules for when a root is asked to play or pause.
//!
//! It never talks to a speaker and never signs in anywhere: speakers fetch from it. Sound
//! passes through in memory only.

mod activity;
pub(crate) mod addresses;
mod admin;
pub mod apps;
pub(crate) mod chores;
mod collection;
mod covers;
mod direct;
mod direct_pulls;
pub(crate) mod downloads;
pub(crate) use direct_pulls::Pull;
mod formats;
mod heard;
mod lanes;
mod library;
mod listener;
mod loan_reads;
mod now;
mod pump;
mod registry;
mod remote;
mod roots;
mod rules;
pub(crate) mod saved_inventory;
mod selection;
mod session;
mod speakers;
pub(crate) mod synced;
mod types;
mod view;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::browser::ROOT;
use crate::pcm::Ring;
use crate::secret::Key;
use crate::stamp::Stamp;
use crate::store::db::Db;
use crate::{encode, lock, store};

pub use activity::{ActivityView, MOST_ACTIVITY_DAYS};
pub(crate) use formats::CheckTurn;
pub use formats::{CheckView, KeptView, SoundCheckView, Stage};
pub use lanes::StreamsView;
pub use listener::{Arrival, Delivery, Guest, Listener};
pub use now::{Listening, Sound, SourceNow, SpeakerNow, Taking};
pub use registry::{Fallback, MAX_NAME, SpeakerView};
pub(crate) use remote::{IntroKind, RemoteRequest};
pub use roots::{RootReport, SoundSink};
#[cfg(unix)]
pub(crate) use selection::Selection;
pub use speakers::{Contact, ControllerView, checked_base, checked_controller};
pub use types::{Clock, Command, Control, Error, Hint, Options, RootState, SaveFn, SystemClock, Timings};
pub use view::{BranchView, Needs, ReportView, RootView, Snapshot};

/// The bridge core. One per home. Cloning it gives another handle to the same trunk.
#[derive(Clone)]
pub struct Trunk {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    direct_sessions: crate::direct::Sessions,
    db: Arc<Db>,
    save: Mutex<SaveFn>,
    encoder: encode::Factory,
    decoder: encode::Decoder,
    timings: Timings,
    public_url: String,
    clock: Arc<dyn Clock>,
    version: u32,
    api_key: Key,
    roots_key: Key,
    tls_required: bool,
    state: Mutex<State>,
    changed: watch::Sender<u64>,
}

struct State {
    remote_key: Key,
    check_key: Key,
    stream_lives: HashMap<String, watch::Sender<()>>,
    pulls: direct_pulls::Pulls,
    direct: store::direct::DirectLibrary,
    remote: remote::Remote,
    roots: BTreeMap<String, Root>,
    branches: BTreeMap<String, Branch>,
    keys: HashMap<String, String>, // key -> branch id
    controllers: BTreeMap<String, store::Controller>,
    apps: BTreeMap<String, store::App>,
    /// Per-browser-pool saved-book integrations, keyed by pool primary root ID (e.g. `browser-trial`, `browser-kids`).
    book_integrations: BTreeMap<String, BTreeSet<String>>,
    shelves: synced::Shelves,
    activity: activity::Log,
    formats: formats::Formats,
    known: registry::Registry,
    streams: lanes::Streams,
    last_id: u64, // links, sessions and listeners draw from one counter
    closed: bool,
}

struct Root {
    def: store::Root,
    link: Option<Link>, // none while the add-on is away
    state: RootState,
    title: String,
    artist: String,
    browser: selection::BrowserSession,
    pause_at: Option<Instant>, // when to ask the root to pause
    shared: Arc<RootShared>,
}

/// The part of a root that the sound path reads without the trunk's lock.
pub(crate) struct RootShared {
    playing: AtomicBool,          // switched on and reported playing
    sinks: Mutex<Vec<Arc<Ring>>>, // the streams that take this root's sound
    sound_gen: AtomicU64,         // the sound connection that may feed
}

struct Link {
    token: u64,
    ctl: Box<dyn Control>,
    can: Vec<Command>,
    unheard: bool, // no state report yet on this connection
}

struct Branch {
    def: store::Branch,
    report: Option<Report>,
    session: Option<session::Session>,
    /// The browser root that serves this title now, if it is not the one it was made on.
    lane: Option<String>,
}

/// A controller's latest hint about the speaker on a branch.
struct Report {
    hint: Hint,
    speaker: String,
    at: Instant,
    wall: Stamp,
}

impl Root {
    fn new(def: store::Root) -> Self {
        let shared = RootShared { playing: AtomicBool::new(false), sinks: Mutex::new(Vec::new()), sound_gen: AtomicU64::new(0) };
        Self {
            def,
            browser: Default::default(),
            link: None,
            state: RootState::Unknown,
            title: String::new(),
            artist: String::new(),
            pause_at: None,
            shared: Arc::new(shared),
        }
    }
}

#[cfg(test)]
impl State {
    /// An empty trunk that keeps no history, for a test of one part of it.
    fn blank() -> Self {
        Self {
            remote_key: Key::default(),
            check_key: Key::default(),
            stream_lives: HashMap::new(),
            pulls: Default::default(),
            direct: Default::default(),
            remote: Default::default(),
            roots: BTreeMap::new(),
            branches: BTreeMap::new(),
            keys: HashMap::new(),
            controllers: BTreeMap::new(),
            apps: BTreeMap::new(),
            book_integrations: BTreeMap::new(),
            shelves: Default::default(),
            activity: activity::Log::new(0, None, Vec::new(), Stamp(0)),
            formats: Default::default(),
            known: Default::default(),
            streams: lanes::Streams::new(4, None, &BTreeMap::new()),
            last_id: 0,
            closed: false,
        }
    }
}

impl State {
    fn title_root(&self, id: &str) -> Result<&str, Error> {
        self.branches.get(id).filter(|b| b.def.book.is_some()).map(Branch::root_id).ok_or_else(|| Error::NotFound("Unknown title.".into()))
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }
}

impl Trunk {
    pub(crate) fn browser_navigation(&self, root: &str) -> Result<Arc<tokio::sync::RwLock<()>>, Error> {
        lock(&self.inner.state)
            .roots
            .get(root)
            .filter(|r| r.def.kind == store::Kind::Browser)
            .map(|r| r.browser.navigation.clone())
            .ok_or_else(|| Error::Cannot("Connect the browser source.".into()))
    }

    /// Builds the trunk from saved state using an in-memory SQLite database.
    pub fn new(options: Options) -> Self {
        let db = match Db::in_memory() {
            Ok(db) => Arc::new(db),
            Err(e) => {
                tracing::error!(err = %e, "could not initialize in-memory database");
                unreachable!("in-memory SQLite initialization failed: {e}")
            }
        };
        Self::new_with_db(options, db)
    }

    /// Builds the trunk from saved state and a persistent `opry.db` handle.
    pub fn new_with_db(options: Options, db: Arc<Db>) -> Self {
        let now = options.clock.wall();
        let migrated = db.migrate_legacy_visits(&options.state.activity).unwrap_or(false);
        let stored_visits: Vec<store::Visit> =
            db.list_visits(1000).map(|rows| rows.into_iter().map(|r| r.visit).collect()).unwrap_or_else(|_| options.state.activity.clone());
        let mut book_integrations: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        if !options.state.book_integrations.is_empty() {
            book_integrations.insert(ROOT.to_owned(), options.state.book_integrations.iter().cloned().collect());
        }
        for (root_id, list) in &options.state.browser_book_integrations {
            if !list.is_empty() {
                book_integrations.entry(root_id.clone()).or_default().extend(list.iter().cloned());
            }
        }
        let mut activity = activity::Log::new(options.activity_days, options.state.activity_days, stored_visits, now);
        if migrated {
            let _ = db.prune_visits(activity.days(), now, 1000);
            activity.mark_unsaved();
        }
        let check_key =
            if options.state.check_key.is_unset() { Key::generate().unwrap_or_else(|_| options.state.remote_key.clone()) } else { options.state.check_key };
        let mut state = State {
            remote_key: options.state.remote_key,
            check_key,
            stream_lives: HashMap::new(),
            pulls: Default::default(),
            direct: options.state.direct.clone(),
            remote: Default::default(),
            roots: BTreeMap::new(),
            branches: BTreeMap::new(),
            keys: HashMap::new(),
            controllers: BTreeMap::new(),
            apps: options.state.apps.iter().map(|app| (app.id.clone(), app.clone())).collect(),
            shelves: synced::Shelves::load(&db, &book_integrations),
            book_integrations,
            activity,
            formats: Default::default(),
            known: registry::Registry::new(&options.state.speakers, &options.state.speaker_formats),
            streams: lanes::Streams::new(options.browser_streams.max(1), options.state.browser_streams, &options.state.browser_pool_streams),
            last_id: 0,
            closed: false,
        };
        for def in &options.state.controllers {
            state.controllers.insert(def.id.clone(), def.clone());
        }
        for def in &options.state.roots {
            state.roots.insert(def.id.clone(), Root::new(library::current(def.clone())));
        }
        for def in &options.state.branches {
            if (def.book.is_some() || state.roots.contains_key(&def.root_id)) && !def.key.is_unset() {
                state.keys.insert(def.key.reveal().to_owned(), def.id.clone());
                state.branches.insert(def.id.clone(), Branch { def: def.clone(), report: None, session: None, lane: None });
            }
        }
        // Ensure existing direct accounts are linked to the default group if unattached.
        for account_id in state.direct.accounts.keys() {
            if db.groups_for_direct_account(account_id).is_ok_and(|g| g.is_empty()) {
                let _ = db.attach_group_direct_account(store::db::DEFAULT_GROUP_ID, account_id);
            }
        }
        let inner = Inner {
            direct_sessions: Default::default(),
            db,
            save: Mutex::new(options.save),
            encoder: options.encoder,
            decoder: options.decoder,
            timings: options.timings,
            public_url: options.public_url,
            clock: options.clock,
            version: options.state.version,
            api_key: options.state.api_key,
            roots_key: options.state.roots_key,
            tls_required: options.state.tls_required,
            state: Mutex::new(state),
            changed: watch::channel(0).0,
        };
        Self { inner: Arc::new(inner) }
    }

    /// Returns the home root ID of a branch (`def.root_id`), used for group/pool authorization checks.
    pub fn branch_home_root(&self, id: &str) -> Option<String> {
        self.branch_source(id).map(|(root, _)| root)
    }

    /// Home root and whether the branch has a collection title rather than live browser audio.
    pub(crate) fn branch_source(&self, id: &str) -> Option<(String, bool)> {
        lock(&self.inner.state).branches.get(id).map(|b| (b.def.root_id.clone(), b.def.book.is_some()))
    }

    /// Returns the trunk's SQLite database handle.
    pub fn db(&self) -> &Arc<Db> {
        &self.inner.db
    }

    /// Configures per-browser-pool lane ceilings (called on startup after `OPRY_BROWSER_SOCKETS` is parsed).
    pub fn configure_browser_pools(&self, pools: &[crate::browser::PoolConfig]) {
        let mut st = lock(&self.inner.state);
        for pool in pools {
            let ceiling = u32::try_from(pool.lanes).unwrap_or(1).max(1);
            st.streams.set_ceiling(&pool.id, ceiling);
        }
    }

    /// Applies the timed rules for as long as it is polled. It never returns.
    pub async fn run(&self) {
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        loop {
            tick.tick().await;
            self.tick(self.inner.clock.now());
        }
    }

    /// Ends every stream and every root connection.
    pub fn close(&self) {
        let mut st = lock(&self.inner.state);
        if st.closed {
            return;
        }
        st.closed = true;
        st.pulls.close();
        let ids: Vec<String> = st.branches.keys().cloned().collect();
        for id in ids {
            st.end_session(&id);
        }
        for root in st.roots.values_mut() {
            if let Some(link) = root.link.take() {
                link.ctl.close();
            }
        }
        // The listeners that were let go just now still count as visits.
        let wall = self.inner.clock.wall();
        let added = st.settle_activity(self.inner.clock.now(), self.inner.timings.visit_after, wall);
        self.inner.persist_visits(&added, st.activity.days(), wall);
        if st.activity.take_unsaved() {
            let _ = self.inner.save(&st);
        }
        self.inner.notify();
    }

    /// Reports whether `close` has been called.
    pub fn is_closed(&self) -> bool {
        lock(&self.inner.state).closed
    }

    /// Reports whether a candidate opens the private door.
    pub fn check_api_key(&self, candidate: &str) -> bool {
        self.inner.api_key.matches(candidate)
    }

    /// Reports whether a candidate lets a root dial in.
    pub fn check_roots_key(&self, candidate: &str) -> bool {
        self.inner.roots_key.matches(candidate)
    }

    /// Returns a receiver that sees a new number after every change. Changes are merged: a
    /// slow reader misses none of the state, only the count of changes.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.changed.subscribe()
    }
}

impl Inner {
    /// Tells every subscriber that something changed.
    fn notify(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Persists newly finished visits into `opry.db` and prunes according to `days`.
    pub(super) fn persist_visits(&self, visits: &[store::Visit], days: u32, wall: Stamp) {
        if days == 0 {
            let _ = self.db.prune_visits(0, wall, 1000);
            return;
        }
        for visit in visits {
            let _ = self.db.insert_visit(visit, None);
        }
        if !visits.is_empty() {
            let _ = self.db.prune_visits(days, wall, 1000);
        }
    }

    /// Writes the roots and branches as they are now.
    fn save(&self, st: &State) -> Result<(), Error> {
        self.prepare_save(st)()
    }

    /// Reserve the writer while holding state, so a newer change can never be overwritten
    /// by an older snapshot. The writer needs no access to live state once reserved.
    fn prepare_save<'a>(&'a self, st: &State) -> impl FnOnce() -> Result<(), Error> + use<'a> {
        let mut roots: Vec<store::Root> = st.roots.values().map(|r| r.def.clone()).collect();
        roots.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        let mut branches: Vec<store::Branch> = st.branches.values().map(|b| b.def.clone()).collect();
        branches.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        let controllers = st.controllers.values().cloned().collect();
        let default_books: Vec<String> = st.book_integrations.get(ROOT).map(|s| s.iter().cloned().collect()).unwrap_or_default();
        let extra_books: BTreeMap<String, Vec<String>> =
            st.book_integrations.iter().filter(|(k, v)| k.as_str() != ROOT && !v.is_empty()).map(|(k, v)| (k.clone(), v.iter().cloned().collect())).collect();
        let state = store::State {
            direct: st.direct.clone(),
            version: self.version,
            api_key: self.api_key.clone(),
            roots_key: self.roots_key.clone(),
            remote_key: st.remote_key.clone(),
            check_key: st.check_key.clone(),
            tls_required: self.tls_required,
            roots,
            branches,
            controllers,
            book_integrations: default_books,
            browser_book_integrations: extra_books,
            activity_days: st.activity.chosen(),
            browser_streams: st.streams.default_chosen(),
            browser_pool_streams: st.streams.extra_chosen(),
            activity: if self.db.path().is_some() { Vec::new() } else { st.activity.to_store() },
            speakers: st.known.to_store(st.activity.days(), self.clock.wall()),
            speaker_formats: Vec::new(),
            apps: st.apps.values().cloned().collect(),
        };
        let write = lock(&self.save);
        move || {
            write(&state).map_err(|e| {
                tracing::error!(err = %e, "the state could not be saved");
                Error::Internal("the bridge could not save that".to_owned())
            })
        }
    }
}
