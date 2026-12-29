//! Import saved items as one inventory update and preserve their issued addresses.
use super::{Branch, Error, Trunk, collection, library};
use crate::{
    lock,
    stamp::Stamp,
    store::{BookDetails, CoverSource, Edition, Music, SavedItem},
};
use std::collections::HashMap;

impl Trunk {
    pub(crate) fn add_saved_book(&self, root_id: &str, integration: &str, (item, title): (&str, &str), token: u64) -> Result<String, Error> {
        self.save_inventory(root_id, integration, (&[SavedItem { item: item.into(), title: title.into(), ..Default::default() }], false), token)?
            .pop()
            .map(|(id, _)| id)
            .ok_or_else(|| Error::Internal("The saved item could not be recorded.".into()))
    }

    pub(crate) fn save_inventory(
        &self,
        root_id: &str,
        integration: &str,
        (rows, full): (&[SavedItem], bool),
        token: u64,
    ) -> Result<Vec<(String, bool)>, Error> {
        let mut state = lock(&self.inner.state);
        unbroken(&state, token)?;
        let setup = crate::integrations::find(integration)
            .and_then(|built| built.books())
            .filter(|_| state.has_book_integration(root_id, integration))
            .ok_or_else(|| Error::NotFound("Set up the integration first.".into()))?;
        let site = setup.origin();
        let mut known: HashMap<_, _> = state
            .branches
            .values()
            .filter(|branch| branch.def.root_id == root_id)
            .filter_map(|branch| {
                let edition = branch.def.book.as_ref()?.editions.iter().find(|edition| edition.site == site)?;
                Some((edition.item.clone(), branch.def.id.clone()))
            })
            .collect();
        let mut result = Vec::with_capacity(rows.len());
        let mut fresh: Vec<Branch> = Vec::new();
        for SavedItem { item, title, cover, authors, narrators, added_at, .. } in rows {
            if setup.saved_address(item).is_none() || title.trim().is_empty() || title.len() > 512 || title.chars().any(char::is_control) {
                return Err(Error::Invalid("The saved item could not be identified.".into()));
            }
            if let Some(id) = known.get(item) {
                result.push((id.clone(), false));
                continue;
            }
            let cover = verified_cover(cover);
            let cover_source = cover.as_ref().map(|_| CoverSource::Library);
            let edition = Edition {
                files_page: None,
                no_files: None,
                music: item.contains(':').then(Music::default),
                page_check: None,
                chapters: Vec::new(),
                site: site.into(),
                item: item.clone(),
                last_copy: None,
                details: BookDetails {
                    cover,
                    cover_source,
                    authors: authors.clone(),
                    narrators: narrators.clone(),
                    added_at: *added_at,
                    ..BookDetails::default()
                },
            };
            let branch = collection::new_book(&state, root_id, title, edition, self.inner.clock.wall())?;
            if fresh.iter().any(|other| other.def.id == branch.def.id || other.def.key.matches(branch.def.key.reveal())) {
                return Err(Error::Cannot("Address collision. Sync again.".into()));
            }
            let id = branch.def.id.clone();
            known.insert(item.clone(), id.clone());
            result.push((id, true));
            fresh.push(branch);
        }
        let changed = refresh(&mut state, &known, (rows, full), site);
        let ids = state.add_books(fresh);
        self.keep(&mut state, ids, changed, site)?;
        Ok(result)
    }

    /// Save what a listing changed, or put everything back as it was.
    fn keep(&self, state: &mut super::State, ids: Vec<String>, changed: Vec<Change>, site: &str) -> Result<(), Error> {
        if ids.is_empty() && changed.is_empty() {
            return Ok(());
        }
        if let Err(error) = self.inner.save(state) {
            state.undo_books(ids);
            for (id, item, listed) in changed {
                if let Some(edition) = saved_edition(state, &id, site, &item) {
                    listed.put(edition);
                }
            }
            return Err(error);
        }
        self.inner.notify();
        Ok(())
    }

    /// What a library in pages has yet to say about each of its titles: the edition, and whether its
    /// cover and its files are wanted. Read once and kept, so that a large library is quick to sync again.
    pub(crate) fn shelf_gaps(&self, root_id: &str, site: &str) -> Vec<Gap> {
        gaps(&lock(&self.inner.state), root_id, site, self.inner.clock.wall())
    }

