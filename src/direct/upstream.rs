//! What a book's listening session keeps at the library server. Nothing, until a
//! listener has stayed: a book's files, chapters and bookmark come from plain reads, which open
//! no session there. Once a listener has stayed Opry opens one and saves progress through it.
use super::client::{Library, failure, invalid, part};
use super::media::Track;
use super::progress::Progress;
use super::session::Target;
use crate::trunk::Error;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const BOOK_CACHE_TTL: Duration = Duration::from_secs(300);
const BOOK_CACHE_MAX: usize = 64;

type BookCache = HashMap<(String, String), (Book, Instant)>;

fn book_cache() -> &'static Mutex<BookCache> {
    static CACHE: OnceLock<Mutex<BookCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A book as the library server describes it to a plain read.
#[derive(Clone)]
pub(super) struct Book {
    pub duration: f64,
    pub tracks: Vec<Track>,
    pub chapters: Vec<(String, f64)>,
}

impl Book {
    pub fn cached(account_id: &str, item: &str) -> Option<Self> {
        let cache = book_cache();
        let guard = crate::lock(cache);
        let (book, at) = guard.get(&(account_id.to_owned(), item.to_owned()))?;
        (at.elapsed() < BOOK_CACHE_TTL).then(|| book.clone())
    }

    pub fn remember(&self, account_id: &str, item: &str) {
        let cache = book_cache();
        let mut guard = crate::lock(cache);
        if guard.len() >= BOOK_CACHE_MAX {
            guard.retain(|_, (_, at)| at.elapsed() < BOOK_CACHE_TTL);
            if guard.len() >= BOOK_CACHE_MAX {
                guard.clear();
            }
        }
        guard.insert((account_id.to_owned(), item.to_owned()), (self.clone(), Instant::now()));
    }

    pub fn forget_account(account_id: &str) {
        crate::lock(book_cache()).retain(|(acct, _), _| acct != account_id);
    }
    pub fn read(item: &Value) -> Result<Self, Error> {
        let media = &item["media"];
        let duration = media["duration"].as_f64().filter(|n| *n > 0.0).ok_or_else(invalid)?;
        let tracks: Vec<Track> = serde_json::from_value(media["tracks"].clone()).map_err(|_| invalid())?;
        if tracks.is_empty() || tracks.iter().any(|t| !t.duration.is_finite() || t.duration <= 0.0) {
            return Err(invalid());
        }
        let titled = |c: &Value| Some((c["title"].as_str()?.to_owned(), c["start"].as_f64()?));
        Ok(Self { duration, tracks, chapters: media["chapters"].as_array().into_iter().flatten().filter_map(titled).collect() })
    }
}

pub(super) struct Upstream {
    lib: Library,
    item: String,
    device: String,
    expected: Option<f64>,
    opening: Option<JoinHandle<Result<Value, Error>>>,
    progress: Option<Progress>,
    listened: f64,
    writer: super::listening::Turn,
}
impl Upstream {
    /// `writer` is the turn its progress writes take with listening reports.
    pub fn new(lib: &Library, target: &Target, expected: Option<f64>, writer: super::listening::Turn) -> Self {
        let device = format!("opry-{}-{}", target.account_id, target.book_id);
        Self { lib: lib.clone(), item: target.item.clone(), device, expected, opening: None, progress: None, listened: 0.0, writer }
    }
    /// Counts sound as it is sent. Once a listener has stayed (`kept`), it opens the session
    /// at the library server beside the sound, never holding it up, and saves progress there.
    pub async fn heard(&mut self, seconds: f64, position: f64, kept: bool) -> Result<(), Error> {
        self.listened += seconds;
        if !kept || (self.progress.is_none() && !self.open().await?) {
            return Ok(());
        }
        if let Some(progress) = &mut self.progress {
            progress.listened += std::mem::take(&mut self.listened);
            progress.update(position).await?;
        }
        Ok(())
    }
    /// Starts the call that opens the session, or takes its answer. True once it is open.
    async fn open(&mut self) -> Result<bool, Error> {
        match self.opening.take() {
            None => {
                let (lib, item, device) = (self.lib.clone(), self.item.clone(), self.device.clone());
                self.opening = Some(tokio::spawn(async move { lib.open(&item, &device).await }));
                Ok(false)
            }
            Some(call) if !call.is_finished() => {
                self.opening = Some(call);
                Ok(false)
            }
            Some(call) => {
                let opened = call.await.map_err(|_| failure())??;
                self.opened(&opened).await?;
                Ok(true)
            }
        }
    }
    async fn opened(&mut self, opened: &Value) -> Result<(), Error> {
        let path = format!("api/session/{}", part(opened["id"].as_str().ok_or_else(invalid)?)?);
        let transcoded = (opened["playMethod"] == 2).then(|| Error::Cannot("The library server offered only a transcoded stream for this recording.".into()));
        let made = Progress::new(&self.lib, path.clone(), &self.item, self.expected, opened).map(|progress| progress.taking_turns(self.writer.clone()));
        match (transcoded, made) {
            (None, Ok(progress)) => {
                self.progress = Some(progress);
                Ok(())
            }
            (refusal, made) => {
                self.lib.call(&format!("{path}/close"), Some(&json!({}))).await?;
                Err(refusal.or(made.err()).unwrap_or_else(invalid))
            }
        }
    }
    /// Ends it. A session no listener stayed for was never opened, and leaves nothing at the
    /// library server. One a listener stayed for is opened even now, so their place is kept.
    pub async fn close(mut self, position: f64, kept: bool, success: bool) -> Result<(), Error> {
        if self.progress.is_none() {
            let opened = match self.opening.take() {
                Some(call) => Some(call.await.map_err(|_| failure())??),
                None if kept && success => Some(self.lib.open(&self.item, &self.device).await?),
                None => None,
            };
            if let Some(opened) = opened {
                self.opened(&opened).await?;
            }
        }
        let Some(mut progress) = self.progress.take() else { return Ok(()) };
        progress.listened += self.listened;
        progress.close(position, success).await
    }
}

#[cfg(test)]
mod tests {
    use super::Book;
    use serde_json::json;

    #[test]
    fn a_plain_read_of_a_book_gives_its_files_chapters_and_length() {
        let item = json!({"media": {"duration": 40, "chapters": [{"title": "One", "start": 0}, {"title": "Two", "start": 20.5}, {"start": 30}],
            "tracks": [{"index": 1, "startOffset": 0, "duration": 20, "contentUrl": "/api/items/i/file/1", "mimeType": "audio/mpeg"},
                       {"index": 2, "startOffset": 20, "duration": 20, "contentUrl": "/api/items/i/file/2"}]}});
        let book = Book::read(&item).unwrap();
        assert_eq!((book.duration, book.tracks.len(), book.tracks[1].start_offset), (40.0, 2, 20.0));
        assert_eq!(book.tracks[1].content_url, "/api/items/i/file/2");
        assert_eq!(book.chapters, [("One".to_owned(), 0.0), ("Two".to_owned(), 20.5)], "a chapter with no title is left out");
        for broken in [json!({"media": {"duration": 40, "tracks": []}}), json!({"media": {"tracks": [{"startOffset": 0, "duration": 2, "contentUrl": "/f"}]}})]
        {
            assert!(Book::read(&broken).is_err(), "{broken}");
        }
    }
}
