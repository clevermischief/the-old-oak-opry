//! Read a whole library into Collection. The phone starts it and may be put down: Opry reads on by
//! itself. A library in pages is read and saved one page at a time, then its covers and file offers a few
//! rows at a time, and the browser is let go between steps, so a listener never waits for a large library.
use super::{Door, Gesture, forward, saved_books::inventory};
use crate::{
    integrations::SavedBooks,
    lock,
    stamp::Stamp,
    store::SavedItem,
    trunk::{
        Error,
        chores::Chore,
        saved_inventory::{Gap, ShelfRow},
        synced::shelf,
    },
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::OwnedRwLockWriteGuard,
    time::{Instant, sleep},
};

/// More pages than any household's library has. It ends a library whose last page points back.
const PAGES: u16 = 500;
/// Rows looked into before the browser is let go.
const ROWS: usize = 4;
const LOOK: Duration = Duration::from_millis(400);
const LOOKS: usize = 30;
const OPENINGS: usize = 3;
/// How long a sync waits for a browser that is being listened to, and for one that is only away or busy.
const LISTENING: Duration = Duration::from_secs(1800);
const AWAY: Duration = Duration::from_secs(120);
/// Steps in a row that may fail before the rest of the covers are left for the next sync.
const PATIENCE: usize = 3;
/// How many times a page may lose its tab to a listener before the sync gives up.
const INTERRUPTIONS: usize = 20;

/// Looks in a row that find another page of the site in its place. The site is asking for a sign-in.
const TURNED_AWAY: usize = 15;

const SIGNED_OUT: &str = "The site is asking for a sign-in in the household browser. Open it there and sign in. Opry then syncs by itself.";
const UNSEEN: &str = "Your Library did not load. Open the site in the household browser and check that it is signed in.";

/// What the phone is told. The counts stay after the sync has ended.
#[derive(Clone, Default, Serialize)]
pub(super) struct Progress {
    running: bool,
    /// The titles are in Collection and their covers are being read.
    covers: bool,
    /// Someone is listening in every tab the sync could read in.
    waiting: bool,
    page: u16,
    audiobooks: usize,
    music: usize,
    added: usize,
    done: usize,
    total: usize,
    /// Rows that could not be read. The rest are kept.
    unread: usize,
    limited: bool,
    /// The site asks the household browser for a sign-in.
    signed_out: bool,
    error: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct Shelf(Arc<Mutex<BTreeMap<String, Progress>>>, Arc<Mutex<BTreeMap<String, Stamp>>>);

impl Shelf {
    /// A parent is looking at the household browser, perhaps to sign in.
    pub fn viewed(&self, lane: &str, now: Stamp) {
        if let Some(home) = super::primary_root_of(lane) {
            lock(&self.1).insert(home, now);
        }
    }

    pub fn last_view(&self, home: &str) -> Option<Stamp> {
        lock(&self.1).get(home).copied()
    }

    pub fn progress(&self, name: &str) -> Progress {
        lock(&self.0).get(name).cloned().unwrap_or_default()
    }

    fn note(&self, name: &str, change: impl FnOnce(&mut Progress)) {
        change(lock(&self.0).entry(name.to_owned()).or_default());
    }

    /// Takes the one place a browser's syncs have. False: this very sync runs already.
    fn take(&self, root: &str, name: &str) -> Result<bool, Error> {
        let mut all = lock(&self.0);
        if all.get(name).is_some_and(|progress| progress.running) {
            return Ok(false);
        }
        if all.iter().any(|(other, progress)| progress.running && other.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))) {
            return Err(Error::Cannot("Another library is being read. Sync again when it has finished.".into()));
        }
        all.insert(name.to_owned(), Progress { running: true, ..Progress::default() });
        Ok(true)
    }
}

/// Ends the report however the reading ends.
struct Running(Shelf, String);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.note(&self.1, |progress| (progress.running, progress.covers, progress.waiting) = (false, false, false));
    }
}

/// Start reading, unless this library is being read already.
pub(super) fn begin(door: &Door, id: &str, setup: SavedBooks) -> Result<(), Error> {
    let name = shelf(&door.home, id);
    if !door.shelf.take(&door.home, &name)? {
        return Ok(());
    }
    let sync = Sync { door: door.clone(), id: id.to_owned(), name, setup };
    tokio::spawn(async move {
        let _running = Running(sync.door.shelf.clone(), sync.name.clone());
        sync.door.filling.give_way().await;
        let read = if sync.setup.paged.is_some() { sync.pages().await } else { sync.at_once().await };
        sync.door.trunk.note_sync(&sync.name, read.is_ok());
        match read {
            Err(error) => {
                let signed_out = error == Error::Cannot(SIGNED_OUT.into());
                if signed_out {
                    sync.door.trunk.note_signed_out(&sync.name);
                }
                sync.note(|progress| (progress.signed_out, progress.error) = (signed_out, Some(error.to_string())));
            }
            Ok(places) => sync.fill(&places).await,
        }
    });
    Ok(())
}