    /// Keep the covers and the file offers read from one page.
    pub(crate) fn save_shelf_rows(&self, root_id: &str, site: &str, (page, rows): (u16, &[ShelfRow]), token: u64) -> Result<(), Error> {
        let mut state = lock(&self.inner.state);
        unbroken(&state, token)?;
        let changed = fill(&mut state, (root_id, site), (page, rows), self.inner.clock.wall());
        self.keep(&mut state, Vec::new(), changed, site)
    }
}

fn gaps(state: &super::State, root_id: &str, site: &str, now: Stamp) -> Vec<Gap> {
    let books = state.branches.values().filter(|branch| branch.def.root_id == root_id).filter_map(|branch| branch.def.book.as_ref());
    books
        .flat_map(|book| book.editions.iter().filter(|edition| edition.site == site))
        .map(|edition| Gap {
            item: edition.item.clone(),
            cover: edition.details.cover_source.is_none() || edition.details.cover.is_none(),
            files: edition.files_page.is_none() && edition.no_files.is_none_or(|when| when.0 < now.0 - FILES_AGAIN),
        })
        .filter(|gap| gap.cover || gap.files)
        .collect()
}

fn fill(state: &mut super::State, (root_id, site): (&str, &str), (page, rows): (u16, &[ShelfRow]), now: Stamp) -> Vec<Change> {
    let owned = state.branches.values().filter(|branch| branch.def.root_id == root_id);
    let titles: Vec<(String, &ShelfRow)> = owned
        .filter_map(|branch| {
            let edition = branch.def.book.as_ref()?.editions.iter().find(|edition| edition.site == site)?;
            Some((branch.def.id.clone(), rows.iter().find(|row| row.item == edition.item)?))
        })
        .collect();
    let mut changed = Vec::new();
    for (id, row) in titles {
        let Some(edition) = saved_edition(state, &id, site, &row.item) else { continue };
        let before = Listed::of(edition);
        let mut after = before.clone();
        after.give_cover(&row.cover);
        if let Some(offered) = row.files {
            (after.files_page, after.no_files) = if offered { (Some(page), None) } else { (None, Some(now)) };
        }
        if after != before {
            after.put(edition);
            changed.push((id, row.item.clone(), before));
        }
    }
    changed
}

/// A title without a single file may gain one, so its menu is looked at again after a month.
const FILES_AGAIN: i64 = 30 * 86_400;

pub(crate) struct Gap {
    pub item: String,
    pub cover: bool,
    pub files: bool,
}

/// What a few rows of a page said. A field that was not read says nothing.
#[derive(serde::Deserialize)]
pub(crate) struct ShelfRow {
    pub item: String,
    #[serde(default)]
    pub cover: Option<String>,
    #[serde(default)]
    pub files: Option<bool>,
}

type Change = (String, String, Listed);

/// The lane a reading was taken in is still connected and free.
fn unbroken(state: &super::State, token: u64) -> Result<(), Error> {
    if library::still_idle(state, token) { Ok(()) } else { Err(Error::Cannot("The browser reconnected or started playing. Sync again.".into())) }
}

fn verified_cover(cover: &Option<String>) -> Option<String> {
    cover.as_ref().filter(|image| image.len() <= 80_000 && image.starts_with("/9j/")).cloned()
}

fn saved_edition<'a>(state: &'a mut super::State, id: &str, site: &str, item: &str) -> Option<&'a mut Edition> {
    state.branches.get_mut(id)?.def.book.as_mut()?.editions.iter_mut().find(|edition| edition.site == site && edition.item == item)
}

/// What a library's listing says about a title, apart from its name.
#[derive(Clone, PartialEq, Eq)]
struct Listed {
    authors: Vec<String>,
    narrators: Vec<String>,
    files_page: Option<u16>,
    no_files: Option<Stamp>,
    cover: Option<String>,
    cover_source: Option<CoverSource>,
    added_at: Option<Stamp>,
}

