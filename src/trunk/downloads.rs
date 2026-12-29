//! What connected apps asked Opry to copy: the app, the title and how it went, shown on the
//! Activity page for as many days as visits are kept. Never logged.

use super::{State, Trunk};
use crate::lock;
pub use crate::store::db::{Download, DownloadState};

/// The most the page is sent.
const SHOWN: u32 = 200;

impl Trunk {
    /// Notes a request or how it went. Nothing is noted when the household keeps no history.
    pub(crate) fn note_download(&self, app_id: &str, item: &str, state: DownloadState) {
        let now = self.inner.clock.wall();
        let noted = {
            let st = lock(&self.inner.state);
            let (Some(app), Some((title, source))) = (st.apps.get(app_id), st.title_and_source(item)) else { return };
            if st.activity.days() == 0 {
                return;
            }
            Download { app_id: app_id.to_owned(), app: app.label.clone(), item: item.to_owned(), title, source, state, asked: now, changed: now }
        };
        if self.inner.db.note_download(&noted).is_err() {
            tracing::warn!("a download could not be noted on the Activity page");
        }
        self.inner.notify();
    }

    pub(super) fn downloads(&self, days: u32) -> Vec<Download> {
        if days == 0 { Vec::new() } else { self.inner.db.list_downloads(SHOWN).unwrap_or_default() }
    }

    /// Whether no title is starting and no sync is reading, so that a tab may be opened for a moment.
    #[cfg(unix)]
    pub(crate) fn browser_settled(&self) -> bool {
        lock(&self.inner.state).browser_settled()
    }
}

impl State {
    #[cfg(unix)]
    fn browser_settled(&self) -> bool {
        let starting = |root: &super::Root| root.browser.chore || root.browser.selection.as_ref().is_some_and(|title| title.current.is_none());
        !self.roots.values().any(starting)
    }
}
