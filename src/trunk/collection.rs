//! A household book keeps its branch when a checkout changes or disappears.
use super::{Branch, Error, State, Trunk};
use crate::{
    browser::ROOT,
    lock,
    secret::{self, Key},
    stamp::Stamp,
    store::{self, AudioLoan, Book, BookDetails, Edition},
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};

fn visible_in_pool(branch: &Branch, allowed: Option<&BTreeSet<String>>) -> bool {
    allowed.is_none_or(|set| crate::browser::primary_root_of(&branch.def.root_id).is_some_and(|id| set.contains(&id)))
}

pub(super) fn byline(label: &str) -> (&str, Option<&str>) {
    let text = label.strip_prefix("Audiobook: ").unwrap_or(label);
    text.rsplit_once(", by ")
        .filter(|(title, author)| !title.trim().is_empty() && !author.trim().is_empty())
        .map_or((text, None), |(t, a)| (t.trim(), Some(a.trim())))
}

pub(super) fn discover(st: &State, root_id: &str, site: &str, loans: &[AudioLoan], now: Stamp) -> Result<Vec<Branch>, Error> {
    let mut known: HashSet<_> = st
        .branches
        .values()
        .filter(|b| b.def.root_id == root_id)
        .filter_map(|b| b.def.book.as_ref())
        .flat_map(|b| b.editions.iter())
        .filter(|e| e.site == site)
        .map(|e| e.item.as_str())
        .collect();
    let mut fresh = Vec::new();
    for loan in loans {
        if !known.insert(&loan.recording) {
            continue;
        }
        let (name, author) = byline(&loan.title);
        let details = BookDetails { cover: loan.cover.clone(), authors: author.into_iter().map(String::from).collect(), ..Default::default() };
        let edition = Edition {
            files_page: None,
            no_files: None,
            music: None,
            page_check: None,
            chapters: Vec::new(),
            site: site.into(),
            item: loan.recording.clone(),
            last_copy: None,
            details,
        };
        let branch = new_book(st, root_id, name, edition, now)?;
        if fresh.iter().any(|b: &Branch| b.def.key.matches(branch.def.key.reveal()) || b.def.id == branch.def.id) {
            return Err(Error::Cannot("Address collision. Retry the sync.".into()));
        }
        fresh.push(branch);
    }
    Ok(fresh)
}

impl store::Branch {
    pub(super) fn book_site(&self) -> Option<&str> {
        Some(self.book.as_ref()?.editions.first()?.site.as_str())
    }
}

pub(super) fn new_book(st: &State, root_id: &str, name: &str, edition: Edition, now: Stamp) -> Result<Branch, Error> {
    let err = |_: std::io::Error| Error::Internal("Could not make a title address.".into());
    let key = Key::short().map_err(err)?;
    let id = secret::branch_id().map_err(err)?;
    if st.keys.contains_key(key.reveal()) || st.branches.contains_key(&id) {
        return Err(Error::Cannot("Address collision. Try again.".into()));
    }
    let book = Book { editions: vec![edition] };
    let def = store::Branch { id, key, label: name.into(), root_id: root_id.into(), created_at: now, speaker: None, book: Some(book) };
    Ok(Branch { def, report: None, session: None, lane: None })
}

