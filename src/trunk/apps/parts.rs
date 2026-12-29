//! One address for each chapter of a book on the household's library server: the contract's
//! `per_part` layout. A chapter's address is the book's own, plain or a listener's, with
//! `/chapter-<n>.mp3` after it. It starts that chapter, or carries on when the listener is
//! inside it already, so a player moved on to the next chapter at a chapter's end hears no
//! break. Opry plays on through a chapter's end; moving the player on is the caller's part.

use serde::Serialize;

use super::Grant;
use super::catalog::{Refused, Stream};
use crate::store::direct::Recording;
use crate::trunk::{Error, Trunk};

/// The layout name the contract gives one address for each part.
pub const PER_PART: &str = "per_part";

/// Which part an address stands for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PartName {
    pub number: usize,
    pub title: String,
}

impl Trunk {
    /// One address for each chapter, in playing order, under the title's plain address or, with
    /// a listener, that listener's own. `chapters` are the library server's titles; they are kept
    /// with the book so `GET /streams` can list these addresses again.
    pub fn catalog_part_addresses(&self, grant: &Grant, id: &str, listener: Option<&str>, chapters: &[String]) -> Result<Vec<Stream>, Refused> {
        let whole = self.catalog_address(grant, id, listener)?;
        self.direct_change(|lib| {
            let book = lib.books.get_mut(id).ok_or_else(|| Error::NotFound("Unknown recording.".into()))?;
            let parts = book.parts.get_or_insert_with(Default::default);
            parts.titles = chapters.to_vec();
            match &whole.listener {
                Some(who) => {
                    parts.listeners.insert(who.id.clone());
                }
                None => parts.plain = true,
            }
            Ok(())
        })
        .map_err(|_| Refused::Unavailable)?;
        Ok(each(&whole, chapters))
    }
}

/// The chapter addresses already given out under `whole`, one of `book`'s addresses.
pub(super) fn given(book: &Recording, whole: &Stream) -> Vec<Stream> {
    let Some(parts) = &book.parts else { return Vec::new() };
    let asked = match &whole.listener {
        Some(who) => parts.listeners.contains(&who.id),
        None => parts.plain,
    };
    if asked { each(whole, &parts.titles) } else { Vec::new() }
}

/// The id of the address for one part of a title, under the id of the address for all of it.
pub(super) fn part_id(whole: &str, number: usize) -> String {
    format!("{whole}.part-{number}")
}

fn each(whole: &Stream, titles: &[String]) -> Vec<Stream> {
    (1..)
        .zip(titles)
        .map(|(number, title)| Stream {
            id: part_id(&whole.id, number),
            url: format!("{}/chapter-{number}.mp3", whole.url),
            part: Some(PartName { number, title: title.clone() }),
            ..whole.clone()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_chapter_has_its_own_address_and_id_under_the_whole_book() {
        let whole = Stream {
            id: "d1.a1".into(),
            item: "d1".into(),
            url: "https://audio.test/s/k3P9xQ2a".into(),
            content_type: "audio/mpeg",
            title: "Amber".into(),
            listener: None,
            part: None,
        };
        let streams = each(&whole, &["One".into(), "Two".into()]);
        let seen: Vec<_> = streams.iter().map(|s| (s.id.as_str(), s.url.as_str(), s.part.as_ref().map(|p| (p.number, p.title.as_str())))).collect();
        assert_eq!(
            seen,
            [
                ("d1.a1.part-1", "https://audio.test/s/k3P9xQ2a/chapter-1.mp3", Some((1, "One"))),
                ("d1.a1.part-2", "https://audio.test/s/k3P9xQ2a/chapter-2.mp3", Some((2, "Two")))
            ]
        );
    }
}