/// The browser, lent to one step of a sync.
struct Turn {
    _page: OwnedRwLockWriteGuard<()>,
    chore: Chore,
    door: Door,
}

struct Sync {
    door: Door,
    id: String,
    name: String,
    setup: SavedBooks,
}

/// What one page listed.
struct Page {
    rows: Vec<SavedItem>,
    next: Option<u16>,
    unread: usize,
    whole: bool,
}

type Places = BTreeMap<String, u16>;

impl Sync {
    fn note(&self, change: impl FnOnce(&mut Progress)) {
        self.door.shelf.note(&self.name, change);
    }

    /// Waits for a tab nobody is listening in. A listener comes first, however long the library is.
    async fn turn(&self) -> Result<Turn, Error> {
        let started = Instant::now();
        loop {
            let refused = match self.door.trunk.sync_lane(&self.door.home) {
                Ok(chore) => {
                    let door = self.door.in_lane(chore.lane())?;
                    let page = door.navigation.clone().write_owned().await;
                    self.note(|progress| progress.waiting = false);
                    return Ok(Turn { _page: page, chore, door });
                }
                Err(refused) => refused,
            };
            let patience = if self.door.trunk.browser_quiet_for(&self.door.home) { AWAY } else { LISTENING };
            if started.elapsed() >= patience {
                return Err(refused);
            }
            self.note(|progress| progress.waiting = true);
            sleep(Duration::from_secs(2)).await;
        }
    }

    /// A library that is one long page is read in one go, while nobody listens.
    async fn at_once(&self) -> Result<Places, Error> {
        if !self.door.trunk.browser_quiet_for(&self.door.home) {
            return Err(Error::Cannot("The browser is in use. Sync after listening finishes.".into()));
        }
        let turn = self.turn().await?;
        let reply = inventory(&turn.door, &self.id, self.setup.library_address()).await?;
        let list = |kind: &str| reply[kind].as_array().cloned().ok_or_else(|| Error::Cannot(UNSEEN.into()));
        let (books, music) = (list("books")?, list("music")?);
        let (audiobooks, albums) = (books.len(), music.len());
        let rows = items(books.into_iter().chain(music)).ok_or_else(|| Error::Cannot("A saved library item could not be identified.".into()))?;
        let added = self.save(&rows, true, &turn)?;
        self.note(|progress| {
            (progress.audiobooks, progress.music, progress.added) = (audiobooks, albums, added);
            progress.limited = reply["limited"] == true;
        });
        self.door.trunk.direct_sessions().purchased.invalidate(Some(&self.id));
        Ok(Places::new())
    }

    fn save(&self, rows: &[SavedItem], full: bool, turn: &Turn) -> Result<usize, Error> {
        let saved = self.door.trunk.save_inventory(&self.door.home, &self.id, (rows, full), turn.chore.token())?;
        Ok(saved.iter().filter(|(_, new)| *new).count())
    }

    /// Reads every page and keeps each as soon as it is read. Answers the page each title was on.
    async fn pages(&self) -> Result<Places, Error> {
        let (mut all, mut places, mut sure, mut interrupted) = (Vec::new(), Places::new(), true, 0);
        let mut number = 1;
        loop {
            self.note(|progress| progress.page = number);
            let turn = self.turn().await?;
            let read = self.page(&turn, number).await.and_then(|mut page| {
                let count = page.rows.len();
                page.rows.retain(|row| !places.contains_key(&row.item));
                // A title met twice pushed another off its page, so this reading cannot say what is gone.
                page.whole &= page.rows.len() == count;
                let added = self.save(&page.rows, false, &turn)?;
                Ok((page, added))
            });
            let (page, added) = match read {
                Err(_) if self.lost(&turn) && interrupted < INTERRUPTIONS => {
                    // Someone began to listen in this very tab, or the browser restarted. The page is read again.
                    interrupted += 1;
                    continue;
                }
                read => read?,
            };
            tracing::info!(page = number, rows = page.rows.len(), unread = page.unread, whole = page.whole, "a library page was read");
            self.note(|progress| {
                progress.audiobooks += page.rows.len();
                progress.added += added;
                progress.unread += page.unread;
            });
            sure &= page.whole;
            places.extend(page.rows.iter().map(|row| (row.item.clone(), number)));
            all.extend(page.rows);
            let Some(next) = page.next.filter(|next| *next > number && *next <= PAGES) else {
                self.note(|progress| progress.limited = page.next.is_some());
                if sure && page.next.is_none() && self.save(&all, true, &turn).is_err() {
                    tracing::warn!("the titles that left a library could not be told apart this time");
                }
                self.door.trunk.direct_sessions().purchased.invalidate(Some(&self.id));
                return Ok(places);
            };
            number = next;
        }
    }

