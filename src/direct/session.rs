//! A listener's session with a directly played title: one for each listener and title, shared
//! by every speaker playing it for them. A caller's first moments are a trial of its own.
mod arrival;
mod ends;
mod live;
mod music;
mod trial;
use super::client::{Library, invalid};
use super::media::Input;
use super::reader::Reader;
use super::shared::Feed;
use super::upstream::{Book, Upstream};
use crate::{
    lock, secret,
    store::direct::{Account, Protocol},
    trunk::Error,
};
use arrival::arrival;
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Semaphore, broadcast, watch};

pub(crate) use live::Live;
pub(crate) use live::{LivePart, chapter as chapter_at};
pub(crate) use trial::Trial;

/// How many listening sessions may run at once.
const MOST: usize = 16;
/// How many callers may be on trial at once. One more waits for a place, not for a set time.
const MOST_TRIALS: usize = 8;
/// How far a book steps back for a speaker that moves to the address of the chapter already
/// playing: about what it had been sent and had not yet played when it was told to
/// move. A first figure, until a speaker has been timed.
const STEP_BACK: f64 = 2.0;

#[derive(Clone)]
pub(crate) struct Target {
    pub account_id: String,
    pub book_id: String,
    pub account: Account,
    pub item: String,
    pub title: String,
}
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Play,
    Pause,
    Seek(f64),
    Relative(f64),
    Speed(f64),
    Navigate(crate::browser::SeekTarget),
    /// Play from chapter N's start, unless the listener is inside it already: then carry on.
    Enter(u32),
    Track(usize),
    Previous,
    Next,
    Shuffle(bool),
    Repeat(music::Repeat),
    Stop,
}
/// What a speaker's address asks of a book when it arrives: a jump, or a chapter of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Seek(crate::browser::SeekTarget),
    Chapter(u32),
}
#[derive(Clone)]
pub(super) struct Samples {
    pub data: Bytes,
    pub rate: u32,
    pub channels: u16,
}
#[derive(Clone, Copy)]
struct Playhead {
    position: f64,
    duration: f64,
    speed: f64,
    paused: bool,
    generation: u64,
    stop: bool,
}
pub(super) struct Session {
    pub target: Target,
    pub id: String,
    pub sound: broadcast::Sender<Samples>,
    state: Mutex<Playhead>,
    source: Mutex<Option<(crate::trunk::Sound, String)>>,
    shared: super::shared::Shared,
    reconnecting: Arc<()>,
    queue: Mutex<Option<music::Queue>>,
    chapters: Mutex<Vec<(String, f64)>>,
    /// What the first speaker's address asked of the title, and whether it was moving within it.
    starting: Mutex<Option<(Request, bool)>>,
    changed: watch::Sender<u64>,
    /// A listener has stayed for it. Until then it keeps nothing at the library server.
    kept: AtomicBool,
    /// Its progress writes take turns with listening reports for the same listener and title.
    writer: super::listening::Turn,
}
type Active = BTreeMap<(String, String), Arc<Session>>;
#[derive(Clone)]
pub(crate) struct Sessions {
    active: Arc<Mutex<Active>>,
    failures: Arc<Mutex<BTreeMap<String, String>>>,
    pub(crate) inventory: Arc<tokio::sync::Mutex<()>>,
    trials: Arc<Semaphore>,
    /// Temporary originals authorized through the household browser.
    pub(crate) purchased: crate::purchases::Holds,
    /// Each app's places for reading files to copy.
    pub(crate) copies: super::files::Copies,
    /// Listening reports, and the turns that keep their writes and a session's apart.
    pub(crate) reports: super::listening::Reports,
    /// Default auto-sync interval from `OPRY_DIRECT_SYNC_MINUTES`.
    pub(crate) default_sync_minutes: Arc<AtomicU32>,
}
impl Default for Sessions {
    fn default() -> Self {
        let trials = Arc::new(Semaphore::new(MOST_TRIALS));
        Self {
            active: Default::default(),
            failures: Default::default(),
            inventory: Default::default(),
            trials,
            purchased: Default::default(),
            copies: Default::default(),
            reports: Default::default(),
            default_sync_minutes: Arc::new(AtomicU32::new(crate::config::DEFAULT_DIRECT_SYNC_MINUTES)),
        }
    }
}
fn key(target: &Target) -> (String, String) {
    (target.account_id.clone(), target.book_id.clone())
}
impl Sessions {
    /// A pending HTTP listener can keep an already-open session available during its countdown.
    /// Holding this marker neither opens a session nor subscribes to sound.
    pub(crate) fn reconnect(&self, target: &Target) -> Option<Arc<()>> {
        let key = (target.account_id.clone(), target.book_id.clone());
        lock(&self.active).get(&key).map(|s| s.reconnecting.clone())
    }
    /// A listener's session for a title: the one that is running, or a new one. What the
    /// caller's address asks of the title is done at once, so only a caller that is a listener
    /// comes here. A newcomer starts on trial.
    pub(crate) fn listen(&self, target: Target, request: Option<Request>, moving: bool) -> Result<Feed, Error> {
        let mut map = lock(&self.active);
        if let Some(s) = map.get(&key(&target)) {
            if let Some(request) = request {
                s.ask(request, moving)?;
            }
            if s.stopping() {
                return Err(Error::Cannot("The listening session is closing.".into()));
            }
            return Ok(s.feed());
        }
        if map.len() >= MOST {
            return Err(Error::Cannot("All direct streams are in use.".into()));
        }
        let (s, feed) = self.begin(target, request.map(|asked| (asked, moving)), true)?;
        map.insert(key(&s.target), s);
        Ok(feed)
    }
    /// Makes a session and starts it. It is nobody's until it is put among the active ones.
    fn begin(&self, target: Target, starting: Option<(Request, bool)>, kept: bool) -> Result<(Arc<Session>, Feed), Error> {
        // Each message holds 20 ms of native PCM (48 * 20 ms = 960 ms, under the 1 s in-memory ceiling, with headroom over FAST_START).
        let (sound, listener) = broadcast::channel(48);
        let writer = self.reports.turn(&key(&target));
        let s = Arc::new(Session {
            target,
            id: secret::branch_id().map_err(|_| invalid())?,
            sound,
            state: Mutex::new(Playhead { position: 0.0, duration: 0.0, speed: 1.0, paused: false, generation: 0, stop: false }),
            source: Default::default(),
            shared: Default::default(),
            reconnecting: Default::default(),
            queue: Default::default(),
            chapters: Default::default(),
            starting: Mutex::new(starting),
            changed: watch::channel(0).0,
            kept: AtomicBool::new(kept),
            writer,
        });
        let feed = Feed { samples: listener, shared: s.shared.clone() };
        let (sessions, running) = (self.clone(), s.clone());
        tokio::spawn(async move {
            let result = running.run().await;
            let key = key(&running.target);
            let mut active = lock(&sessions.active);
            lock(&running.state).stop = true;
            if active.get(&key).is_some_and(|live| Arc::ptr_eq(live, &running)) {
                active.remove(&key);
            }
            let mut failures = lock(&sessions.failures);
            if let Err(e) = result {
                failures.insert(key.0, e.to_string());
            } else {
                failures.remove(&key.0);
            }
        });
        Ok((s, feed))
    }
    pub fn status(&self, book: &str, account: &str) -> Option<(crate::trunk::RootState, crate::trunk::Sound, String)> {
        let sessions = lock(&self.active);
        let s = sessions.get(&(account.into(), book.into()))?;
        let (sound, codec) = lock(&s.source).clone()?;
        let state = if lock(&s.state).paused { crate::trunk::RootState::Paused } else { crate::trunk::RootState::Playing };
        Some((state, sound, codec))
    }
    pub fn view(&self) -> Value {
        Value::Array(lock(&self.active).values().map(|session| session.view()).collect())
    }
    /// Whether a listener's session for a title is running.
    pub(crate) fn playing(&self, account: &str, book: &str) -> bool {
        lock(&self.active).contains_key(&(account.to_owned(), book.to_owned()))
    }
    pub(crate) fn issue(&self, id: &str) -> Option<String> {
        lock(&self.failures).get(id).cloned()
    }
    pub(super) fn control(&self, id: &str, action: Action) -> Result<(), Error> {
        let map = lock(&self.active);
        map.values().find(|s| s.id == id).ok_or_else(|| Error::NotFound("That listening session has ended.".into()))?.apply(action)
    }
    pub(super) fn end_selection(&self, id: &str, item: &str) {
        for session in lock(&self.active).values().filter(|s| s.target.account_id == id && s.target.item == item) {
            let _ = session.apply(Action::Stop);
        }
    }
    pub fn end_account(&self, id: &str) {
        Book::forget_account(id);
        lock(&self.failures).remove(id);
        for s in lock(&self.active).values().filter(|s| s.target.account_id == id) {
            let _ = s.apply(Action::Stop);
        }
    }
}
impl Session {
    fn view(&self) -> Value {
        let p = *lock(&self.state);
        json!({"id":self.id,"book":self.target.book_id,"title":self.target.title,"account":self.target.account.label,
            "position":p.position,"duration":p.duration,"paused":p.paused,"speed":p.speed,"music":lock(&self.queue).as_ref().map(music::Queue::view),"chapters":*lock(&self.chapters)})
    }
    fn feed(&self) -> Feed {
        Feed { samples: self.sound.subscribe(), shared: self.shared.clone() }
    }
    fn stopping(&self) -> bool {
        lock(&self.state).stop
    }
    fn kept(&self) -> bool {
        self.kept.load(Ordering::Relaxed)
    }
    fn music(&self) -> bool {
        self.target.account.protocol == Protocol::Music
    }
    /// Does what an arriving speaker's address asks of the title.
    fn ask(&self, request: Request, moving: bool) -> Result<(), Error> {
        match request {
            Request::Seek(seek) => self.apply(Action::Navigate(seek)),
            Request::Chapter(number) => self.enter(number, moving),
        }
    }
    /// Plays from a chapter's start, unless the listener is inside it already: then the book
    /// carries on, a little way back for a speaker that moved here from another chapter.
    fn enter(&self, number: u32, moving: bool) -> Result<(), Error> {
        if self.music() {
            return Err(Error::Invalid("Unsupported music control.".into()));
        }
        let mut p = lock(&self.state);
        if p.duration == 0.0 {
            *lock(&self.starting) = Some((Request::Chapter(number), moving));
            return Ok(());
        }
        let Some(next) = arrival(number, p.position, &lock(&self.chapters), moving) else { return Ok(()) };
        p.position = next.min(p.duration);
        p.generation += 1;
        self.changed.send_replace(p.generation);
        Ok(())
    }
    fn apply(&self, action: Action) -> Result<(), Error> {
        if let Action::Enter(number) = action {
            return self.enter(number, false);
        }
        let mut p = lock(&self.state);
        if self.music() {
            return self.music_action(&mut p, action);
        }
        match action {
            Action::Navigate(seek) if p.duration == 0.0 => *lock(&self.starting) = Some((Request::Seek(seek), false)),
            Action::Navigate(seek) => p.position = destination(seek, *p, &lock(&self.chapters))?,
            Action::Stop => p.stop = true,
            Action::Play => p.paused = false,
            Action::Pause => p.paused = true,
            Action::Seek(n) if n.is_finite() => p.position = n.clamp(0.0, p.duration),
            Action::Relative(n) if n.is_finite() => p.position = (p.position + n).clamp(0.0, p.duration),
            Action::Speed(n) if (0.5..=2.0).contains(&n) => p.speed = n,
            _ => return Err(Error::Invalid("Unsupported playback setting.".into())),
        }
        p.generation += 1;
        self.changed.send_replace(p.generation);
        Ok(())
    }
    async fn run(&self) -> Result<(), Error> {
        let t = &self.target;
        let lib = Library::account(&t.account)?;
        if self.music() {
            return self.play_music(&lib).await;
        }
        // Two plain reads (or one if track layout is cached). Neither opens a session at the
        // library server, so a caller that leaves before staying changes nothing there.
        let (place, book) = if let Some(cached) = Book::cached(&t.account_id, &t.item) {
            (lib.place(&t.item).await?, cached)
        } else {
            let (place, item) = tokio::join!(lib.place(&t.item), lib.book(&t.item));
            let book = Book::read(&item?)?;
            book.remember(&t.account_id, &t.item);
            (place?, book)
        };
        let mut upstream = Upstream::new(&lib, t, place.map(|(at, _)| at), self.writer.clone());
        // A finished book starts again from the beginning, as the library server's own player does.
        let start = place.filter(|(_, finished)| !finished).map_or(0.0, |(at, _)| at);
        let outcome = self.play(book, &lib, start, &mut upstream).await;
        let position = {
            let mut p = lock(&self.state);
            p.stop = true;
            p.position
        };
        upstream.close(position, self.kept(), outcome.is_ok()).await?;
        outcome
    }
    async fn play(&self, book: Book, lib: &Library, start: f64, upstream: &mut Upstream) -> Result<(), Error> {
        let (duration, tracks) = (book.duration, book.tracks);
        {
            let mut p = lock(&self.state);
            p.duration = duration;
            p.position = start.clamp(0.0, duration);
        }
        *lock(&self.chapters) = book.chapters;
        let asked = lock(&self.starting).take();
        if let Some((request, moving)) = asked {
            self.ask(request, moving)?;
        }
        let input = Input::new(lib.clone(), tracks.iter().map(|t| t.content_url.clone()).collect()).await?;

        let mut changes = self.changed.subscribe();
        loop {
            let p = *lock(&self.state);
            if p.stop || p.position >= duration {
                break;
            }
            if self.sound.receiver_count() == 0 {
                if !self.wait_for_listener().await {
                    break;
                }
                continue;
            }
            if p.paused {
                let _ = self.sound.send(self.silence());
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let Some((i, t)) = tracks.iter().enumerate().find(|(_, t)| p.position < t.start_offset + t.duration - 0.00001) else { break };
            let url = format!("{}{i}", input.base);
            changes.borrow_and_update();
            let end = t.start_offset + t.duration;
            let reader = super::playback::decode(&url, p.position - t.start_offset, p.speed).await?;
            self.track(reader, (p, end), &mut changes, Some(upstream)).await?;
        }
        Ok(())
    }
    pub(super) fn silence(&self) -> Samples {
        let (rate, channels) = lock(&self.source).as_ref().map_or((44100, 2), |(s, _)| (s.rate, s.channels.clamp(1, 2) as u16));
        let len = (rate as usize / 50) * usize::from(channels) * 4;
        Samples { rate, channels, data: Bytes::from(vec![0u8; len]) }
    }
    /// Waits a moment for a speaker to come back. A session nobody stayed for ends with its
    /// caller: nothing is kept ready for a check that has left.
    async fn wait_for_listener(&self) -> bool {
        let until = tokio::time::Instant::now() + Duration::from_secs(3);
        while self.sound.receiver_count() == 0 {
            let waited = tokio::time::Instant::now() >= until && Arc::strong_count(&self.reconnecting) == 1;
            if !self.kept() || self.stopping() || waited {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        true
    }
    /// A file's decoder has stopped. For a book (`gave` is the seconds it gave) the place is
    /// kept or moved to the file's end (`after_decoder`); music moves on by its own count.
    fn stopped(&self, p: Playhead, end: f64, gave: Option<f64>) -> bool {
        let mut state = lock(&self.state);
        if state.generation != p.generation {
            return false;
        }
        if let Some(gave) = gave {
            let next = ends::after_decoder(state.position, end, gave);
            if next < end {
                tracing::warn!("a recording's file ended early; it is read again from where it stopped");
            }
            state.position = next;
        }
        true
    }
    async fn track(
        &self,
        mut reader: Reader,
        (p, end): (Playhead, f64),
        changes: &mut watch::Receiver<u64>,
        mut upstream: Option<&mut Upstream>,
    ) -> Result<bool, Error> {
        if p.generation != lock(&self.state).generation {
            return Ok(false);
        }
        *lock(&self.source) = Some((crate::trunk::Sound { rate: reader.rate, channels: reader.channels.into(), bits: reader.bits }, reader.codec.clone()));
        // Allow up to 600 ms (30 chunks) of initial decoded lead so clients fill their first read
        // buffer rapidly while staying strictly inside the 48-slot channel and the 1 s in-memory ceiling.
        const FAST_START: Duration = Duration::from_millis(600);
        let mut clock = tokio::time::Instant::now().checked_sub(FAST_START).unwrap_or_else(tokio::time::Instant::now);
        let frame = usize::from(reader.channels) * 4;
        let mut buffer = vec![0u8; (reader.rate as usize / 50) * frame];
        let mut gave = 0.0;
        loop {
            let got = tokio::select! {biased; _=changes.changed()=>break, result=reader.read(&mut buffer)=>result};
            if self.sound.receiver_count() == 0 {
                break;
            }
            // A decoder that fails after it gave sound has lost its file like one that stops.
            let got = match got {
                Err(_) if gave > 0.0 && upstream.is_some() => 0,
                other => other?,
            };
            if got == 0 {
                return Ok(self.stopped(p, end, upstream.is_some().then_some(gave)));
            }
            let seconds = (got / frame) as f64 / f64::from(reader.rate);
            gave += seconds;
            let now = tokio::time::Instant::now();
            if now.saturating_duration_since(clock) > FAST_START + Duration::from_millis(100) {
                clock = now;
            }
            let position = {
                let mut state = lock(&self.state);
                if state.generation != p.generation
                    || self.sound.send(Samples { data: Bytes::copy_from_slice(&buffer[..got]), rate: reader.rate, channels: reader.channels }).is_err()
                {
                    break;
                }
                state.position = (state.position + seconds * p.speed).min(end);
                state.position
            };
            clock += Duration::from_secs_f64(seconds);
            if clock > now {
                tokio::time::sleep_until(clock).await;
            }
            if let Some(upstream) = upstream.as_deref_mut() {
                upstream.heard(seconds, position, self.kept()).await?;
            }
        }
        Ok(false)
    }
}
fn destination(target: crate::browser::SeekTarget, p: Playhead, chapters: &[(String, f64)]) -> Result<f64, Error> {
    use crate::browser::SeekTarget::*;
    let index = chapters.partition_point(|(_, start)| *start <= p.position).saturating_sub(1);
    let at = |i: usize| chapters.get(i).map(|(_, n)| *n).ok_or_else(invalid);
    match target {
        Book(s) => Ok(f64::from(s).min(p.duration)),
        Relative(s) => Ok((p.position + f64::from(s)).clamp(0.0, p.duration)),
        Chapter { number, seconds } => {
            let i = number.checked_sub(1).ok_or_else(invalid)? as usize;
            let n = at(i)? + f64::from(seconds);
            if n >= at(i + 1).unwrap_or(p.duration) { Err(invalid()) } else { Ok(n) }
        }
        PreviousChapter if p.position - at(index)? > 15.0 => at(index),
        PreviousChapter => at(index.saturating_sub(1)),
        NextChapter => Ok(at(index + 1).unwrap_or(p.position)),
    }
}
