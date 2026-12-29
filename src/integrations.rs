//! The integrations Opry ships. Each names the website it reads, in its own definition
//! under `integrations/`, and nowhere else in the bridge.

use serde::{Deserialize, Serialize};

use crate::store::LibrarySetup;

/// Identifies the tested combination of built-in integrations. Independent of Opry's version.
pub const SET_REVISION: u32 = 2;

/// One integration that comes with Opry.
#[derive(Clone, Copy, Serialize)]
pub struct BuiltIn {
    /// What its page and its icon are filed under.
    pub id: &'static str,
    pub revision: u32,
    pub name: &'static str,
    /// What it brings into the collection.
    pub category: &'static str,
    pub about: &'static str,
    pub saved_books: bool,
    pub direct_api: bool,
    #[serde(skip)]
    definition: &'static str,
}

pub const DIRECT: BuiltIn = BuiltIn {
    id: "audiobookshelf",
    revision: 1,
    name: "Audiobookshelf",
    category: "audiobooks",
    about: "Books and listening progress on your own server.",
    saved_books: false,
    direct_api: true,
    definition: include_str!("../integrations/audiobookshelf.json"),
};
pub const MUSIC: BuiltIn = BuiltIn {
    id: "subsonic",
    revision: 1,
    name: "Subsonic",
    category: "music",
    about: "Albums and playlists from your music server.",
    saved_books: false,
    direct_api: true,
    definition: include_str!("../integrations/subsonic.json"),
};
const BUILT_IN: [BuiltIn; 6] = [
    BuiltIn {
        id: "libby",
        revision: 1,
        name: "Libby",
        category: "audiobooks",
        about: "Audiobooks on loan with your library card.",
        saved_books: false,
        direct_api: false,
        definition: include_str!("../integrations/libby.json"),
    },
    BuiltIn {
        id: "spotify",
        revision: 2,
        name: "Spotify",
        category: "audiobooks",
        about: "Audiobooks, albums and playlists saved in Your Library.",
        saved_books: true,
        direct_api: false,
        definition: include_str!("../integrations/spotify.json"),
    },
    BuiltIn {
        id: "librofm",
        revision: 2,
        name: "Libro.fm",
        category: "audiobooks",
        about: "Audiobooks from your Libro.fm library.",
        saved_books: true,
        direct_api: false,
        definition: include_str!("../integrations/librofm.json"),
    },
    BuiltIn {
        id: "audible",
        revision: 2,
        name: "Audible",
        category: "audiobooks",
        about: "Audiobooks from your Audible library.",
        saved_books: true,
        direct_api: false,
        definition: include_str!("../integrations/audible.json"),
    },
    DIRECT,
    MUSIC,
];

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct SavedBooks {
    pub name: String,
    pub welcome: String,
    /// The countries' stores a parent chooses from while setting it up. None: the site has one for everybody.
    #[serde(default)]
    pub stores: Vec<Store>,
    pub paged: Option<PagedLibrary>,
    #[serde(default)]
    pub grid: String,
    #[serde(default)]
    pub subtitle_prefix: String,
    #[serde(default)]
    pub book_uri_prefix: String,
    pub book_path: String,
    #[serde(default)]
    pub book_label: String,
    #[serde(default)]
    pub player_bar: String,
    #[serde(default)]
    pub device_playing_prefix: String,
    #[serde(default)]
    pub full_access: String,
    #[serde(default)]
    pub options_prefix: String,
    #[serde(default)]
    pub chapter_path: String,
    #[serde(default)]
    pub author_path: String,
    #[serde(default)]
    pub narrator_prefix: String,
    pub cover_label: String,
    #[serde(default)]
    pub more_chapters: String,
    #[serde(default)]
    pub description_more: String,
    #[serde(default)]
    pub description_less: String,
    pub speed_prefix: String,
    pub skip_back: String,
    pub skip_forward: String,
    pub previous: String,
    pub next: String,
    pub library_cards: Option<LibraryCards>,
    pub music: Option<MusicLabels>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Store {
    pub id: String,
    pub name: String,
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct PagedLibrary {
    pub library: String,
    /// What an address carries so that the site stays with this store wherever the home is. The site
    /// forgets it when the browser closes, so every address to its shelf or a book's page has it.
    pub region: Option<String>,
    pub shop: Option<ShopLabels>,
    pub detail_path: String,
    pub play_link: String,
    pub next_page: String,
    pub export_path: String,
    pub downloads: Option<DownloadLabels>,
    pub summary: String,
    pub artwork: String,
    pub play: String,
    pub pause: String,
    pub tracks: String,
    pub speed: String,
}

/// A shop whose shelf plays through buttons with no address, and whose player opens its chapters and
/// speeds in sheets over the page. Its editions have ten letters or digits.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ShopLabels {
    pub unavailable: String,
    /// The heading the player shows when the account is heard somewhere else.
    pub in_use: String,
    pub artwork_end: String,
    pub authors: String,
    pub narrators: String,
    pub length: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct DownloadLabels {
    pub menu: String,
    pub path: String,
    pub format_parameter: String,
    pub delivery_origin: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct LibraryCards {
    pub subtitle_prefix: String,
    pub filters: Vec<String>,
    pub empty_overlay: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct MusicLabels {
    pub album: String,
    pub playlist: String,
    pub album_labels: Vec<String>,
    pub track_path: String,
    pub artist_path: String,
    pub episode_subtitle: String,
    pub now_playing_prefix: String,
    pub shuffle: std::collections::BTreeMap<String, String>,
    pub repeat: std::collections::BTreeMap<String, String>,
}

pub(crate) fn source_id(item: &str) -> bool {
    item.len() == 22 && item.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl SavedBooks {
    pub(crate) fn origin(&self) -> &str {
        self.welcome.trim_end_matches('/')
    }

    pub(crate) fn library_address(&self) -> String {
        self.library_page(1)
    }

    /// One page of a library that is shown in pages.
    pub(crate) fn library_page(&self, number: u16) -> String {
        let Some(paged) = &self.paged else { return self.welcome.clone() };
        let page = (number > 1).then(|| format!("page={number}"));
        let query: Vec<String> = page.into_iter().chain(paged.region.clone()).collect();
        format!("{}{}{}{}", self.origin(), paged.library, if query.is_empty() { "" } else { "?" }, query.join("&"))
    }

    #[cfg(unix)]
    pub(crate) fn shop(&self) -> Option<&ShopLabels> {
        self.paged.as_ref()?.shop.as_ref()
    }

    pub(crate) fn detail_address(&self, item: &str) -> Option<String> {
        let address = self.saved_address(item)?;
        let Some(paged) = &self.paged else { return Some(address) };
        let region = paged.region.as_ref().map_or_else(String::new, |region| format!("?{region}"));
        Some(format!("{}{}{item}{region}", self.origin(), paged.detail_path))
    }

    /// The edition whose own page this address is. A site puts the title in front of its number or after it.
    #[cfg(unix)]
    pub(crate) fn detail_item<'a>(&self, address: &'a str) -> Option<&'a str> {
        let paged = self.paged.as_ref()?;
        let path = address.strip_prefix(self.origin())?.strip_prefix(&paged.detail_path)?.split(['?', '#']).next()?;
        let item = if paged.shop.is_some() { path.rsplit('/').next()? } else { path.split('-').next()? };
        self.address(item).map(|_| item)
    }

    pub(crate) fn for_site(site: &str) -> Option<Self> {
        built_in().iter().filter_map(BuiltIn::books).find(|s| s.origin() == site)
    }

    #[cfg(unix)]
    pub(crate) fn for_address(address: &str) -> Option<Self> {
        built_in().iter().filter_map(BuiltIn::books).find(|s| {
            let Some(item) = address.strip_prefix(s.origin()).and_then(|path| path.strip_prefix(&s.book_path)) else { return false };
            s.address(item).as_deref() == Some(address)
        })
    }

    pub(crate) fn address(&self, item: &str) -> Option<String> {
        let known = match &self.paged {
            Some(paged) if paged.shop.is_some() => item.len() == 10 && item.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase()),
            Some(_) => item.len() == 13 && item.bytes().all(|b| b.is_ascii_digit()),
            None => source_id(item),
        };
        known.then(|| format!("{}{path}{item}", self.origin(), path = self.book_path))
    }

    pub(crate) fn saved_address(&self, item: &str) -> Option<String> {
        if let Some((kind, id)) = item.split_once(':') {
            self.music.as_ref()?;
            return (matches!(kind, "album" | "playlist") && source_id(id)).then(|| format!("{}/{kind}/{id}", self.origin()));
        }
        self.address(item)
    }

    #[cfg(unix)]
    pub(crate) fn music_at(address: &str) -> Option<(Self, MusicLabels)> {
        built_in().iter().filter_map(BuiltIn::books).find_map(|setup| {
            let (kind, id) = address.strip_prefix(setup.origin())?.strip_prefix('/')?.split_once('/')?;
            let labels = setup.music.clone()?;
            (setup.saved_address(&format!("{kind}:{id}")).as_deref() == Some(address)).then_some((setup, labels))
        })
    }
}

pub fn built_in() -> &'static [BuiltIn] {
    &BUILT_IN
}

pub fn find(id: &str) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|built| built.id == id)
}

