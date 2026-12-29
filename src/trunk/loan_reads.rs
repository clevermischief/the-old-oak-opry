//! What is still to be read about each borrowed book.
use super::Trunk;
use crate::lock;

pub(crate) struct LoanRead {
    pub id: String,
    pub title: String,
    /// Its page has not given a cover and a description.
    pub bare: bool,
    pub contents: bool,
}

impl Trunk {
    /// The books on loan: those never read first, then the ones read longest ago.
    pub(crate) fn loan_reads(&self, root_id: &str) -> Vec<LoanRead> {
        let st = lock(&self.inner.state);
        let Some((site, catalog)) = st.roots.get(root_id).and_then(|r| Some((r.def.library.as_ref()?.origin().ok()?, r.def.catalog.as_ref()?))) else {
            return Vec::new();
        };
        let mut books: Vec<_> = st
            .branches
            .values()
            .filter_map(|b| {
                let edition = b.def.book.as_ref()?.editions.first()?;
                (edition.site == site && catalog.audiobooks.iter().any(|l| l.recording == edition.item)).then_some((b, edition))
            })
            .collect();
        books.sort_by_key(|(b, e)| (e.page_check.as_ref().map(|c| c.checked), b.def.label.clone()));
        books
            .into_iter()
            .map(|(b, e)| LoanRead {
                id: b.def.id.clone(),
                title: b.def.label.clone(),
                bare: e.details.cover.is_none() || e.details.description.is_none(),
                contents: !e.chapters.is_empty(),
            })
            .collect()
    }
}
