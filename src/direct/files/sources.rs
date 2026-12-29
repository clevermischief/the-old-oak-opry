//! A title on the household's library or music server, as a copy's [`Timeline`]: its files
//! from a plain read (which opens no session there), read as an account the server lets
//! download. The server's own rule is asked again each time, not only at the last sync.

use serde_json::Value;

use super::{Mark, Original, Originals, Refusal, Server, Timeline, fnv};
use crate::direct::client::Library;
use crate::store::direct::{Account, Protocol};
use crate::trunk::Trunk;

const NO_FLAG: &str = "This source's audio may not be copied.";
const BOOKS_REFUSE: &str = "This account may not download from the library server.";
const MUSIC_REFUSE: &str = "This account may not download from the music server.";
const UNSAID: &str = "The server did not say how long or how big each file is.";

/// A library or music server's title, read as `listener` when one is named, or else as the
/// first account holding it that may download.
pub(crate) async fn library_timeline(t: &Trunk, id: &str, listener: Option<&str>) -> Result<Timeline, Refusal> {
    let (book, holders) = t.direct_holders(id).ok_or(Refusal::NotFound)?;
    if !book.protocol.integration().files() {
        return Err(Refusal::Unavailable(NO_FLAG));
    }
    let refused = if book.protocol == Protocol::Music { MUSIC_REFUSE } else { BOOKS_REFUSE };
    let wanted: Vec<(String, Account)> = holders.into_iter().filter(|(who, _)| listener.is_none_or(|l| l == who)).collect();
    let (who, account) = wanted.into_iter().find(|(_, account)| account.downloads).ok_or(Refusal::Unavailable(refused))?;
    let lib = Library::account(&account).map_err(|_| Refusal::Away)?;
    if !lib.may_download().await.map_err(|_| Refusal::Away)? {
        // The server has withdrawn it since the last sync: say so in Opry too.
        let _ = t.direct_downloads(&who, &account, false);
        return Err(Refusal::Unavailable(refused));
    }
    match book.protocol {
        Protocol::Books => book_timeline(lib, &book.item).await,
        Protocol::Music => music_timeline(lib, &book.item).await,
    }
}

async fn book_timeline(lib: Library, item: &str) -> Result<Timeline, Refusal> {
    let data = lib.book(item).await.map_err(|_| Refusal::Away)?;
    let (files, paths, marks) = read_book(&data).ok_or(Refusal::Unavailable(UNSAID))?;
    Ok(Timeline { files, marks, originals: Originals::Server(Server { lib, paths }) })
}

type Book = (Vec<Original>, Vec<String>, Vec<Mark>);

/// A book's files in playing order, each with its path, and its chapters.
fn read_book(item: &Value) -> Option<Book> {
    let media = &item["media"];
    let mut tracks: Vec<&Value> = media["tracks"].as_array()?.iter().collect();
    tracks.sort_by(|a, b| a["startOffset"].as_f64().partial_cmp(&b["startOffset"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
    let (mut files, mut paths) = (Vec::new(), Vec::new());
    for track in tracks {
        let duration = track["duration"].as_f64().filter(|n| n.is_finite() && *n > 0.0)?;
        let path = track["contentUrl"].as_str().filter(|path| path.starts_with('/') && !path.contains(['?', '#']))?;
        let content_type = track["mimeType"].as_str().filter(|kind| !kind.is_empty()).unwrap_or("application/octet-stream").to_owned();
        let size = track["metadata"]["size"].as_u64()?;
        let tag = fnv(&[path.as_bytes(), size.to_string().as_bytes(), track["metadata"]["mtimeMs"].to_string().as_bytes()]);
        files.push(Original { duration, content_type, size, tag });
        paths.push(path.to_owned());
    }
    let marks: Vec<Mark> = media["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some(Mark { title: c["title"].as_str()?.to_owned(), start: c["start"].as_f64()? }))
        .collect();
    (!files.is_empty()).then_some((files, paths, marks))
}

async fn music_timeline(lib: Library, item: &str) -> Result<Timeline, Refusal> {
    let selection = lib.selection(item).await.map_err(|_| Refusal::Away)?;
    let (mut files, mut paths, mut marks) = (Vec::new(), Vec::new(), Vec::new());
    let mut at = 0.0;
    for song in selection.songs {
        let duration = f64::from(song.seconds.filter(|n| *n > 0).ok_or(Refusal::Unavailable(UNSAID))?);
        let size = song.size.ok_or(Refusal::Unavailable(UNSAID))?;
        let tag = fnv(&[song.id.as_bytes(), size.to_string().as_bytes(), duration.to_string().as_bytes()]);
        marks.push(Mark { title: song.title, start: at });
        at += duration;
        let content_type = song.content_type.filter(|kind| !kind.is_empty()).unwrap_or_else(|| "application/octet-stream".into());
        files.push(Original { duration, content_type, size, tag });
        paths.push(song.id);
    }
    if files.is_empty() {
        return Err(Refusal::Unavailable(UNSAID));
    }
    Ok(Timeline { files, marks, originals: Originals::Server(Server { lib, paths }) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_book_s_files_are_read_in_playing_order_each_with_a_tag_of_what_it_is() {
        let item = json!({"media": {"duration": 40, "chapters": [{"title": "One", "start": 0}, {"title": "Two", "start": 25}],
            "tracks": [{"startOffset": 20, "duration": 20, "contentUrl": "/api/items/i/file/2", "mimeType": "audio/mpeg", "metadata": {"size": 3200, "mtimeMs": 5}},
                       {"startOffset": 0, "duration": 20, "contentUrl": "/api/items/i/file/1", "mimeType": "audio/mpeg", "metadata": {"size": 3100, "mtimeMs": 5}}]}});
        let (files, paths, marks) = read_book(&item).unwrap();
        assert_eq!(paths, ["/api/items/i/file/1", "/api/items/i/file/2"]);
        assert_eq!((files[0].size, marks.len()), (3100, 2));
        let mut changed = item.clone();
        changed["media"]["tracks"][1]["metadata"]["mtimeMs"] = json!(6);
        assert_ne!(read_book(&changed).unwrap().0[0].tag, files[0].tag, "a changed file changes its tag");
        assert_eq!(read_book(&changed).unwrap().0[1].tag, files[1].tag, "and only its own");
        changed["media"]["tracks"][0]["contentUrl"] = json!("https://elsewhere.example/file");
        assert!(read_book(&changed).is_none(), "a file is read only on the server itself");
    }
}