/// The id of the integration with this name.
pub(crate) fn named(name: &str) -> Option<&'static str> {
    BUILT_IN.iter().find(|built| built.name == name).map(|built| built.id)
}

impl BuiltIn {
    pub(crate) fn site_domain(&self) -> Option<String> {
        let definition: serde_json::Value = serde_json::from_str(self.definition).ok()?;
        definition["site_domain"].as_str().map(str::to_owned)
    }

    pub(crate) fn books(&self) -> Option<SavedBooks> {
        self.saved_books.then(|| serde_json::from_str(self.definition).ok()).flatten()
    }

    /// The stores a parent chooses from while setting it up.
    pub fn stores(&self) -> Vec<Store> {
        self.books().map(|books| books.stores).unwrap_or_default()
    }

    /// Whether the source's audio may be copied: `"files": true` in its definition. A
    /// definition without it says no, as every definition written before it did.
    pub fn files(&self) -> bool {
        serde_json::from_str::<serde_json::Value>(self.definition).is_ok_and(|def| def["files"] == true)
    }

    /// The definition as this build has it. A test checks that each one reads and is valid.
    pub fn setup(&self) -> Option<LibrarySetup> {
        serde_json::from_str(self.definition).ok()
    }
}

/// The integration Opry ships for the site this definition reads, with its definition as this
/// build has it.
pub fn of(installed: &LibrarySetup) -> Option<(&'static BuiltIn, LibrarySetup)> {
    let site = installed.origin().ok()?;
    BUILT_IN.iter().find_map(|built| {
        let setup = built.setup()?;
        (setup.origin().ok()? == site).then_some((built, setup))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_set_matches_the_embedded_definitions() {
        use sha2::{Digest, Sha256};
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("integrations/sets/{SET_REVISION}.json"));
        let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let mut actual = serde_json::Map::new();
        for built in built_in() {
            assert!(built.revision > 0);
            let digest = Sha256::digest(built.definition.as_bytes());
            let sha256 = digest.iter().map(|b| format!("{b:02x}")).collect::<String>();
            let entry = serde_json::json!({"revision":built.revision,"sha256":sha256});
            assert!(actual.insert(built.id.to_owned(), entry).is_none());
        }
        assert_eq!(manifest, serde_json::Value::Object(actual), "check integration revisions and release manifest");
    }

    #[test]
    fn every_definition_reads_is_valid_and_carries_its_own_name() {
        for built in built_in() {
            if built.direct_api {
                check_direct(built);
                continue;
            }
            if built.saved_books {
                check_saved(built);
            } else {
                let setup = built.setup().unwrap();
                assert!(setup.origin().is_ok());
                assert_eq!(setup.name, built.name);
                assert!(setup.catalog.is_some());
            }
            assert!(built.id.bytes().all(|b| b.is_ascii_lowercase()), "{} is filed under a plain word", built.id);
            assert_eq!(find(built.id).map(|found| found.name), Some(built.name));
        }
        assert!(find("nothing").is_none());
    }

    fn check_saved(built: &BuiltIn) {
        let setup = built.books().unwrap();
        assert_eq!(setup.name, built.name);
        assert!(setup.welcome.starts_with("https://"));
        let item = match &setup.paged {
            Some(paged) if paged.shop.is_some() => "B000000001",
            Some(_) => "9780000000000",
            None => "0123456789ABCDEFGHIJKL",
        };
        assert!(setup.address(item).is_some());
        assert!(setup.address("../other").is_none());
    }

    fn check_direct(built: &BuiltIn) {
        let def: serde_json::Value = serde_json::from_str(built.definition).unwrap();
        assert_eq!(def["name"], built.name);
        assert_eq!(def["playback"], "direct");
    }
    #[test]
    fn only_downloadable_sources_say_their_audio_may_be_copied() {
        let copied: Vec<&str> = built_in().iter().filter(|built| built.files()).map(|built| built.id).collect();
        assert_eq!(
            copied.into_iter().collect::<std::collections::BTreeSet<_>>(),
            [DIRECT.id, MUSIC.id, "librofm"].into_iter().collect(),
            "a source played only as live sound, or lent, is never copied"
        );
        let older = BuiltIn { definition: r#"{"name":"Old","playback":"direct"}"#, ..DIRECT };
        assert!(!older.files(), "a definition without the flag says no");
    }

    #[test]
    fn a_site_that_sends_visitors_to_their_own_country_is_held_to_its_store() {
        let (shop, plain) = (find("audible").unwrap().books().unwrap(), find("librofm").unwrap().books().unwrap());
        let hold = "ipRedirectOverride=true&overrideBaseCountry=true";
        assert_eq!(shop.library_address(), format!("https://www.audible.com/library/audiobooks?{hold}"));
        assert_eq!(shop.library_page(3), format!("https://www.audible.com/library/audiobooks?page=3&{hold}"));
        assert_eq!(shop.detail_address("B000000001").unwrap(), format!("https://www.audible.com/pd/B000000001?{hold}"));
        assert_eq!(shop.address("B000000001").unwrap(), "https://www.audible.com/webplayer?asin=B000000001");
        for wrong in ["b000000001", "B00000001", "B000000001&x=1", "9780000000000"] {
            assert!(shop.address(wrong).is_none(), "{wrong}");
        }
        assert_eq!((plain.library_page(1), plain.library_page(2)), ("https://libro.fm/user/library".into(), "https://libro.fm/user/library?page=2".into()));
        assert_eq!(plain.detail_address("9780000000000").unwrap(), "https://libro.fm/audiobooks/9780000000000");
        assert_eq!(find("audible").unwrap().stores().iter().map(|store| store.id.as_str()).collect::<Vec<_>>(), ["us"], "the one store that was tried");
        assert!(find("librofm").unwrap().stores().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_an_editions_own_page_names_it() {
        let (shop, plain) = (find("audible").unwrap().books().unwrap(), find("librofm").unwrap().books().unwrap());
        for (setup, address, item) in [
            (&shop, "https://www.audible.com/pd/Amber-Audiobook/B000000001?ref_pageloadid=x", Some("B000000001")),
            (&shop, "https://www.audible.com/pd/B000000001?ipRedirectOverride=true", Some("B000000001")),
            (&shop, "https://www.audible.de/pd/Amber-Audiobook/B000000001", None),
            (&shop, "https://www.audible.com/author/B000000001", None),
            (&plain, "https://libro.fm/audiobooks/9780000000001-amber", Some("9780000000001")),
            (&plain, "https://libro.fm/audiobooks/genre", None),
        ] {
            assert_eq!(setup.detail_item(address), item, "{address}");
        }
        assert_eq!(SavedBooks::for_address("https://www.audible.com/webplayer?asin=B000000001").map(|setup| setup.name).as_deref(), Some("Audible"));
    }

    #[test]
    fn an_older_definition_of_the_same_site_is_this_integration() {
        let built = &built_in()[0];
        let mut older = built.setup().unwrap();
        older.name = "The household's own name".into();
        older.catalog = None;
        let (found, current) = of(&older).unwrap();
        assert_eq!(found.id, built.id);
        assert_eq!(Some(current), built.setup());
        older.welcome = "https://books.test/".into();
        older.libraries = "https://books.test/find".into();
        assert!(of(&older).is_none(), "another site is not this integration");
    }
}