impl Trunk {
    pub(crate) fn migrate_books(&self) -> Result<(), Error> {
        let mut st = lock(&self.inner.state);
        let Some(root) = st.roots.get(ROOT) else {
            return Ok(());
        };
        let (Some(setup), Some(cat)) = (&root.def.library, &root.def.catalog) else {
            return Ok(());
        };
        let fresh = discover(&st, ROOT, &setup.origin()?, &cat.audiobooks, cat.checked)?;
        if fresh.is_empty() {
            return Ok(());
        }
        let ids = st.add_books(fresh);
        if let Err(err) = self.inner.save(&st) {
            st.undo_books(ids);
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn book_identity(&self, id: &str) -> Result<(String, String, String, Option<String>), Error> {
        let st = lock(&self.inner.state);
        let b = st.branches.get(id).ok_or_else(|| Error::NotFound("Unknown title.".into()))?;
        let edition = b.def.book.as_ref().and_then(|b| b.editions.first()).ok_or_else(|| Error::Cannot("Choose a collection title.".into()))?;
        if let Some(source) = st.saved_book_source_for(&b.def.root_id, &edition.site) {
            return Ok((edition.site.clone(), edition.item.clone(), b.def.label.clone(), source.detail_address(&edition.item)));
        }
        let root = st.roots.get(&b.def.root_id).ok_or_else(|| Error::Cannot("Connect the library to read details.".into()))?;
        let setup = root.def.library.as_ref().ok_or_else(|| Error::Cannot("Install the integration first.".into()))?;
        if setup.origin()? != edition.site {
            return Err(Error::Cannot("This edition belongs to another integration.".into()));
        }
        let detail = root
            .def
            .catalog
            .as_ref()
            .and_then(|c| c.audiobooks.iter().find(|l| l.recording == edition.item))
            .and_then(|l| l.detail_path.as_deref())
            .filter(|p| {
                p.len() <= 1024
                    && p.starts_with('/')
                    && !p.contains("//")
                    && p.rsplit('/').next() == Some(&edition.item)
                    && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b))
            })
            .map(|p| format!("{}{p}", edition.site));
        Ok((edition.site.clone(), edition.item.clone(), b.def.label.clone(), detail))
    }

    pub(crate) fn chapters(&self, id: &str) -> Result<Vec<store::Chapter>, Error> {
        let st = lock(&self.inner.state);
        let edition = st
            .branches
            .get(id)
            .and_then(|b| b.def.book.as_ref())
            .and_then(|b| b.editions.first())
            .ok_or_else(|| Error::NotFound("Unknown recording.".into()))?;
        Ok(edition.chapters.clone())
    }

    pub(crate) fn saved_contents(&self, id: &str) -> Option<Vec<store::ChapterEntry>> {
        let st = lock(&self.inner.state);
        let branch = st.branches.get(id)?;
        let edition = branch.def.book.as_ref()?.editions.first()?;
        st.saved_book_source_for(&branch.def.root_id, &edition.site)?;
        edition.music.is_none().then(|| edition.details.chapter_list.clone())
    }

    pub(crate) fn music_tracks(&self, id: &str) -> Option<Vec<store::Track>> {
        let state = lock(&self.inner.state);
        let branch = state.branches.get(id)?;
        let edition = branch.def.book.as_ref()?.editions.first()?;
        state.saved_book_source_for(&branch.def.root_id, &edition.site)?;
        Some(edition.music.as_ref()?.tracks.clone())
    }

    pub(crate) fn save_tracks(&self, id: &str, token: u64, inventory: store::Music, seconds: Option<u32>) -> Result<(), Error> {
        let mut state = lock(&self.inner.state);
        if super::library::idle_token(&state, state.title_root(id)?)? != token {
            return Err(Error::Cannot("The browser reconnected. Read the tracks again.".into()));
        }
        let edition = state.edition_mut(id).filter(|edition| edition.music.is_some()).ok_or_else(|| Error::NotFound("Unknown music selection.".into()))?;
        let estimate = seconds.map(|seconds| (Some(seconds), true));
        let previous_length = (edition.details.seconds, edition.details.approximate);
        if edition.music.as_ref() == Some(&inventory) && estimate.is_none_or(|length| length == previous_length) {
            return Ok(());
        }
        let original = edition.music.replace(inventory);
        if let Some(length) = estimate {
            (edition.details.seconds, edition.details.approximate) = length;
        }
        if let Err(error) = self.inner.save(&state) {
            if let Some(edition) = state.edition_mut(id) {
                edition.music = original;
                (edition.details.seconds, edition.details.approximate) = previous_length;
            }
            return Err(error);
        }
        self.inner.notify();
        Ok(())
    }

