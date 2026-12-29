//! After a loan sync, read what each borrowed book's own page and player say about it. Opry does this by
//! itself, so a parent may put the phone down. A listener comes first: the browser is let go between steps.
use super::{Door, Gesture, catalog::refresh_details, forward, seeking};
use crate::{
    lock,
    store::Chapter,
    trunk::{Error, chores::Chore},
};
use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{Instant, sleep};

/// Books whose pages are looked at again in one sync, though nothing about them is missing.
const RECHECKS: usize = 6;
/// A player can take a quarter of a minute to open from a cold start.
const OPENING: Duration = Duration::from_secs(30);

/// What the phone is told while books are being read.
#[derive(Clone, Default, Serialize)]
pub(super) struct Progress {
    running: bool,
    done: usize,
    total: usize,
    title: String,
    /// Books on loan that still lack a cover or a table of contents.
    unread: Vec<String>,
    /// A newer sync wants the browser.
    #[serde(skip)]
    stop: bool,
}

#[derive(Clone, Default)]
pub(super) struct Filling(Arc<Mutex<Progress>>);

impl Filling {
    pub fn progress(&self) -> Progress {
        lock(&self.0).clone()
    }

    /// Let a newer sync have the browser: end the reading at its next step and wait for that.
    pub async fn give_way(&self) {
        for _ in 0..80 {
            {
                let mut progress = lock(&self.0);
                if !progress.running {
                    return;
                }
                progress.stop = true;
            }
            sleep(Duration::from_millis(150)).await;
        }
    }

    fn stopped(&self) -> bool {
        lock(&self.0).stop
    }
}

/// Ends the report however the reading ends.
struct Running(Filling);

impl Drop for Running {
    fn drop(&mut self) {
        let mut progress = lock(&self.0.0);
        (progress.running, progress.stop) = (false, false);
        progress.title.clear();
    }
}

/// Start reading, unless an earlier sync's reading still runs. That one looks at the new loans too.
/// The reading keeps the lane the sync was lent until it ends.
pub(super) fn begin(door: &Door, chore: Chore) {
    {
        let mut progress = lock(&door.filling.0);
        if progress.running {
            return;
        }
        *progress = Progress { running: true, ..Progress::default() };
    }
    let door = door.clone();
    tokio::spawn(async move {
        let running = Running(door.filling.clone());
        fill(&door).await;
        drop(chore);
        lock(&running.0.0).unread = door.trunk.loan_reads(&door.home).into_iter().filter(|b| b.bare || !b.contents).map(|b| b.title).collect();
    });
}

async fn fill(door: &Door) {
    let mut seen = std::collections::HashSet::new();
    let mut rechecks = RECHECKS;
    loop {
        // Asked again for each book: a second sync may have brought more loans.
        let books = door.trunk.loan_reads(&door.home);
        let Some(book) = books.iter().find(|b| !seen.contains(&b.id)) else { break };
        seen.insert(book.id.clone());
        {
            let mut progress = lock(&door.filling.0);
            (progress.done, progress.total, progress.title) = (seen.len(), books.len().max(seen.len()), book.title.clone());
        }
        if book.bare || rechecks > 0 {
            rechecks = rechecks.saturating_sub(1);
            let _lock = door.navigation.write().await;
            if door.trunk.idle_library_token(&door.root).is_err() {
                return;
            }
            let _ = refresh_details(door, &book.id, true).await;
        }
        // A book's player is opened only while nothing plays: its page may make a stream of its own,
        // which must not be taken for a listener's. Its contents wait for a quiet sync.
        if !book.contents && !door.filling.stopped() && door.trunk.browser_quiet_for(&door.home) {
            let _ = contents(door, &book.id).await;
        }
        if door.filling.stopped() || door.trunk.idle_library_token(&door.root).is_err() {
            return;
        }
    }
    leave(door).await;
}

/// Put the loans list back, so no book's player is left open.
async fn leave(door: &Door) {
    let Some(setup) = door.trunk.library_setup_for(&door.home) else { return };
    let (Ok(origin), Some(routes)) = (setup.origin(), setup.catalog) else { return };
    let _lock = door.navigation.write().await;
    if door.trunk.idle_library_token(&door.root).is_ok() {
        let _ = forward(&door.socket, &Gesture::CatalogOpen { address: format!("{origin}{}", routes.loans) }).await;
    }
}

/// Read a borrowed book's contents from its player, opening the player first when it is not open. Nothing is played.
pub(super) async fn contents(door: &Door, id: &str) -> Result<Vec<Chapter>, Error> {
    let (title, addresses) = door.trunk.player_addresses(id)?;
    if !showing(door, id, (&title, &addresses)).await? {
        let address = addresses.first().ok_or_else(|| Error::Cannot("This audiobook is not on loan now.".into()))?;
        let lock = door.navigation.write().await;
        door.trunk.idle_library_token(&door.root)?;
        forward(&door.socket, &Gesture::CatalogOpen { address: address.clone() })
            .await
            .map_err(|_| Error::Cannot("The browser is busy. Try again in a moment.".into()))?;
        drop(lock);
        let deadline = Instant::now() + OPENING;
        while !showing(door, id, (&title, &addresses)).await? {
            if Instant::now() > deadline {
                return Err(Error::Cannot("The player did not open this audiobook. Check it in View browser.".into()));
            }
            sleep(Duration::from_millis(600)).await;
            door.trunk.idle_library_token(&door.root)?;
            if door.filling.stopped() {
                return Err(Error::Cannot("A loan sync has started. Try again when it is done.".into()));
            }
        }
    }
    let mut read = Err(Error::Cannot("Could not read the contents.".into()));
    for _ in 0..3 {
        let lock = door.navigation.write().await;
        read = seeking::read_contents(&door.socket, addresses.clone(), title.clone()).await;
        drop(lock);
        if read.is_ok() {
            break;
        }
        // The page still moves for a moment after the player has named the book.
        sleep(Duration::from_millis(900)).await;
    }
    let chapters = read?;
    door.trunk.save_chapters(id, chapters.clone())?;
    Ok(chapters)
}

/// Whether the player shows this book with its controls ready. Its clock gives the book's exact length.
async fn showing(door: &Door, id: &str, (title, addresses): (&str, &[String])) -> Result<bool, Error> {
    let _lock = door.navigation.write().await;
    let look = Gesture::InspectBook { addresses: addresses.to_vec(), title: title.into() };
    // A page that is still arriving can fail a look. The next look decides.
    let Ok(state) = forward(&door.socket, &look).await else { return Ok(false) };
    if let Some(seconds) = seeking::book_length(&state) {
        door.trunk.note_length(id, seconds)?;
    }
    Ok(state["matched"] == true && state["chapter"].is_string())
}
