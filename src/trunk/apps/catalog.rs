//! The collection as a connected app sees it, in the shapes of the media-catalog
//! contract (`contracts/media-catalog`). Reading starts nothing and makes no address; only
//! asking for a title's address for one listener may make one. A source carries its
//! integration's own name. Nothing else here names a service.

use std::collections::BTreeMap;

use serde::Serialize;

use super::Grant;
use super::title::{About, Detail, Item, Part};
use crate::integrations::{self};
use crate::lock;
use crate::store::Edition;
use crate::store::direct::{DirectLibrary, Recording};
use crate::trunk::covers::decode;
use crate::trunk::{Branch, Error, State, Trunk};

/// What a speaker is sent until Opry knows it takes something better.
const CONTENT_TYPE: &str = "audio/mpeg";
/// A household's own library definition, as its page is filed.
const OWN_LIBRARY: &str = "library";

/// Where titles come from: one of the integrations this household has set up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub kinds: Vec<&'static str>,
    pub icon: bool,
    /// Its titles may be copied in general, for this key.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub files: bool,
}

/// Someone a title can play for: a library account a parent connected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Listener {
    pub id: String,
    pub label: String,
}

/// One address a speaker plays. It carries a key, so it is never logged.
#[derive(Clone, Debug, Serialize)]
pub struct Stream {
    pub id: String,
    pub item: String,
    pub url: String,
    pub content_type: &'static str,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listener: Option<Listener>,
    /// The chapter this address stands for, in the per-part layout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<super::PartName>,
}

/// A title's cover, or where to get it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cover {
    /// A JPEG the household browser read.
    Picture(Vec<u8>),
    /// The library server has it; the door asks.
    Library,
    None,
}

/// Why the catalog said no, in the contract's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    NotFound,
    /// That listener cannot play that title.
    Listener,
    /// Opry cannot answer now.
    Unavailable,
}

pub(super) struct Entry {
    pub(super) item: Item,
    source_name: String,
}

enum Found<'a> {
    Title(&'a Branch, &'a Edition, Item),
    Book(&'a Recording, Item),
}

impl State {
    /// Every title this grant may see, by title.
    fn entries(&self, grant: &Grant) -> Vec<Entry> {
        let titles = self.branches.values().filter_map(|branch| title_entry(self, branch, grant.files));
        let books = self.direct.books.iter().map(|(id, book)| book_entry(&self.direct, id, book, grant.files));
        let mut all: Vec<Entry> = titles.chain(books).filter(|entry| grant.sees(&entry.item.source)).collect();
        all.sort_by_cached_key(|entry| (entry.item.title.to_lowercase(), entry.item.id.clone()));
        all
    }

    /// A title's name and its source's, for Opry's own pages.
    pub(in crate::trunk) fn title_and_source(&self, id: &str) -> Option<(String, String)> {
        let entry = match self.branches.get(id) {
            Some(branch) => title_entry(self, branch, false)?,
            None => book_entry(&self.direct, id, self.direct.books.get(id)?, false),
        };
        Some((entry.item.title, entry.source_name))
    }

    /// A title outside the grant answers exactly as one that does not exist.
    fn find(&self, grant: &Grant, id: &str) -> Result<Found<'_>, Refused> {
        if let Some(branch) = self.branches.get(id) {
            let edition = branch.def.book.as_ref().and_then(|book| book.editions.first()).ok_or(Refused::NotFound)?;
            let entry = title_entry(self, branch, grant.files).filter(|entry| grant.sees(&entry.item.source)).ok_or(Refused::NotFound)?;
            return Ok(Found::Title(branch, edition, entry.item));
        }
        let book = self.direct.books.get(id).ok_or(Refused::NotFound)?;
        let entry = book_entry(&self.direct, id, book, grant.files);
        if !grant.sees(&entry.item.source) {
            return Err(Refused::NotFound);
        }
        Ok(Found::Book(book, entry.item))
    }
}

impl Trunk {
    /// The sources that have at least one title this grant may see, by name.
    pub fn catalog_sources(&self, grant: &Grant) -> Vec<Source> {
        let entries = lock(&self.inner.state).entries(grant);
        let mut sources: BTreeMap<String, Source> = BTreeMap::new();
        for entry in entries {
            let id = entry.item.source.clone();
            let icon = crate::pages::integration_icon(base_source_id(&id)).is_some();
            let source = sources.entry(id.clone()).or_insert_with(|| Source { id, name: entry.source_name, kinds: Vec::new(), icon, files: false });
            source.files |= entry.item.files;
            if !source.kinds.contains(&entry.item.kind) {
                source.kinds.push(entry.item.kind);
                source.kinds.sort_unstable();
            }
        }
        let mut sources: Vec<Source> = sources.into_values().collect();
        sources.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        sources
    }