    /// Whether the tab lent to this step was taken by a listener or went away.
    fn lost(&self, turn: &Turn) -> bool {
        self.door.trunk.idle_library_token(&turn.door.root).ok() != Some(turn.chore.token())
    }

    /// Opens a page and reads it until two looks in a row say the same.
    async fn page(&self, turn: &Turn, number: u16) -> Result<Page, Error> {
        let look = Gesture::ShelfPage { id: self.id.clone(), page: number };
        let (mut elsewhere, mut refused) = (0, 0);
        for _ in 0..OPENINGS {
            if forward(&turn.door.socket, &Gesture::CatalogOpen { address: self.setup.library_page(number) }).await.is_err() {
                sleep(LOOK * 4).await;
                continue;
            }
            let (mut last, mut same, mut away) = (Value::Null, 0, 0);
            for _ in 0..LOOKS {
                sleep(LOOK).await;
                let reply = forward(&turn.door.socket, &look).await.unwrap_or_default();
                if reply["unsupported"] == true {
                    return Err(Error::Cannot("Sync needs the display-driven browser.".into()));
                }
                elsewhere += usize::from(reply["elsewhere"] == true);
                refused += usize::from(reply.is_null());
                away = if reply["elsewhere"] == true { away + 1 } else { 0 };
                if away == TURNED_AWAY {
                    tracing::warn!(page = number, "the site shows another page than its library: it wants a sign-in");
                    return Err(Error::Cannot(SIGNED_OUT.into()));
                }
                same = if reply["ready"] == true && reply == last { same + 1 } else { 0 };
                // A row that stays unreadable is left out, and a page without a next one ends the library:
                // both only once the page has plainly settled.
                if same >= if reply["whole"] == true && reply["next"].is_u64() { 1 } else { 5 } {
                    return read_page(reply).ok_or_else(|| Error::Cannot("A saved library item could not be identified.".into()));
                }
                last = reply;
            }
        }
        tracing::warn!(page = number, elsewhere, refused, "a library page could not be read");
        Err(Error::Cannot(if number == 1 || elsewhere > LOOKS {
            UNSEEN.into()
        } else {
            format!("Page {number} of Your Library could not be read. The titles before it are in Collection. Sync again to read the rest.")
        }))
    }

    /// Reads the covers and file offers that Collection still lacks. Nothing here can undo the sync.
    async fn fill(&self, places: &Places) {
        let files = self.setup.paged.as_ref().is_some_and(|paged| paged.downloads.is_some());
        let mut steps: BTreeMap<u16, Vec<Gap>> = BTreeMap::new();
        for mut gap in self.door.trunk.shelf_gaps(&self.door.home, self.setup.origin()) {
            gap.files &= files;
            if let Some(page) = places.get(&gap.item).filter(|_| gap.cover || gap.files) {
                steps.entry(*page).or_default().push(gap);
            }
        }
        let total = steps.values().map(Vec::len).sum();
        self.note(|progress| (progress.covers, progress.total) = (total > 0, total));
        let mut failures = 0;
        for (number, gaps) in steps {
            for rows in gaps.chunks(ROWS) {
                let filled = self.rows(number, rows).await;
                failures = if filled.is_ok() { 0 } else { failures + 1 };
                if failures == PATIENCE {
                    self.note(|progress| progress.error = Some("Some covers could not be read. Sync again to read the rest.".into()));
                    return;
                }
                self.note(|progress| progress.done += rows.len());
                // Whoever is waiting for the browser goes first.
                sleep(LOOK).await;
            }
        }
    }

