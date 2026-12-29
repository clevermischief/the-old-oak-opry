//! Copying a title's files: its original files, listed and passed on as they are.
//!
//! Opry does no work of its own on them: no cutting, joining or converting. That is the
//! calling program's part. A listing gives each original's type, exact size, length and start
//! on the title's timeline, and the title's chapters across them; a read passes one original
//! on unchanged, whole or one range of it, as the caller reads it, a block at a time. Opry
//! keeps none of it.
//!
//! The seam every source plugs into is the [`Timeline`]: a title's originals in playing order,
//! its chapter marks, and how the originals are read ([`Originals`]: files on the household's
//! library or music server, or files Opry holds for a while, such as a store's own download
//! of a bought book).

mod range;
mod server;
mod sources;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) use range::Range;
pub(crate) use sources::library_timeline;

use super::client::{Library, invalid};
use crate::lock;
use crate::trunk::Error;

/// How many files one app may be reading at once.
const READS_PER_APP: usize = 2;
/// How much of a held file is read at a time.
const BLOCK: usize = 64 * 1024;

/// One original file of a title, in playing order.
#[derive(Clone, Debug)]
pub(crate) struct Original {
    pub duration: f64,
    /// The type its server gave, or what its holder found it to be.
    pub content_type: String,
    /// Its exact size in bytes.
    pub size: u64,
    /// Changes whenever the file changes: its ETag.
    pub tag: u64,
}

/// Where a chapter or song starts on the title's timeline, and its name.
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub title: String,
    pub start: f64,
}

/// How a title's original files are read.
pub(crate) enum Originals {
    /// On the household's library or music server, as one account, through its download route.
    Server(Server),
    /// Files Opry holds for a while, such as a store's own download of a bought book, read
    /// where they are. Their holder deletes them once they have been read.
    #[allow(dead_code, reason = "the seam for a source that downloads; its first caller is separate work")]
    Held(Vec<PathBuf>),
}

/// Files on a server: one path or id for each original.
pub(crate) struct Server {
    lib: Library,
    paths: Vec<String>,
}

/// A title as a copy sees it. Any source that can say this much can be copied.
pub(crate) struct Timeline {
    pub files: Vec<Original>,
    /// Its chapters or songs, by where each starts. May be empty.
    pub marks: Vec<Mark>,
    pub originals: Originals,
}

impl Timeline {
    /// A title whose originals Opry holds as files: the seam for a source that downloads.
    #[allow(dead_code, reason = "the seam for a source that downloads; its first caller is separate work")]
    pub(crate) fn held(files: Vec<Original>, marks: Vec<Mark>, paths: Vec<PathBuf>) -> Self {
        Self { files, marks, originals: Originals::Held(paths) }
    }

    /// The listing the caller reads: the files in playing order and the chapters across them.
    pub(crate) fn view(&self) -> Value {
        let seconds = |n: f64| (n * 1000.0).round() / 1000.0;
        let mut at = 0.0;
        let files: Vec<Value> = (1..)
            .zip(&self.files)
            .map(|(number, file)| {
                let view = json!({
                    "id": file_id(number), "number": number, "content_type": file.content_type, "size_bytes": file.size,
                    "duration_seconds": seconds(file.duration), "start_seconds": seconds(at), "etag": etag(file),
                });
                at += file.duration;
                view
            })
            .collect();
        let length = at;
        let marks: Vec<&Mark> = self.marks.iter().filter(|mark| mark.start.is_finite() && mark.start < length).collect();
        let ends = marks.iter().skip(1).map(|mark| mark.start).chain([length]);
        let chapters: Vec<Value> = (1..)
            .zip(marks.iter().zip(ends))
            .map(|(number, (mark, end))| {
                json!({ "number": number, "title": mark.title, "start_seconds": seconds(mark.start), "duration_seconds": seconds((end - mark.start).max(0.0)) })
            })
            .collect();
        json!({ "files": files, "chapters": chapters })
    }

    /// Which file an id names, counted from 0.
    pub(crate) fn file(&self, id: &str) -> Option<usize> {
        let number: usize = id.strip_prefix('f')?.parse().ok()?;
        (number >= 1 && number <= self.files.len() && file_id(number) == id).then(|| number - 1)
    }
}

fn file_id(number: usize) -> String {
    format!("f{number}")
}

fn etag(file: &Original) -> String {
    format!("\"{:016x}\"", file.tag)
}

/// FNV-1a over several fields, each followed by a zero byte so fields cannot run together.
pub(crate) fn fnv(fields: &[&[u8]]) -> u64 {
    fields.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, field| {
        field.iter().chain([&0u8]).fold(hash, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3))
    })
}

/// Why a copy cannot be made, in the contract's terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// This title cannot be copied now, and why, in plain words.
    Unavailable(&'static str),
    /// The source cannot be read now.
    Away,
    /// No such file.
    NotFound,
    /// A range the file cannot meet; its size.
    Range(u64),
}

/// One original's bytes, as they are read.
pub(crate) struct Sent {
    pub content_type: String,
    pub etag: String,
    pub size: u64,
    /// The bytes sent, when only part of the file is.
    pub range: Option<(u64, u64)>,
    pub body: Body,
}