    /// The titles this grant may see, narrowed to one source or one kind when asked.
    pub fn catalog_items(&self, grant: &Grant, source: Option<&str>, kind: Option<&str>) -> Vec<Item> {
        let entries = lock(&self.inner.state).entries(grant);
        let wanted = |item: &Item| source.is_none_or(|s| item.source == s) && kind.is_none_or(|k| item.kind == k);
        entries.into_iter().map(|entry| entry.item).filter(wanted).collect()
    }

    pub(crate) fn purchase_selection(&self, app: &str, id: &str) -> Option<crate::purchases::Selection> {
        let st = lock(&self.inner.state);
        let grant = st.apps.get(app)?;
        let branch = st.branches.get(id)?;
        let edition = branch.def.book.as_ref()?.editions.first()?;
        let (source, _) = origin_of(&st, branch, edition)?;
        let base_source = base_source_id(&source);
        if !grant.files || !integrations::find(base_source)?.files() || grant.sources.as_ref().is_some_and(|ids| !ids.contains(&source)) {
            return None;
        }
        Some(crate::purchases::Selection { source: base_source.to_owned(), item: edition.item.clone(), page: edition.files_page? })
    }

    /// One title, with its description and its parts where Opry has them.
    pub fn catalog_item(&self, grant: &Grant, id: &str) -> Result<Detail, Refused> {
        let st = lock(&self.inner.state);
        Ok(match st.find(grant, id)? {
            Found::Title(_, edition, item) => Detail { item, description: edition.details.description.clone(), parts: parts_of(edition), ask_library: false },
            Found::Book(book, item) => Detail { item, description: book.details.description.clone(), parts: Vec::new(), ask_library: true },
        })
    }

    /// A title's cover, or where the door gets it.
    pub fn catalog_cover(&self, grant: &Grant, id: &str) -> Result<Cover, Refused> {
        let st = lock(&self.inner.state);
        Ok(match st.find(grant, id)? {
            Found::Title(_, edition, item) if item.cover => edition.details.cover.as_deref().and_then(decode).map_or(Cover::None, Cover::Picture),
            Found::Title(..) => Cover::None,
            Found::Book(_, item) if item.cover => Cover::Library,
            Found::Book(..) => Cover::None,
        })
    }

    /// The address a speaker plays for a title. With no listener it is the title's permanent
    /// address; with one it is that listener's own, made the first time it is asked for.
    pub fn catalog_address(&self, grant: &Grant, id: &str, listener: Option<&str>) -> Result<Stream, Refused> {
        let base = self.catalog_base()?;
        let (item, who) = {
            let st = lock(&self.inner.state);
            match (st.find(grant, id)?, listener) {
                (Found::Title(branch, _, item), None) => return Ok(plain(base, &item, branch.def.key.reveal())),
                (Found::Book(book, item), None) => return Ok(plain(base, &item, book.key.reveal())),
                (Found::Title(..), Some(_)) => return Err(Refused::Listener),
                (Found::Book(_, item), Some(wanted)) => {
                    let who = item.listeners.iter().find(|listener| listener.id == wanted).cloned().ok_or(Refused::Listener)?;
                    (item, who)
                }
            }
        };
        // Outside the lock: making a personal address saves the state.
        let url = self
            .direct_link(id, &who.id)
            .map_err(|e| if matches!(e, Error::Cannot(_) | Error::NotFound(_)) { Refused::Listener } else { Refused::Unavailable })?;
        Ok(Stream { id: personal_id(id, &who.id), item: item.id, url, content_type: CONTENT_TYPE, title: item.title, listener: Some(who), part: None })
    }

    /// Every address that already exists for the titles this grant may see.
    pub fn catalog_addresses(&self, grant: &Grant) -> Result<Vec<Stream>, Refused> {
        let base = self.catalog_base()?;
        let st = lock(&self.inner.state);
        let mut all = Vec::new();
        for Entry { item, .. } in st.entries(grant) {
            if let Some(branch) = st.branches.get(&item.id) {
                all.push(plain(base, &item, branch.def.key.reveal()));
                continue;
            }
            let Some(book) = st.direct.books.get(&item.id) else { continue };
            let whole = plain(base, &item, book.key.reveal());
            let parts = super::parts::given(book, &whole);
            all.push(whole);
            all.extend(parts);
            for (account, key) in &book.personal {
                let Some(who) = item.listeners.iter().find(|listener| &listener.id == account) else { continue };
                let url = format!("{base}/s/{}", key.reveal());
                let whole = Stream {
                    id: personal_id(&item.id, account),
                    item: item.id.clone(),
                    url,
                    content_type: CONTENT_TYPE,
                    title: item.title.clone(),
                    listener: Some(who.clone()),
                    part: None,
                };
                let parts = super::parts::given(book, &whole);
                all.push(whole);
                all.extend(parts);
            }
        }
        Ok(all)
    }

