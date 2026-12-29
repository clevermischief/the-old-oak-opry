//! Core persistent data shapes kept in `state.json`.

use serde::{Deserialize, Serialize};

use super::page_check::BookPageCheck;
use crate::secret::Key;
use crate::stamp::Stamp;

/// How sound arrives at a root. A kind never names a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A phone, tablet or computer sends sound to it, as to a speaker in its own list.
    Receiver,
    Browser,
    Tone,
}

impl Kind {
    /// The word used in the state file, the private door and the commands.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Receiver => "receiver",
            Self::Browser => "browser",
            Self::Tone => "tone",
        }
    }

    /// Reads a kind from a word.
    pub fn parse(word: &str) -> Option<Self> {
        [Self::Receiver, Self::Browser, Self::Tone].into_iter().find(|k| k.as_str() == word)
    }
}

/// One sound source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Root {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub enabled: bool,
    pub created_at: Stamp,
    /// Installed library integration for the household browser, supplied at installation or from a phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<LibrarySetup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<LoanCatalog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_issue: Option<CatalogIssue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogPage {
    Cards,
    Loans,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogIssue {
    pub page: CatalogPage,
    pub checked: Stamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibrarySetup {
    pub name: String,
    pub welcome: String,
    pub libraries: String,
    pub loan_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<CatalogRoutes>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogRoutes {
    pub cards: String,
    pub loans: String,
    pub journey_path: String,
    /// The checkout row joins the listening reference and recording ID with a hyphen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checkout_includes_recording: bool,
    /// The page that shows the library now in use, with its own logo. Read only when the cards
    /// page draws no logo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_page: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioLoan {
    pub checkout: String,
    pub recording: String,
    pub title: String,
    pub due: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_path: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub library: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

/// Bibliographic information verified for one audio edition. Artwork is a bounded JPEG thumbnail.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookDetails {
    /// Source-ordered chapters on a player which supplies individual durations and no book offsets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chapter_list: Vec<ChapterEntry>,
    #[serde(default)]
    pub approximate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    pub authors: Vec<String>,
    pub narrators: Vec<String>,
    pub seconds: Option<u32>,
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_source: Option<CoverSource>,
    /// What the book's own page says about it, as plain paragraphs with a blank line between them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub description_complete: bool,
    /// When this title was added to the upstream library server, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<Stamp>,
    /// Publisher or server genres/categories (separate from user-assigned tags).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    /// Custom tags from the upstream library server (e.g. household/shelf tags).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Series label when supplied (e.g. "Series Name #2").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    /// Release or publication year when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    /// Optional subtype such as `"album"` or `"playlist"` for music items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl BookDetails {
    pub(crate) fn update(&mut self, mut details: Self) {
        if !details.chapter_list.is_empty() {
            for (previous, next) in self.chapter_list.iter().zip(&mut details.chapter_list) {
                if previous.label != next.label {
                    break;
                }
                next.duration_seconds = next.duration_seconds.or(previous.duration_seconds);
            }
            self.chapter_list = details.chapter_list;
        }
        if !details.authors.is_empty() {
            self.authors = details.authors;
        }
        if !details.narrators.is_empty() {
            self.narrators = details.narrators;
        }
        // The library lists a length to the hour. One the player's own clock gave is kept over that.
        let rounder = details.approximate && !self.approximate && self.seconds.is_some();
        if details.seconds.is_some() && !rounder {
            self.seconds = details.seconds;
            self.approximate = details.approximate;
        }
        if details.edition.is_some() {
            self.edition = details.edition;
        }
        if details.cover.is_some() {
            self.cover = details.cover;
            self.cover_source = details.cover_source;
        }
        if details.description.is_some() {
            self.description = details.description;
            self.description_complete = details.description_complete;
        }
        self.merge_catalog_fields(details.added_at, details.genres, details.tags, (details.series, details.year, details.kind));
    }

    fn merge_catalog_fields(
        &mut self,
        added_at: Option<Stamp>,
        genres: Vec<String>,
        tags: Vec<String>,
        extra: (Option<String>, Option<String>, Option<String>),
    ) {
        if added_at.is_some() {
            self.added_at = added_at;
        }
        if !genres.is_empty() {
            self.genres = genres;
        }
        if !tags.is_empty() {
            self.tags = tags;
        }
        if extra.0.is_some() {
            self.series = extra.0;
        }
        if extra.1.is_some() {
            self.year = extra.1;
        }
        if extra.2.is_some() {
            self.kind = extra.2;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverSource {
    Library,
    Page,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterEntry {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finished: bool,
}

#[cfg(test)]
mod chapter_metadata_tests {
    use super::*;

    #[test]
    fn a_finished_chapter_keeps_its_verified_length_when_the_source_hides_it() {
        let mut saved = BookDetails {
            chapter_list: vec![ChapterEntry { label: "Chapter One".into(), duration_seconds: Some(420), finished: false }],
            ..Default::default()
        };
        saved.update(BookDetails {
            chapter_list: vec![ChapterEntry { label: "Chapter One".into(), duration_seconds: None, finished: true }],
            ..Default::default()
        });
        assert_eq!(saved.chapter_list[0].duration_seconds, Some(420));
        assert!(saved.chapter_list[0].finished);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chapter {
    pub label: String,
    pub start_seconds: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edition {
    /// Numbered library page where the signed-in browser offered this recording's files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_page: Option<u16>,
    /// When the library last said this recording has no single file to copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_files: Option<Stamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_check: Option<BookPageCheck>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<Chapter>,
    pub site: String,
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_copy: Option<String>,
    pub details: BookDetails,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<Music>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Music {
    pub tracks: Vec<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_count: Option<usize>,
}

impl Music {
    pub(crate) fn length(&self) -> Option<u32> {
        if self.tracks.is_empty() || self.listed_count.is_some_and(|count| count != self.tracks.len()) {
            return None;
        }
        self.tracks.iter().try_fold(0u32, |total, track| total.checked_add(track.seconds?))
    }
}

#[derive(Default, Deserialize)]
pub(crate) struct SavedItem {
    /// The numbered library page its row is on, where the library has pages.
    #[serde(default)]
    pub page: Option<u16>,
    pub item: String,
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub narrators: Vec<String>,
    #[serde(default)]
    pub cover: Option<String>,
    /// When the household added it, where its library says.
    #[serde(default)]
    pub added_at: Option<Stamp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub item: String,
    pub title: String,
    pub artists: Vec<String>,
    pub seconds: Option<u32>,
    pub playable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub episode: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Book {
    pub editions: Vec<Edition>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanChanges {
    pub added: usize,
    pub removed: usize,
    pub due_changed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanCatalog {
    /// Number of audiobook checkouts with readable artwork on this particular Loans page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_covers: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub card_colors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<CatalogLibrary>,
    pub checked: Stamp,
    pub library: String,
    pub total: usize,
    pub audiobooks: Vec<AudioLoan>,
    pub changes: LoanChanges,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_art: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogLibrary {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<String>,
    pub name: String,
    pub total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
}

/// One stream address. Its key is the secret part of the address.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Branch {
    pub id: String,
    pub root_id: String,
    pub label: String,
    pub key: Key,
    pub created_at: Stamp,
    /// The speaker a parent picked to play this address, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<SpeakerPick>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<Book>,
}

/// A program that can start speakers, added by a parent. It answers the
/// speaker-controller contract; Opry never learns what kind of speakers it has.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Controller {
    pub id: String,
    pub name: String,
    /// Where the contract's calls go, such as `http://10.0.0.2:8080/api/v1`. No trailing slash.
    pub base: String,
    /// The key the controller issued to Opry. It limits what Opry may do there.
    pub key: Key,
    pub created_at: Stamp,
}

/// One speaker of one controller, as a parent picked it for an address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerPick {
    pub controller: String,
    /// The controller's own id for the speaker. Opry does not read anything into it.
    pub id: String,
    /// The controller's name for it, kept so the page can show it while the controller is away.
    pub name: String,
}

/// One listener's finished stay on an address. It says who listened and when, never what
/// was heard beyond the address's own name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visit {
    pub branch_id: String,
    /// The address's name when the listener left.
    pub label: String,
    /// The source's name when the listener left.
    pub source: String,
    /// The listener's address on the home network.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// What a parent called that speaker when the visit ended, if they had named it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub speaker: String,
    pub began: Stamp,
    pub ended: Stamp,
}