/// How many measured sizes are kept, for every title together.
const MOST_SIZES: usize = 4096;

/// Each app's places for reading files, and the sizes Opry measured at the servers.
#[derive(Clone, Default)]
pub(crate) struct Copies(Arc<Inner>);

#[derive(Default)]
struct Inner {
    places: Mutex<BTreeMap<String, Arc<Semaphore>>>,
    /// A file's size as its server sends it, by the tag of what the server lists. A server's
    /// listed size can be out of date (a file changed after its last scan); the bytes win.
    sizes: Mutex<BTreeMap<u64, u64>>,
}

impl Copies {
    /// Makes each file's size the one its server or its holder actually gives, asking a server
    /// once per file (one byte of it) and remembering the answer. A file whose size differs
    /// from what was listed gets a tag of its own, so its ETag changes with it.
    pub(crate) async fn measure(&self, timeline: &mut Timeline) {
        for index in 0..timeline.files.len() {
            let listed = timeline.files[index].clone();
            let known = lock(&self.0.sizes).get(&listed.tag).copied();
            let size = match (known, &timeline.originals) {
                (Some(size), _) => Some(size),
                (None, Originals::Server(server)) => server::measure(server, index).await,
                (None, Originals::Held(paths)) => match paths.get(index) {
                    Some(path) => tokio::fs::metadata(path).await.ok().map(|meta| meta.len()),
                    None => None,
                },
            };
            let Some(size) = size else { continue };
            if known.is_none() {
                let mut sizes = lock(&self.0.sizes);
                if sizes.len() >= MOST_SIZES {
                    sizes.clear();
                }
                sizes.insert(listed.tag, size);
            }
            if size != listed.size {
                let file = &mut timeline.files[index];
                (file.size, file.tag) = (size, fnv(&[&listed.tag.to_le_bytes(), &size.to_le_bytes()]));
            }
        }
    }

    /// One original, whole or the range asked for. The app holds one of its places until it
    /// has been read.
    pub(crate) async fn read(&self, app: &str, timeline: &Timeline, index: usize, asked: Option<Range>) -> Result<Sent, Refusal> {
        let file = timeline.files.get(index).ok_or(Refusal::NotFound)?;
        let range = asked.map(|range| range.within(file.size).ok_or(Refusal::Range(file.size))).transpose()?;
        let places = lock(&self.0.places).entry(app.to_owned()).or_insert_with(|| Arc::new(Semaphore::new(READS_PER_APP))).clone();
        let place = places.acquire_owned().await.map_err(|_| Refusal::Away)?;
        let body = match &timeline.originals {
            Originals::Server(server) => server::read(server, index, file.size, range, place).await,
            Originals::Held(paths) => from_file(paths.get(index).ok_or(Refusal::NotFound)?, range, file.size, place).await,
        }
        .map_err(|_| Refusal::Away)?;
        Ok(Sent { content_type: file.content_type.clone(), etag: etag(file), size: file.size, range, body })
    }
}

/// The bytes from `from` to `to`, inclusive, of a stream that starts at byte `at` of the file.
fn trimmed<S>(body: S, at: u64, (from, to): (u64, u64)) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>>
where
    S: futures_util::Stream<Item = Result<Bytes, std::io::Error>>,
{
    body.scan(at, move |next, block| {
        let block = match block {
            Ok(block) => block,
            Err(e) => return std::future::ready(Some(Some(Err(e)))),
        };
        let start = *next;
        *next += block.len() as u64;
        if start > to {
            return std::future::ready(None);
        }
        let skip = from.saturating_sub(start).min(block.len() as u64) as usize;
        let keep = (to + 1).saturating_sub(start).min(block.len() as u64) as usize;
        std::future::ready(Some((skip < keep).then(|| Ok(block.slice(skip..keep)))))
    })
    .filter_map(std::future::ready)
}

/// One original Opry holds, from where the range starts.
async fn from_file(path: &std::path::Path, range: Option<(u64, u64)>, size: u64, place: OwnedSemaphorePermit) -> Result<Body, Error> {
    let mut file = tokio::fs::File::open(path).await.map_err(|_| invalid())?;
    if file.metadata().await.map_err(|_| invalid())?.len() != size {
        return Err(invalid());
    }
    let (from, to) = range.unwrap_or((0, size.saturating_sub(1)));
    file.seek(std::io::SeekFrom::Start(from)).await.map_err(|_| invalid())?;
    let left = if size == 0 { 0 } else { (to + 1).saturating_sub(from) };
    let body = stream::unfold((file, left, place), |(mut file, left, place)| async move {
        if left == 0 {
            return None;
        }
        let mut block = vec![0u8; BLOCK.min(usize::try_from(left).unwrap_or(BLOCK))];
        match file.read(&mut block).await {
            Ok(0) => Some((Err(std::io::Error::other("the file ended early")), (file, 0, place))),
            Ok(n) => {
                block.truncate(n);
                Some((Ok(Bytes::from(block)), (file, left - n as u64, place)))
            }
            Err(e) => Some((Err(e), (file, 0, place))),
        }
    });
    Ok(Body::from_stream(body))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