    /// An address has to be whole to be of use to another program.
    fn catalog_base(&self) -> Result<&str, Refused> {
        Some(self.inner.public_url.as_str()).filter(|url| !url.is_empty()).ok_or(Refused::Unavailable)
    }
}

fn plain(base: &str, item: &Item, key: &str) -> Stream {
    Stream {
        id: item.id.clone(),
        item: item.id.clone(),
        url: format!("{base}/s/{key}"),
        content_type: CONTENT_TYPE,
        title: item.title.clone(),
        listener: None,
        part: None,
    }
}

pub(super) fn personal_id(item: &str, account: &str) -> String {
    format!("{item}.{account}")
}

/// A title the household browser plays, if the integration that reads its site is still set up.
pub(super) fn title_entry(st: &State, branch: &Branch, may_copy: bool) -> Option<Entry> {
    let edition = branch.def.book.as_ref()?.editions.first()?;
    let (id, source_name) = origin_of(st, branch, edition)?;
    let (details, music) = (&edition.details, edition.music.as_ref());
    let saved = st.saved_book_source_for(&branch.def.root_id, &edition.site).is_some();
    let loans = st.roots.get(&branch.def.root_id).and_then(|root| root.def.catalog.as_ref());
    let out = saved && st.signed_out(&branch.def.root_id, &edition.site);
    let held = !out && (saved || loans.is_some_and(|catalog| catalog.audiobooks.iter().any(|loan| loan.recording == edition.item)));
    let counted = music.and_then(crate::store::Music::length);
    let length = counted.or(details.seconds);
    let precision = if counted.is_none() && details.approximate { "approximate" } else { "exact" };
    let parts = music.map_or_else(|| details.chapter_list.len().max(edition.chapters.len()), |music| music.tracks.len());
    let files =
        may_copy && crate::purchases::enabled() && edition.files_page.is_some() && integrations::find(base_source_id(&id)).is_some_and(|built| built.files());
    let item = Item {
        id: branch.def.id.clone(),
        source: id,
        kind: if music.is_some() { "music" } else { "audiobook" },
        title: branch.def.label.clone(),
        authors: details.authors.clone(),
        narrators: details.narrators.clone(),
        about: About::of(details, Some(branch.def.created_at)),
        duration_seconds: length,
        duration_precision: length.map(|_| precision),
        availability: if held { "available" } else { "unavailable" },
        availability_reason: (!held).then_some(if out { "The household browser is signed out of its source." } else { "It is not on loan now." }),
        // A saved title's cover counts once it has been checked against its own page.
        cover: details.cover.is_some() && (!saved || details.cover_source.is_some()),
        listeners: Vec::new(),
        layouts: vec!["single"],
        parts_count: (parts > 0).then_some(parts),
        files,
    };
    Some(Entry { item, source_name })
}

/// Strips an optional `<pool>.` prefix from a multi-browser source ID (`kids.libby` -> `libby`).
fn base_source_id(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(_, base)| base)
}

/// Formats a browser source ID and label, keeping default-pool IDs unchanged and prefixing
/// additional named pools with `<pool>.` (valid under `contracts/README.md`).
fn pool_scoped_source(root_id: &str, base_id: String, base_name: String) -> (String, String) {
    match crate::browser::pool_of_root(root_id) {
        Some(pool) if pool != crate::browser::DEFAULT_POOL => (format!("{pool}.{base_id}"), format!("{base_name} ({pool})")),
        _ => (base_id, base_name),
    }
}

/// The integration that reads an edition's site: its id and its own name.
fn origin_of(st: &State, branch: &Branch, edition: &Edition) -> Option<(String, String)> {
    let reads = |built: &&integrations::BuiltIn| built.books().is_some_and(|books| books.origin() == edition.site);
    if let Some(built) = st.book_integrations_for(&branch.def.root_id).filter_map(integrations::find).find(reads) {
        return Some(pool_scoped_source(&branch.def.root_id, built.id.to_owned(), built.name.to_owned()));
    }
    let setup = st.roots.get(&branch.def.root_id)?.def.library.as_ref()?;
    if setup.origin().ok()? != edition.site {
        return None;
    }
    let (id, name) =
        integrations::of(setup).map_or_else(|| (OWN_LIBRARY.to_owned(), setup.name.clone()), |(built, _)| (built.id.to_owned(), built.name.to_owned()));
    Some(pool_scoped_source(&branch.def.root_id, id, name))
}