    async fn rows(&self, number: u16, gaps: &[Gap]) -> Result<(), Error> {
        let pick = |wanted: fn(&Gap) -> bool| gaps.iter().filter(|gap| wanted(gap)).map(|gap| gap.item.clone()).collect();
        let look = Gesture::ShelfRows { id: self.id.clone(), page: number, covers: pick(|gap| gap.cover), files: pick(|gap| gap.files) };
        let turn = self.turn().await?;
        for opening in 0..OPENINGS {
            // The page of the last step is usually still there.
            if opening > 0 {
                let _ = forward(&turn.door.socket, &Gesture::CatalogOpen { address: self.setup.library_page(number) }).await;
            }
            for _ in 0..if opening == 0 { 1 } else { LOOKS / 2 } {
                let mut reply = forward(&turn.door.socket, &look).await.unwrap_or_default();
                let rows: Vec<ShelfRow> = serde_json::from_value(reply["books"].take()).unwrap_or_default();
                if reply["ready"] == true && any_read(&rows) {
                    return self.door.trunk.save_shelf_rows(&self.door.home, self.setup.origin(), (number, &rows), turn.chore.token());
                }
                sleep(LOOK).await;
            }
        }
        tracing::warn!(page = number, rows = gaps.len(), "covers on a library page could not be read");
        Err(Error::Cannot("The covers could not be read.".into()))
    }
}

fn any_read(rows: &[ShelfRow]) -> bool {
    rows.iter().any(|row| row.cover.is_some() || row.files.is_some())
}

fn items(rows: impl Iterator<Item = Value>) -> Option<Vec<SavedItem>> {
    rows.map(|row| serde_json::from_value(row).ok()).collect()
}

fn read_page(mut reply: Value) -> Option<Page> {
    let Value::Array(rows) = reply["books"].take() else { return None };
    let mut known = BTreeSet::new();
    let rows = items(rows.into_iter())?.into_iter().filter(|row| known.insert(row.item.clone())).collect();
    let next = reply["next"].as_u64().and_then(|next| u16::try_from(next).ok());
    Some(Page { rows, next, unread: reply["unread"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0), whole: reply["whole"] == true })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::ROOT;
    use serde_json::json;

    #[test]
    fn a_page_is_read_with_the_way_on_and_without_a_row_twice() {
        let row = |item: &str| json!({"item":item,"title":"Amber","address":"https://books.example/1","added_at":null});
        let page = read_page(json!({"ok":true,"ready":true,"books":[row("1"), row("1"), row("2")],"next":3,"unread":1,"whole":false})).unwrap();
        assert_eq!((page.rows.len(), page.next, page.unread, page.whole), (2, Some(3), 1, false));
        assert_eq!(read_page(json!({"ok":true,"books":[],"next":null,"whole":true})).unwrap().next, None);
        assert!(read_page(json!({"ok":true,"books":[{"title":"Amber"}]})).is_none());
    }

    #[test]
    fn viewing_a_lane_only_reschedules_its_own_browser() {
        let shelf = Shelf::default();
        shelf.viewed("browser-kids-2", Stamp(1000));
        assert_eq!(shelf.last_view("browser-kids"), Some(Stamp(1000)));
        assert_eq!(shelf.last_view(ROOT), None);
        shelf.viewed("browser-2", Stamp(1200));
        assert_eq!(shelf.last_view(ROOT), Some(Stamp(1200)));
        assert_eq!(shelf.last_view("browser-kids"), Some(Stamp(1000)));
    }

    #[test]
    fn one_library_is_read_at_a_time_in_each_browser() {
        let shelf = Shelf::default();
        assert!(shelf.take("browser", "browser/one").unwrap());
        assert!(!shelf.take("browser", "browser/one").unwrap(), "the same sync is joined");
        assert!(shelf.take("browser", "browser/two").is_err());
        assert!(shelf.take("browser-kids", "browser-kids/two").unwrap(), "another browser has its own");
        shelf.note("browser/one", |progress| progress.audiobooks = 3);
        drop(Running(shelf.clone(), "browser/one".into()));
        assert_eq!((shelf.progress("browser/one").running, shelf.progress("browser/one").audiobooks), (false, 3));
        assert!(shelf.take("browser", "browser/two").unwrap());
    }

    #[test]
    fn an_all_empty_row_batch_does_not_count_as_read() {
        let empty: Vec<ShelfRow> = serde_json::from_value(json!([{"item":"1","cover":null},{"item":"2"}])).unwrap();
        assert!(!any_read(&empty));
        let with_cover: Vec<ShelfRow> = serde_json::from_value(json!([{"item":"1","cover":null},{"item":"2","cover":"/9j/ok"}])).unwrap();
        assert!(any_read(&with_cover));
        let with_files: Vec<ShelfRow> = serde_json::from_value(json!([{"item":"1","files":false}])).unwrap();
        assert!(any_read(&with_files));
    }
}
