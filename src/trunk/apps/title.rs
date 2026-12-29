//! One title as a connected app is told of it, in the shapes of the media-catalog contract.

use serde::Serialize;

use super::catalog::Listener;
use crate::stamp::Stamp;
use crate::store::BookDetails;

/// What a title's source says about it beyond its name and credits. Each is left out when the source does not say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct About {
    /// When the household added it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_at: Option<Stamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl About {
    /// `first_seen` stands in for a source that gives no date, as it does in Collection.
    pub(super) fn of(details: &BookDetails, first_seen: Option<Stamp>) -> Self {
        Self {
            added_at: details.added_at.or(first_seen),
            series: details.series.clone(),
            year: details.year.clone(),
            genres: details.genres.clone(),
            tags: details.tags.clone(),
        }
    }
}

/// One title.
#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub id: String,
    pub source: String,
    pub kind: &'static str,
    pub title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub narrators: Vec<String>,
    #[serde(flatten)]
    pub about: About,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_precision: Option<&'static str>,
    pub availability: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub availability_reason: Option<&'static str>,
    pub cover: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub listeners: Vec<Listener>,
    pub layouts: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts_count: Option<usize>,
    /// This key may copy its files. Absent is no.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub files: bool,
}

/// One chapter or track, counted from one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Part {
    pub number: usize,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u32>,
}

/// One title with what its own page says about it.
#[derive(Clone, Debug, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub item: Item,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
    /// The library server holds this title's chapters; the door asks it. Never sent.
    #[serde(skip)]
    pub ask_library: bool,
}

impl Detail {
    /// Fills in what the library server said: each chapter's title and where it starts.
    pub fn with_chapters(mut self, chapters: &[(String, f64)]) -> Self {
        let whole = self.item.duration_seconds.map(f64::from);
        let ends = chapters.iter().skip(1).map(|(_, start)| Some(*start)).chain([whole]);
        let length = |start: f64, end: Option<f64>| end.map(|end| (end - start).max(0.0).round() as u32);
        self.parts = (1..)
            .zip(chapters.iter().zip(ends))
            .map(|(number, ((title, start), end))| Part { number, title: title.clone(), duration_seconds: length(*start, end) })
            .collect();
        if !self.parts.is_empty() {
            self.item.parts_count = Some(self.parts.len());
        }
        self
    }
}
