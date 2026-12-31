//! Listening reports: a connected app says what was heard of a copied title, and Opry
//! writes it at the source as that server's own record. A library server gets a listening
//! session, as its apps sync offline listening, so it counts in its stats; then progress, only
//! when the report is newer than the server's last update and further on. A music server gets
//! a scrobble for each song heard to its end.
//!
//! A report is kept only until it is written: a bounded queue, lost on restart, and the caller
//! may send it again. Writes take turns with a listening session's own progress writes for the
//! same listener and title. Reports are not visits.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::client::{Library, failure, invalid, part};
use super::files::fnv;
use crate::lock;
use crate::stamp::Stamp;
use crate::store::direct::{Protocol, Recording};
use crate::trunk::{Error, Trunk};

/// The turn a listener's writes for one title take.
pub(crate) type Turn = Arc<tokio::sync::Mutex<()>>;
/// A listener's account id and a title's id.
type Whose = (String, String);

/// How many reports may wait to be written.
const QUEUE: usize = 64;
/// How many report ids are remembered, so a repeat does nothing.
const SEEN: usize = 4096;
/// How many of Opry's own progress writes are remembered.
const OURS: usize = 1024;
const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];

/// One stretch of listening, checked. Positions are on the title's timeline in seconds.
#[derive(Clone, Debug)]
pub(crate) struct Report {
    pub id: String,
    pub started: Stamp,
    pub ended: Stamp,
    pub from: f64,
    pub to: f64,
    pub heard: f64,
    pub finished_parts: Vec<usize>,
    pub finished: bool,
    /// The caller did not see it played but judges it was heard. Written the same way; the
    /// flag is kept only in Opry's own count.
    pub inferred: bool,
}

/// What became of a report.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Taken {
    Queued,
    /// The same id came before: nothing is done.
    Again,
}

struct Job {
    app: String,
    book: String,
    account: String,
    report: Report,
}

/// The reports waiting to be written, and what Opry remembers to keep them each written once.
#[derive(Clone, Default)]
pub(crate) struct Reports(Arc<Inner>);

#[derive(Default)]
struct Inner {
    turns: Mutex<BTreeMap<Whose, Weak<tokio::sync::Mutex<()>>>>,
    seen: Mutex<(VecDeque<String>, BTreeSet<String>)>,
    queue: Mutex<Option<mpsc::Sender<Job>>>,
    /// For each listener and title: the server's last update after Opry's own write, and the
    /// time of the report it wrote. A report is newer than that write if it ended later.
    ours: Mutex<BTreeMap<Whose, Ours>>,
    written: AtomicU64,
    inferred: AtomicU64,
    dropped: AtomicU64,
}

impl Reports {
    /// The turn for one listener (`key.0`) and title (`key.1`), shared while anyone holds it.
    pub(crate) fn turn(&self, key: &Whose) -> Turn {
        let mut turns = lock(&self.0.turns);
        if let Some(turn) = turns.get(key).and_then(Weak::upgrade) {
            return turn;
        }
        turns.retain(|_, turn| turn.strong_count() > 0);
        let turn = Turn::default();
        turns.insert(key.clone(), Arc::downgrade(&turn));
        turn
    }

    /// Queues a report from `app` for listener `account` and title `book`. `Err` when the queue is full.
    pub(crate) fn take(&self, trunk: &Trunk, (app, book, account): (&str, &str, &str), report: Report) -> Result<Taken, ()> {
        let seen = format!("{app}|{}", report.id);
        {
            let mut ids = lock(&self.0.seen);
            if ids.1.contains(&seen) {
                return Ok(Taken::Again);
            }
            if ids.0.len() >= SEEN
                && let Some(oldest) = ids.0.pop_front()
            {
                ids.1.remove(&oldest);
            }
            ids.0.push_back(seen.clone());
            ids.1.insert(seen.clone());
        }
        let job = Job { app: app.to_owned(), book: book.to_owned(), account: account.to_owned(), report };
        let mut queue = lock(&self.0.queue);
        let sender = queue.get_or_insert_with(|| {
            let (send, jobs) = mpsc::channel(QUEUE);
            tokio::spawn(run(trunk.clone(), self.clone(), jobs));
            send
        });
        if sender.try_send(job).is_err() {
            let dropped = self.0.dropped.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(app, dropped, "listening report queue full; report dropped");
            drop(queue);
            self.forget(&seen);
            return Err(());
        }
        Ok(Taken::Queued)
    }

    fn forget(&self, seen: &str) {
        let mut ids = lock(&self.0.seen);
        ids.1.remove(seen);
        ids.0.retain(|id| id != seen);
    }