    pub(crate) fn save_chapters(&self, id: &str, chapters: Vec<store::Chapter>) -> Result<(), Error> {
        let mut st = lock(&self.inner.state);
        let edition = st.edition_mut(id).ok_or_else(|| Error::Cannot("The recording changed.".into()))?;
        if chapters == edition.chapters {
            return Ok(());
        }
        let before = std::mem::replace(&mut edition.chapters, chapters);
        if let Err(err) = self.inner.save(&st) {
            if let Some(e) = st.edition_mut(id) {
                e.chapters = before;
            }
            return Err(err);
        }
        self.inner.notify();
        Ok(())
    }

    /// Keeps a book's exact length, as its own player's clock gave it. The library lists a length
    /// only to the hour. Nothing is written when the length is already known.
    pub(crate) fn note_length(&self, id: &str, seconds: u32) -> Result<(), Error> {
        let mut st = lock(&self.inner.state);
        let Some(e) = st.edition_mut(id) else { return Ok(()) };
        let before = (e.details.seconds, e.details.approximate);
        if seconds == 0 || before == (Some(seconds), false) {
            return Ok(());
        }
        (e.details.seconds, e.details.approximate) = (Some(seconds), false);
        if let Err(err) = self.inner.save(&st) {
            if let Some(e) = st.edition_mut(id) {
                (e.details.seconds, e.details.approximate) = before;
            }
            return Err(err);
        }
        self.inner.notify();
        Ok(())
    }

    pub(crate) fn note_chapter_length(&self, id: &str, label: &str, seconds: u32) -> Result<(), Error> {
        let mut st = lock(&self.inner.state);
        let Some(edition) = st.edition_mut(id) else { return Ok(()) };
        let mut matches = edition.details.chapter_list.iter_mut().filter(|entry| entry.label == label);
        let Some(entry) = matches.next() else { return Ok(()) };
        if seconds == 0 || entry.duration_seconds.is_some() || matches.next().is_some() {
            return Ok(());
        }
        entry.duration_seconds = Some(seconds);
        if let Err(error) = self.inner.save(&st) {
            if let Some(edition) = st.edition_mut(id) {
                for entry in edition.details.chapter_list.iter_mut().filter(|entry| entry.label == label) {
                    entry.duration_seconds = None;
                }
            }
            return Err(error);
        }
        self.inner.notify();
        Ok(())
    }

    pub(crate) fn record_book_read(&self, id: &str, token: u64, mut reading: Option<&mut BookDetails>) -> Result<(), Error> {
        let mut st = lock(&self.inner.state);
        if !super::library::still_idle(&st, token) {
            return Err(Error::Cannot("The browser reconnected. Read the book again.".into()));
        }
        let e = st.edition_mut(id).ok_or_else(|| Error::Cannot("The title changed. Reload the collection.".into()))?;
        let before = (e.details.clone(), e.page_check.clone());
        if let Some(details) = reading.as_mut() {
            // An unrecognized pagination control can make the first screen look like a complete list.
            if details.chapter_list.len() < e.details.chapter_list.len() {
                details.chapter_list.clear();
            }
        }
        if e.music.is_none() {
            let check =
                e.page_check.get_or_insert_with(|| store::BookPageCheck::baseline(&e.details, crate::integrations::SavedBooks::for_site(&e.site).is_some()));
            check.observe(self.inner.clock.wall(), reading.as_deref());
        }
        if let Some(details) = reading {
            e.details.update(details.clone());
        }
        if e.details == before.0 && e.page_check == before.1 {
            return Ok(());
        }
        if let Err(err) = self.inner.save(&st) {
            if let Some(e) = st.edition_mut(id) {
                (e.details, e.page_check) = before;
            }
            return Err(err);
        }
        self.inner.notify();
        Ok(())
    }