/// A book on the household's own library server, with the accounts that hold it as its listeners.
/// Its files may be copied when the key may copy, its source allows it, and an account that
/// holds it may download on its server.
fn book_entry(library: &DirectLibrary, id: &str, book: &Recording, copies: bool) -> Entry {
    let holds =
        |account: &&crate::store::direct::Account| account.protocol == book.protocol && account.server == book.server && account.items.contains(&book.item);
    let listeners: Vec<Listener> =
        library.accounts.iter().filter(|(_, account)| holds(account)).map(|(id, account)| Listener { id: id.clone(), label: account.label.clone() }).collect();
    let held = !listeners.is_empty();
    let files = copies && book.protocol.integration().files() && library.accounts.values().any(|account| holds(&account) && account.downloads);
    let item = Item {
        id: id.to_owned(),
        source: book.protocol.integration().id.to_owned(),
        kind: if book.protocol == crate::store::direct::Protocol::Music { "music" } else { "audiobook" },
        title: book.title.clone(),
        authors: book.details.authors.clone(),
        narrators: book.details.narrators.clone(),
        about: About::of(&book.details, None),
        duration_seconds: book.details.seconds,
        duration_precision: book.details.seconds.map(|_| if book.details.approximate { "approximate" } else { "exact" }),
        availability: if held { "available" } else { "unavailable" },
        availability_reason: (!held).then_some("No connected account has this recording."),
        cover: book.has_art,
        listeners,
        // A book has an address for each chapter; music has one for the whole selection.
        layouts: if book.protocol == crate::store::direct::Protocol::Books { vec!["single", super::PER_PART] } else { vec!["single"] },
        parts_count: None,
        files,
    };
    Entry { item, source_name: book.protocol.integration().name.to_owned() }
}

/// A browser title's chapters or tracks, as far as Opry has read them.
fn parts_of(edition: &Edition) -> Vec<Part> {
    let numbered =
        |rows: Vec<(String, Option<u32>)>| (1..).zip(rows).map(|(number, (title, duration_seconds))| Part { number, title, duration_seconds }).collect();
    if let Some(music) = &edition.music {
        return numbered(music.tracks.iter().map(|track| (track.title.clone(), track.seconds)).collect());
    }
    let details = &edition.details;
    if !details.chapter_list.is_empty() {
        return numbered(details.chapter_list.iter().map(|chapter| (chapter.label.clone(), chapter.duration_seconds)).collect());
    }
    // Chapters known by where each starts: one lasts until the next, and the last until the end.
    let whole = details.seconds.filter(|_| !details.approximate);
    let ends = edition.chapters.iter().skip(1).map(|next| Some(next.start_seconds)).chain([whole]);
    numbered(
        edition.chapters.iter().zip(ends).map(|(chapter, end)| (chapter.label.clone(), end.and_then(|end| end.checked_sub(chapter.start_seconds)))).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_covers_read_back_as_the_bytes_that_were_written() {
        // RFC 4648 section 10.
        for (plain, written) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(decode(written).as_deref(), Some(plain.as_bytes()), "{written}");
        }
        assert_eq!(decode("+/8="), Some(vec![0xfb, 0xff]));
        assert_eq!(decode("not base64!"), None);
    }

    #[test]
    fn chapters_from_the_library_server_get_their_lengths_from_where_each_starts() {
        let book = Recording {
            protocol: Default::default(),
            has_art: true,
            server: "http://library.test/".into(),
            item: "i1".into(),
            title: "Amber".into(),
            details: crate::store::BookDetails { seconds: Some(100), ..Default::default() },
            key: crate::secret::Key::from_value("k"),
            personal: Default::default(),
            parts: None,
        };
        let item = book_entry(&DirectLibrary::default(), "d1", &book, true).item;
        let detail = Detail { item, description: None, parts: Vec::new(), ask_library: true }.with_chapters(&[("One".into(), 0.0), ("Two".into(), 40.4)]);
        assert_eq!(
            detail.parts.iter().map(|part| (part.number, part.title.as_str(), part.duration_seconds)).collect::<Vec<_>>(),
            [(1, "One", Some(40)), (2, "Two", Some(60))]
        );
        assert_eq!(detail.item.parts_count, Some(2));
    }
}