    async fn write(&self, trunk: &Trunk, job: &Job) -> Result<Outcome, Error> {
        let (book, holders) = trunk.direct_holders(&job.book).ok_or_else(invalid)?;
        let (_, account) = holders.into_iter().find(|(id, _)| *id == job.account).ok_or_else(invalid)?;
        let lib = Library::account(&account)?;
        let key = (job.account.clone(), job.book.clone());
        let turn = self.turn(&key);
        let _turn = turn.lock().await;
        match book.protocol {
            Protocol::Books => {
                let live = trunk.direct_sessions().playing(&job.account, &job.book);
                self.write_book(&lib, &book, job, live).await
            }
            Protocol::Music => scrobble(&lib, &book, &job.report).await.map(|()| Outcome::Scrobbled),
        }
    }

    async fn write_book(&self, lib: &Library, book: &Recording, job: &Job, live: bool) -> Result<Outcome, Error> {
        let (r, item) = (&job.report, part(&book.item)?);
        let data = lib.book(item).await?;
        let duration = data["media"]["duration"].as_f64().filter(|n| *n > 0.0).ok_or_else(invalid)?;
        let to = r.to.min(duration);
        let before = progress(lib, item).await?;
        let key = (job.account.clone(), job.book.clone());
        let ended = r.ended.0.saturating_mul(1000);
        let ours = lock(&self.0.ours).get(&key).copied();
        let effective = before.as_ref().map(|p| effective(p, ours));
        let outcome = decide(before.as_ref(), effective, (ended, to, r.finished), live);
        let moves = outcome == Outcome::Moved;
        let current = match &before {
            Some(p) if !moves => p.current,
            _ => to,
        };
        // A report that moves the place is stamped just after the server's last update, so the
        // server's own sync takes it; one that does not keeps its own time.
        let updated = match &before {
            Some(p) if moves => ended.max(p.last + 1),
            _ => ended,
        };
        let session = session_of(job, book, (duration, current), updated);
        let answer = lib.call("api/session/local-all", Some(&json!({ "sessions": [session] }))).await?;
        let result = &answer["results"][0];
        if result["success"] != true {
            return Err(failure());
        }
        let synced = result["progressSynced"] == true;
        if moves && !synced {
            patch(lib, item, &json!({ "currentTime": to, "duration": duration, "progress": (to / duration).min(1.0) })).await?;
        }
        if moves && r.finished {
            patch(lib, item, &json!({ "isFinished": true })).await?;
        }
        if moves || synced {
            // The server's own stamp of this write, if it can be read back; and the place
            // written, which says it was Opry's even when the stamp cannot be read.
            let last = progress(lib, item).await.ok().flatten().map(|after| after.last);
            let mut kept = lock(&self.0.ours);
            if kept.len() >= OURS {
                kept.clear();
            }
            kept.insert(key, Ours { last, ended: ended.max(effective.unwrap_or(0)), position: current });
        }
        Ok(outcome)
    }
}

async fn run(trunk: Trunk, reports: Reports, mut jobs: mpsc::Receiver<Job>) {
    while let Some(job) = jobs.recv().await {
        match reports.write(&trunk, &job).await {
            Ok(outcome) => {
                // Opry's own count of reports is the one place an inferred stretch is marked.
                let written = reports.0.written.fetch_add(1, Ordering::Relaxed) + 1;
                let inferred = reports.0.inferred.fetch_add(u64::from(job.report.inferred), Ordering::Relaxed) + u64::from(job.report.inferred);
                tracing::info!(app = %job.app, item = %job.book, written, inferred, progress = %outcome, "a listening report was written at its source");
            }
            Err(_) => {
                tracing::warn!(app = %job.app, item = %job.book, "a listening report could not be written; the app may send it again");
                reports.forget(&format!("{}|{}", job.app, job.report.id));
            }
        }
    }
}

/// The report as a listening session the library server keeps, as its own apps sync one
/// heard offline. Its id comes from the app's and the report's, so a repeat replaces it.
fn session_of(job: &Job, book: &Recording, (duration, current): (f64, f64), updated: i64) -> Value {
    let r = &job.report;
    let id = format!("opry-{:016x}", fnv(&[job.app.as_bytes(), r.id.as_bytes()]));
    let day = r.started.0.div_euclid(86_400);
    json!({
        "id": id, "libraryItemId": book.item, "mediaType": "book", "duration": duration, "playMethod": 3,
        "mediaPlayer": "Opry", "deviceInfo": { "clientName": "Opry", "deviceId": format!("opry-{}", job.app) },
        "date": r.started.to_string().get(..10), "dayOfWeek": DAYS[day.rem_euclid(7) as usize],
        "timeListening": r.heard, "startTime": r.from.min(current), "currentTime": current,
        "startedAt": r.started.0.saturating_mul(1000), "updatedAt": updated,
        "displayTitle": book.title, "displayAuthor": book.details.authors.join(", "), "mediaMetadata": {}, "chapters": [],
    })
}

/// Opry's own last write of a listener's place in a title: the server's stamp of it when it
/// could be read back, the time of the report it wrote, and the place it wrote.
#[derive(Clone, Copy, Debug)]
struct Ours {
    last: Option<i64>,
    ended: i64,
    position: f64,
}