impl Listed {
    fn of(edition: &Edition) -> Self {
        let details = &edition.details;
        Self {
            authors: details.authors.clone(),
            narrators: details.narrators.clone(),
            files_page: edition.files_page,
            no_files: edition.no_files,
            cover: details.cover.clone(),
            cover_source: details.cover_source,
            added_at: details.added_at,
        }
    }

    /// The listing shows a smaller picture than a book's own page does.
    fn give_cover(&mut self, image: &Option<String>) {
        if self.cover_source.is_none()
            && let Some(cover) = verified_cover(image)
        {
            (self.cover, self.cover_source) = (Some(cover), Some(CoverSource::Library));
        }
    }

    fn put(self, edition: &mut Edition) {
        (edition.details.authors, edition.details.narrators) = (self.authors, self.narrators);
        (edition.files_page, edition.no_files) = (self.files_page, self.no_files);
        (edition.details.cover, edition.details.cover_source, edition.details.added_at) = (self.cover, self.cover_source, self.added_at);
    }
}

/// Bring titles already kept up to date with the listing, and return what each said before.
/// A complete sync also withdraws offers missing under the current sign-in.
fn refresh(state: &mut super::State, known: &HashMap<String, String>, (rows, full): (&[SavedItem], bool), site: &str) -> Vec<Change> {
    let rows: HashMap<_, _> = rows.iter().map(|row| (row.item.as_str(), row)).collect();
    let mut changed = Vec::new();
    for (item, id) in known {
        let row = rows.get(item.as_str());
        let Some(edition) = saved_edition(state, id, site, item) else { continue };
        let before = Listed::of(edition);
        let mut now = before.clone();
        match row {
            // An offer stays with its row, which moves to a later page as the library grows.
            Some(row) => {
                if !row.authors.is_empty() {
                    now.authors.clone_from(&row.authors);
                }
                if !row.narrators.is_empty() {
                    now.narrators.clone_from(&row.narrators);
                }
                now.files_page = now.files_page.map(|old| row.page.unwrap_or(old));
                now.added_at = row.added_at.or(now.added_at);
                now.give_cover(&row.cover);
            }
            None if full => now.files_page = None,
            None => {}
        }
        if now != before {
            now.put(edition);
            changed.push((id.clone(), item.clone(), before));
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "https://books.example";
    const ITEM: &str = "9780000000001";

    fn row(page: Option<u16>, cover: Option<&str>, added_at: Option<Stamp>) -> SavedItem {
        SavedItem { page, item: ITEM.into(), title: "Amber".into(), cover: cover.map(String::from), added_at, ..Default::default() }
    }

    fn kept() -> (super::super::State, HashMap<String, String>) {
        let mut state = super::super::State::blank();
        let edition = Edition {
            files_page: Some(1),
            no_files: None,
            music: None,
            page_check: None,
            chapters: Vec::new(),
            site: SITE.into(),
            item: ITEM.into(),
            last_copy: None,
            details: BookDetails::default(),
        };
        let branch = collection::new_book(&state, "browser-trial", "Amber", edition, Stamp(1)).unwrap();
        let known = HashMap::from([(ITEM.to_owned(), branch.def.id.clone())]);
        state.add_books(vec![branch]);
        (state, known)
    }

    #[test]
    fn a_new_listing_corrects_credits_without_changing_the_address() {
        let (mut state, known) = kept();
        let id = &known[ITEM];
        let old = saved_edition(&mut state, id, SITE, ITEM).unwrap();
        old.details.authors = vec!["Unrelated writer".into(), "1 CREDIT".into()];
        old.details.narrators = vec!["Unrelated reader".into()];
        let rows: Vec<SavedItem> = serde_json::from_value(serde_json::json!([{
            "item":ITEM, "title":"Amber", "authors":["Author One","Author Two"], "narrators":["Reader One"]
        }]))
        .unwrap();
        let mut changes = refresh(&mut state, &known, (&rows, false), SITE);
        let book = saved_edition(&mut state, id, SITE, ITEM).unwrap();
        assert_eq!(book.details.authors, ["Author One", "Author Two"]);
        assert_eq!(book.details.narrators, ["Reader One"]);
        assert!(refresh(&mut state, &known, (&rows, true), SITE).is_empty());
        assert!(refresh(&mut state, &known, (&[row(None, None, None)], true), SITE).is_empty());
        let book = saved_edition(&mut state, id, SITE, ITEM).unwrap();
        changes.pop().unwrap().2.put(book);
        assert_eq!(book.details.authors, ["Unrelated writer", "1 CREDIT"]);
        assert_eq!(book.details.narrators, ["Unrelated reader"]);
    }

    #[test]
    fn a_title_kept_from_an_earlier_sync_gains_its_cover_and_the_date_it_was_added() {
        let (mut state, known) = kept();
        let id = known[ITEM].clone();
        let first = [row(Some(2), Some("/9j/small"), Some(Stamp(50)))];
        let mut changed = refresh(&mut state, &known, (&first, true), SITE);
        let edition = saved_edition(&mut state, &id, SITE, ITEM).unwrap();
        assert_eq!((edition.files_page, edition.details.added_at), (Some(2), Some(Stamp(50))));
        assert_eq!((edition.details.cover.as_deref(), edition.details.cover_source), (Some("/9j/small"), Some(CoverSource::Library)));
        // The same listing again changes nothing, so nothing is saved.
        assert!(refresh(&mut state, &known, (&first, true), SITE).is_empty());
        // A save that failed puts back what was there.
        let (_, _, before) = changed.pop().unwrap();
        let edition = saved_edition(&mut state, &id, SITE, ITEM).unwrap();
        before.put(edition);
        assert_eq!((edition.files_page, &edition.details), (Some(1), &BookDetails::default()));
    }

    #[test]
    fn a_listing_without_a_date_or_cover_keeps_them_and_only_a_full_one_withdraws_a_download() {
        let (mut state, known) = kept();
        let id = known[ITEM].clone();
        refresh(&mut state, &known, (&[row(Some(1), Some("/9j/small"), Some(Stamp(50)))], true), SITE);
        saved_edition(&mut state, &id, SITE, ITEM).unwrap().details.cover_source = Some(CoverSource::Page);
        refresh(&mut state, &known, (&[row(None, Some("/9j/other"), None)], false), SITE);
        let edition = saved_edition(&mut state, &id, SITE, ITEM).unwrap();
        assert_eq!((edition.files_page, edition.details.added_at), (Some(1), Some(Stamp(50))));
        assert_eq!(edition.details.cover.as_deref(), Some("/9j/small"), "the book's own page gave a larger cover");
        refresh(&mut state, &known, (&[], true), SITE);
        assert_eq!(saved_edition(&mut state, &id, SITE, ITEM).unwrap().files_page, None);
    }

    #[test]
    fn a_title_is_looked_into_once_and_for_files_again_after_a_month() {
        const ROOT: &str = "browser-trial";
        let (mut state, known) = kept();
        let id = known[ITEM].clone();
        saved_edition(&mut state, &id, SITE, ITEM).unwrap().files_page = None;
        let wanted = |state: &super::super::State, day: i64| gaps(state, ROOT, SITE, Stamp(day * 86_400)).first().map(|gap| (gap.cover, gap.files));
        assert_eq!(wanted(&state, 100), Some((true, true)));
        // A menu that could not be read says nothing, so it is wanted again.
        let mut seen = [ShelfRow { item: ITEM.into(), cover: Some("/9j/small".into()), files: None }];
        assert_eq!(fill(&mut state, (ROOT, SITE), (2, &seen), Stamp(100 * 86_400)).len(), 1);
        assert_eq!(wanted(&state, 100), Some((false, true)));
        seen[0].files = Some(false);
        fill(&mut state, (ROOT, SITE), (2, &seen), Stamp(100 * 86_400));
        assert_eq!((wanted(&state, 101), wanted(&state, 131)), (None, Some((false, true))));
        seen[0].files = Some(true);
        fill(&mut state, (ROOT, SITE), (2, &seen), Stamp(131 * 86_400));
        assert_eq!((wanted(&state, 500), saved_edition(&mut state, &id, SITE, ITEM).unwrap().files_page), (None, Some(2)));
        assert!(fill(&mut state, (ROOT, SITE), (2, &seen), Stamp(131 * 86_400)).is_empty(), "nothing new is nothing to save");
        assert!(gaps(&state, "browser-trial-2", SITE, Stamp(0)).is_empty());
    }
}