    pub(crate) fn book_page_issues(&self, principal: &crate::auth::Principal) -> Vec<Value> {
        let allowed = crate::auth::scope::visible_browsers(principal, self.db());
        let st = lock(&self.inner.state);
        let mut issues = Vec::new();
        for b in st.branches.values().filter(|b| visible_in_pool(b, allowed.as_ref())) {
            let Some(book) = &b.def.book else { continue };
            for e in &book.editions {
                if e.page_check.as_ref().is_some_and(store::BookPageCheck::needs_attention) {
                    issues.push(json!({"id":b.def.id,"title":b.def.label,"check":e.page_check}));
                    break;
                }
            }
        }
        issues
    }

    /// The household's titles. With `links`, each cover is given as an address of its own: a large
    /// collection is then a small answer, and the phone keeps the pictures it has seen.
    pub(crate) fn collection_for(&self, principal: &crate::auth::Principal, links: bool) -> Value {
        let allowed_browsers = crate::auth::scope::visible_browsers(principal, self.db());
        let allowed_accounts = crate::auth::scope::visible_direct_accounts(principal, self.db());
        let st = lock(&self.inner.state);
        let primary_root = match &allowed_browsers {
            Some(set) if !set.contains(ROOT) => set.first().map(String::as_str),
            _ => Some(ROOT),
        };
        let root = primary_root.and_then(|id| st.roots.get(id));
        let catalog = root.and_then(|r| r.def.catalog.as_ref());
        let mut books: Vec<_> = st
            .branches
            .values()
            .filter(|b| visible_in_pool(b, allowed_browsers.as_ref()))
            .filter_map(|b| {
                let target = b.def.book.as_ref()?;
                let root = st.roots.get(&b.def.root_id);
                let setup = root.and_then(|r| r.def.library.as_ref());
                let origin = setup.and_then(|s| s.origin().ok());
                let catalog = root.and_then(|r| r.def.catalog.as_ref());
                let mut editions: Vec<_> = target
                    .editions
                    .iter()
                    .map(|e| {
                        if let Some(saved) = st.saved_book_source_for(&b.def.root_id, &e.site) {
                            let out = st.signed_out(&b.def.root_id, &e.site);
                            let mut details = json!(e.details);
                            if e.details.cover_source.is_none() {
                                details["cover"] = Value::Null;
                            }
                            if let Some(seconds) = e.music.as_ref().and_then(store::Music::length) {
                                details["seconds"] = json!(seconds);
                                details["approximate"] = json!(false);
                            }
                            return json!({"installed":true,"source":saved.name,"integration":crate::integrations::named(&saved.name),"details":details,"page_check":e.page_check,
                                "music":e.music.is_some(),"listed_count":e.music.as_ref().and_then(|music| music.listed_count),
                                "signed_out":out,"copies":if out { json!([]) } else { json!([{"source":saved.name,"saved":true}]) }});
                        }
                        let copies: Vec<_> = catalog
                            .into_iter()
                            .filter(|_| Some(&e.site) == origin.as_ref())
                            .flat_map(|c| {
                                c.audiobooks.iter().filter(|l| l.recording == e.item).map(|l| {
                                    json!({"library":if l.library.is_empty(){&c.library}else{&l.library},
                        "due":l.due,"source":setup.map(|s|s.name.as_str()),"checked":c.checked})
                                })
                            })
                            .collect();
                        json!({"installed":Some(&e.site)==origin.as_ref(),"integration":setup.filter(|_|Some(&e.site)==origin.as_ref()).and_then(crate::integrations::of).map(|(built,_)|built.id),"source":setup.filter(|_|Some(&e.site)==origin.as_ref()).map(|s|&s.name),"details":e.details,"page_check":e.page_check,"copies":copies})
                    })
                    .collect();
                let added_at = target.editions.first().and_then(|e| e.details.added_at).unwrap_or(b.def.created_at);
                let cover_url = links.then(|| super::covers::link(&b.def.id, &mut editions)).flatten();
                Some(json!({"id":b.def.id,"root_id":b.def.root_id,"title":b.def.label,"added_at":added_at,"cover_url":cover_url,"address":format!("{}/s/{}",self.inner.public_url,b.def.key.reveal()),"editions":editions}))
            })
            .collect();
        books.extend(st.direct.collection_scoped(&self.inner.public_url, allowed_accounts.as_ref()));
        let remote = format!("{}/s/{}", self.inner.public_url, st.remote_key.reveal());
        json!({
            "titles": books,
            "remote_url": format!("{remote}/resume.mp3"),
            "back_30_url": format!("{remote}/back-30.mp3"),
            "forward_30_url": format!("{remote}/forward-30.mp3"),
            "previous_chapter_url": format!("{remote}/previous-chapter.mp3"),
            "next_chapter_url": format!("{remote}/next-chapter.mp3"),
            "libraries": catalog.map(|c| &c.libraries),
            "library": catalog.map(|c| &c.library),
            "card_colors": catalog.map(|c| &c.card_colors),
            "card_art": catalog.and_then(|c| c.card_art.as_ref())
        })
    }
}