/// What a report did to the listener's place at the library server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Moved,
    /// The server's place is newer: another device moved it after the report ended.
    Older,
    /// The report ends behind the server's place.
    Behind,
    /// A listener's live session for the title is playing: its place wins.
    Live,
    /// A music server keeps no place.
    Scrobbled,
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Moved => "moved",
            Self::Older => "kept: the server's is newer",
            Self::Behind => "kept: the report is behind it",
            Self::Live => "kept: a live session is playing",
            Self::Scrobbled => "none: songs scrobbled",
        })
    }
}

/// When the server's place was last moved by someone else. A place Opry itself wrote counts
/// from the report it wrote, not from the server's stamp of the write: the server stamps it
/// with its own clock, after any report that ended before it was sent. It is Opry's when the
/// server's stamp is the one read back after Opry's write, or the place is the one Opry wrote.
fn effective(place: &Place, ours: Option<Ours>) -> i64 {
    let mine = |o: &Ours| o.last == Some(place.last) || (place.current - o.position).abs() < 0.5;
    ours.filter(mine).map_or(place.last, |o| o.ended)
}

/// Whether a report moves the place: only when it ended after the place was last moved by
/// someone else, ends further on (or finishes the title), and no live session is playing.
fn decide(before: Option<&Place>, effective: Option<i64>, (ended, to, finished): (i64, f64, bool), live: bool) -> Outcome {
    if live {
        return Outcome::Live;
    }
    if effective.is_some_and(|at| ended <= at) {
        return Outcome::Older;
    }
    if before.is_some_and(|p| to <= p.current + 0.5 && !(finished && !p.finished)) {
        return Outcome::Behind;
    }
    Outcome::Moved
}

/// A listener's place in a book as the server keeps it.
struct Place {
    current: f64,
    finished: bool,
    /// When the server last changed it, in milliseconds.
    last: i64,
}

async fn progress(lib: &Library, item: &str) -> Result<Option<Place>, Error> {
    let mut res = lib.media(&format!("api/me/progress/{item}"))?.send().await.map_err(|_| failure())?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Err(failure());
    }
    let mut body = Vec::new();
    while let Some(piece) = res.chunk().await.map_err(|_| failure())? {
        if body.len() + piece.len() > 65536 {
            return Err(invalid());
        }
        body.extend_from_slice(&piece);
    }
    let data: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let current = data["currentTime"].as_f64().ok_or_else(invalid)?;
    Ok(Some(Place { current, finished: data["isFinished"] == true, last: data["lastUpdate"].as_i64().unwrap_or(0) }))
}

async fn patch(lib: &Library, item: &str, body: &Value) -> Result<(), Error> {
    let url = lib.base.join(&format!("api/me/progress/{item}")).map_err(|_| invalid())?;
    if url.origin() != lib.base.origin() {
        return Err(invalid());
    }
    Library::read_json(lib.client.patch(url).bearer_auth(lib.key.reveal()).json(body)).await.map(|_| ())
}

/// A scrobble for each song of the selection heard to its end, at about when it ended.
async fn scrobble(lib: &Library, book: &Recording, r: &Report) -> Result<(), Error> {
    let songs = lib.selection(&book.item).await?.songs;
    let (started, ended) = (r.started.0.saturating_mul(1000), r.ended.0.saturating_mul(1000));
    let mut end = 0.0;
    for (number, song) in (1..).zip(songs) {
        end += f64::from(song.seconds.unwrap_or_default());
        if !r.finished_parts.contains(&number) {
            continue;
        }
        let at = (started + ((end - r.from).max(0.0) * 1000.0) as i64).clamp(started, ended.max(started));
        lib.music_call("scrobble", &[("id", &song.id), ("time", &at.to_string()), ("submission", "true")]).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(current: f64, last: i64) -> Place {
        Place { current, finished: false, last }
    }

    #[test]
    fn a_place_opry_wrote_counts_from_its_report_not_from_the_server_s_stamp() {
        // With a real server: the first report (0 to 16 s) ended at 943, the server stamped its write 987;
        // the second (16 to 41 s) ended at 969, before that stamp.
        let ours = Ours { last: Some(987), ended: 943, position: 16.0 };
        let server = place(16.0, 987);
        assert_eq!(effective(&server, Some(ours)), 943);
        assert_eq!(decide(Some(&server), Some(943), (969, 41.0, false), false), Outcome::Moved);
        // The stamp could not be read back: the place Opry wrote still says it was Opry's.
        let unread = Ours { last: None, ..ours };
        assert_eq!(effective(&server, Some(unread)), 943);
        // Another device moved it after Opry's write: its stamp and place are its own.
        let moved = place(30.0, 990);
        assert_eq!(effective(&moved, Some(ours)), 990);
        assert_eq!(decide(Some(&moved), Some(990), (969, 41.0, false), false), Outcome::Older);
        assert_eq!(decide(Some(&server), Some(943), (969, 10.0, false), false), Outcome::Behind);
        assert_eq!(decide(Some(&server), Some(943), (969, 41.0, false), true), Outcome::Live);
        assert_eq!(decide(None, None, (969, 41.0, false), false), Outcome::Moved);
    }
}
