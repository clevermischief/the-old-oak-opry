//! Read one page of a shop's library, whose rows play through a button with no address. A row is known by
//! its links to the edition's own page, and its button says whether the edition can be heard at all.
use super::{
    catalog::{names, nodes},
    music::uri,
    paged_library::page_number,
    reader::{Obj, Reader},
};
use crate::{browser::cdp::invalid, integrations::SavedBooks};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

/// How far above a title its row can be.
const CLIMB: usize = 14;

#[derive(Default)]
pub(super) struct Shelf {
    /// Each edition that can be heard, with its row and its title.
    pub rows: BTreeMap<String, (Obj, String)>,
    /// Editions the shop no longer plays. They are listed, and there is nothing to keep.
    pub unavailable: usize,
    pub unread: usize,
    pub next: Option<u16>,
}

enum Row {
    Plays(Obj),
    Unavailable,
}

/// The rows of one page: all of them, or only the editions that are wanted.
pub(super) async fn read(reader: &Reader, setup: &SavedBooks, doc: &Obj, (number, wanted): (u16, Option<&[&str]>)) -> io::Result<Shelf> {
    let forward = &setup.paged.as_ref().ok_or_else(invalid)?.next_page;
    let (mut shelf, mut on, mut furthest) = (Shelf::default(), None, 0);
    let (mut listed, mut silent) = (BTreeSet::new(), BTreeSet::new());
    for link in nodes(reader, doc, &[88]).await? {
        let (Ok(name), Ok(href)) = (reader.name(&link).await, uri(reader, &link).await) else { continue };
        match page_number(setup, &href) {
            Some(at) if name.trim().eq_ignore_ascii_case(forward) => on = Some(at),
            Some(at) if name.trim().parse::<u16>() == Ok(at) => furthest = furthest.max(at),
            _ => {}
        }
        let Some(item) = setup.detail_item(&href).filter(|item| wanted.is_none_or(|wanted| wanted.contains(item))) else { continue };
        listed.insert(item.to_owned());
        // The cover links to the same page. Its name is the picture's, and only the other link is the title.
        if shelf.rows.contains_key(item) || silent.contains(item) || !nodes(reader, &link, &[27]).await?.is_empty() {
            continue;
        }
        match row(reader, setup, (&link, item), doc).await {
            Ok(Row::Plays(container)) if readable(&name) => {
                shelf.rows.insert(item.to_owned(), (container, name.trim().to_owned()));
            }
            Ok(Row::Unavailable) => {
                silent.insert(item.to_owned());
            }
            _ => {}
        }
    }
    shelf.unavailable = silent.len();
    shelf.unread = listed.len() - shelf.rows.len() - silent.len();
    shelf.next = onward(number, on, furthest);
    Ok(shelf)
}

/// The last page keeps a link forward that leads back to itself. A real next page also has its number on the page.
fn onward(number: u16, on: Option<u16>, furthest: u16) -> Option<u16> {
    let next = number.checked_add(1)?;
    (furthest >= next && on.is_none_or(|to| to == next)).then_some(next)
}

fn readable(title: &str) -> bool {
    !title.trim().is_empty() && title.len() <= 512 && !title.chars().any(char::is_control)
}

/// Each byline on the shelf is a list item. Only its linked people belong
/// to that label. Other links on the row include the book and its series.
pub(super) async fn bylines(reader: &Reader, row: &Obj, setup: &SavedBooks) -> io::Result<(Vec<String>, Vec<String>)> {
    let labels = setup.shop().ok_or_else(invalid)?;
    let (mut authors, mut narrators) = (Vec::new(), Vec::new());
    for line in nodes(reader, row, &[32]).await? {
        let Some(first) = names(reader, &line, &[116]).await?.into_iter().next() else { continue };
        let label = first.trim().trim_end_matches(':').trim();
        let people = if label.eq_ignore_ascii_case(&labels.authors) {
            &mut authors
        } else if label.eq_ignore_ascii_case(&labels.narrators) {
            &mut narrators
        } else {
            continue;
        };
        for name in names(reader, &line, &[88]).await? {
            let person = name.trim().to_owned();
            if readable(&person) && people.len() < 32 && !people.contains(&person) {
                people.push(person);
            }
        }
    }
    Ok((authors, narrators))
}

/// The smallest part of the page that holds this title, its button and its cover, and no other edition.
async fn row(reader: &Reader, setup: &SavedBooks, (link, item): (&Obj, &str), doc: &Obj) -> io::Result<Row> {
    let mut part = reader.parent(link).await?;
    for _ in 0..CLIMB {
        if &part == doc {
            break;
        }
        if let Some(plays) = button(reader, setup, &part).await? {
            if !alone(reader, setup, (&part, item)).await? {
                break;
            }
            return Ok(if plays { Row::Plays(with_cover(reader, setup, (part, item), doc).await?) } else { Row::Unavailable });
        }
        part = reader.parent(&part).await?;
    }
    Err(invalid())
}

/// A row can place its cover in a sibling column beside the title and actions. Climb only while the
/// container still belongs to this single edition, stopping as soon as its cover link is inside.
async fn with_cover(reader: &Reader, setup: &SavedBooks, (part, item): (Obj, &str), doc: &Obj) -> io::Result<Obj> {
    if has_cover(reader, setup, &part, item).await? {
        return Ok(part);
    }
    let mut cur = part.clone();
    for _ in 0..CLIMB {
        let next = reader.parent(&cur).await?;
        if &next == doc || !alone(reader, setup, (&next, item)).await? {
            break;
        }
        if has_cover(reader, setup, &next, item).await? {
            return Ok(next);
        }
        cur = next;
    }
    Ok(part)
}

async fn has_cover(reader: &Reader, setup: &SavedBooks, part: &Obj, item: &str) -> io::Result<bool> {
    for link in nodes(reader, part, &[88]).await? {
        let Ok(href) = uri(reader, &link).await else { continue };
        if setup.detail_item(&href) == Some(item) && !nodes(reader, &link, &[27]).await?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the button in this part of the page plays. Nothing: there is no such button in it.
async fn button(reader: &Reader, setup: &SavedBooks, part: &Obj) -> io::Result<Option<bool>> {
    let (labels, shop) = (setup.paged.as_ref().ok_or_else(invalid)?, setup.shop().ok_or_else(invalid)?);
    for button in reader.matching(part, &[], &[43], 24).await? {
        let name = reader.name(&button).await?;
        if name.trim() == labels.play_link {
            return Ok(Some(true));
        }
        if name.trim() == shop.unavailable {
            return Ok(Some(false));
        }
    }
    Ok(None)
}

async fn alone(reader: &Reader, setup: &SavedBooks, (part, item): (&Obj, &str)) -> io::Result<bool> {
    for other in nodes(reader, part, &[88]).await? {
        let href = uri(reader, &other).await.unwrap_or_default();
        if setup.detail_item(&href).is_some_and(|found| found != item) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{onward, readable};

    #[test]
    fn the_last_pages_link_forward_leads_nowhere() {
        assert_eq!(onward(1, Some(2), 13), Some(2));
        assert_eq!(onward(12, Some(13), 13), Some(13));
        assert_eq!(onward(13, Some(14), 12), None, "the shop shows the last page again there");
        assert_eq!(onward(1, None, 0), None);
        assert_eq!(onward(1, None, 13), Some(2), "a numbered link suffices when the arrow has no name");
    }

    #[test]
    fn a_title_that_cannot_be_kept_is_not_read() {
        assert!(readable("Amber: A Tale of the River"));
        assert!(!readable("  ") && !readable("a\nb") && !readable(&"a".repeat(513)));
    }
}