impl State {
    pub(super) fn has_book_integration(&self, root_id: &str, id: &str) -> bool {
        let primary = crate::browser::primary_root_of(root_id).unwrap_or_else(|| ROOT.to_owned());
        self.book_integrations.get(&primary).is_some_and(|set| set.contains(id))
    }

    pub(super) fn saved_book_source_for(&self, root_id: &str, site: &str) -> Option<crate::integrations::SavedBooks> {
        let primary = crate::browser::primary_root_of(root_id).unwrap_or_else(|| ROOT.to_owned());
        self.book_integrations.get(&primary)?.iter().filter_map(|id| crate::integrations::find(id)?.books()).find(|s| s.origin() == site)
    }

    pub(super) fn book_integrations_for(&self, root_id: &str) -> impl Iterator<Item = &str> {
        let primary = crate::browser::primary_root_of(root_id).unwrap_or_else(|| ROOT.to_owned());
        self.book_integrations.get(&primary).into_iter().flat_map(|set| set.iter().map(String::as_str))
    }

    pub(super) fn edition_mut(&mut self, id: &str) -> Option<&mut Edition> {
        self.branches.get_mut(id)?.def.book.as_mut()?.editions.first_mut()
    }
    pub(super) fn update_covers(&mut self, root_id: &str, site: &str, loans: &mut [AudioLoan]) -> Vec<(String, Option<String>)> {
        let mut previous = Vec::new();
        for loan in loans {
            let Some(image) = loan.cover.take() else {
                continue;
            };
            for b in self.branches.values_mut().filter(|b| b.def.root_id == root_id) {
                if let Some(e) = b.def.book.as_mut().and_then(|book| book.editions.iter_mut().find(|e| e.site == site && e.item == loan.recording)) {
                    // Loans can show a much smaller copy than the dedicated details page.
                    if e.details.cover.is_none() {
                        previous.push((b.def.id.clone(), e.details.cover.replace(image)));
                    }
                    break;
                }
            }
        }
        previous
    }
    pub(super) fn restore_covers(&mut self, previous: Vec<(String, Option<String>)>) {
        for (id, cover) in previous.into_iter().rev() {
            if let Some(e) = self.edition_mut(&id) {
                e.details.cover = cover;
            }
        }
    }
    pub(super) fn add_books(&mut self, books: Vec<Branch>) -> Vec<String> {
        books
            .into_iter()
            .map(|b| {
                let id = b.def.id.clone();
                self.remember(b);
                id
            })
            .collect()
    }
    pub(super) fn undo_books(&mut self, ids: Vec<String>) {
        for id in ids {
            self.forget(&id);
        }
    }
}

#[cfg(test)]
mod tests;
