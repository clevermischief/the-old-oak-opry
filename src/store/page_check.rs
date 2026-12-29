use super::{BookDetails, Stamp};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Description,
    Authors,
    Narrators,
    Cover,
    Duration,
    Edition,
    Chapters,
}

fn fields(details: &BookDetails) -> BTreeSet<Field> {
    [
        (Field::Description, details.description.is_some()),
        (Field::Authors, !details.authors.is_empty()),
        (Field::Narrators, !details.narrators.is_empty()),
        (Field::Cover, details.cover.is_some()),
        (Field::Duration, details.seconds.is_some()),
        (Field::Edition, details.edition.is_some()),
        (Field::Chapters, !details.chapter_list.is_empty()),
    ]
    .into_iter()
    .filter_map(|(field, present)| present.then_some(field))
    .collect()
}

/// Compare reads of the same edition. The baseline contains field names only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookPageCheck {
    pub checked: Stamp,
    pub last_verified: Option<Stamp>,
    pub page_unverified: bool,
    pub missing: BTreeSet<Field>,
    expected: BTreeSet<Field>,
}

impl BookPageCheck {
    pub(crate) fn observe(&mut self, now: Stamp, reading: Option<&BookDetails>) {
        self.checked = now;
        self.page_unverified = reading.is_none();
        if let Some(details) = reading {
            let seen = fields(details);
            self.missing = self.expected.difference(&seen).copied().collect();
            self.expected.extend(seen);
            if self.missing.is_empty() {
                self.last_verified = Some(now);
            }
        }
    }

    pub(crate) fn baseline(previous: &BookDetails, saved_book: bool) -> Self {
        let mut expected = fields(previous);
        // The Loans shelf and a playing media clock can also supply these values.
        if !saved_book {
            expected.remove(&Field::Authors);
            expected.remove(&Field::Cover);
        }
        if !previous.approximate {
            expected.remove(&Field::Duration);
        }
        if saved_book {
            expected.insert(Field::Chapters);
        }
        Self { checked: Stamp::default(), last_verified: None, page_unverified: false, missing: BTreeSet::new(), expected }
    }

    pub(crate) fn needs_attention(&self) -> bool {
        self.page_unverified || !self.missing.is_empty()
    }
}
