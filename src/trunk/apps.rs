//! The programs a parent let read the collection. Each has a label, a key Opry issued
//! and the sources it may see. The trunk keeps them and answers what each may read; the
//! catalog door is where they call. Nothing here names another product.

mod catalog;
mod parts;
mod sessions;
mod title;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{Error, Trunk};
use crate::lock;
use crate::secret::Key;
use crate::stamp::Stamp;
use crate::store::App;

pub use catalog::{Cover, Listener, Refused, Source, Stream};
pub use parts::{PER_PART, PartName};
pub(in crate::trunk) use sessions::stream_id;
pub use sessions::{Clock, Command, Driver, Playing};
pub use title::{Detail, Item, Part};

const MAX_LABEL: usize = 80;
const MAX_APPS: usize = 8;
const MAX_SOURCES: usize = 16;
const MAX_SOURCE_ID: usize = 64;

/// A connected app as the pages see it. Never its key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppView {
    pub id: String,
    pub label: String,
    /// The sources it may see. None is every source.
    pub sources: Option<Vec<String>>,
    /// The household groups it may see. None is every group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,
    /// Whether it may see what is playing now.
    #[serde(default)]
    pub sessions: bool,
    /// Whether it may copy files.
    #[serde(default)]
    pub files: bool,
    /// Whether it may report listening.
    #[serde(default)]
    pub listening: bool,
    /// Whether it may control what is playing.
    #[serde(default)]
    pub controls: bool,
    pub created_at: Stamp,
}

impl From<&App> for AppView {
    fn from(app: &App) -> Self {
        Self {
            id: app.id.clone(),
            label: app.label.clone(),
            sources: app.sources.clone(),
            groups: app.groups.clone(),
            sessions: app.sessions,
            files: app.files,
            listening: app.listening,
            controls: app.controls,
            created_at: app.created_at,
        }
    }
}

/// The grants a parent switches on and off for an app, each its own. `None` leaves one as it was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Switches {
    pub sessions: Option<bool>,
    pub files: Option<bool>,
    pub listening: Option<bool>,
    pub controls: Option<bool>,
}

/// What a key allows, once the catalog door has matched it.
#[derive(Clone, Debug)]
pub struct Grant {
    /// The app's id, for a log line. Its label is a parent's own words and is never logged.
    pub app: String,
    sources: Option<BTreeSet<String>>,
    /// The household groups this grant may see (None = all groups).
    pub(super) groups: Option<BTreeSet<String>>,
    /// Whether it may see what is playing now.
    pub sessions: bool,
    /// Whether it may copy files.
    pub files: bool,
    /// Whether it may report listening.
    pub listening: bool,
    /// Whether it may control what is playing.
    pub controls: bool,
}

impl Grant {
    /// What Opry's own pages may see: every source. They copy nothing and report nothing.
    pub fn everything() -> Self {
        Self { app: String::new(), sources: None, groups: None, sessions: true, files: false, listening: false, controls: false }
    }

    fn sees(&self, source: &str) -> bool {
        self.sources.as_ref().is_none_or(|allowed| allowed.contains(source))
    }

    /// Returns the restricted group set for this app grant, or `None` when unrestricted.
    pub fn groups(&self) -> Option<&BTreeSet<String>> {
        self.groups.as_ref()
    }
}

impl Trunk {
    /// The apps a parent added, oldest first.
    pub fn apps(&self) -> Vec<AppView> {
        let st = lock(&self.inner.state);
        let mut all: Vec<&App> = st.apps.values().collect();
        all.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        all.into_iter().map(AppView::from).collect()
    }

    /// Adds an app and returns its key. The key is given this once: the pages never show it again.
    pub fn add_app(&self, label: &str, sources: Option<Vec<String>>) -> Result<(AppView, Key), Error> {
        let (label, sources) = (checked_label(label)?, checked_sources(sources)?);
        let random = |e: std::io::Error| Error::Internal(e.to_string());
        let key = Key::generate().map_err(random)?;
        let id = format!("a{:08x}", getrandom::u32().map_err(|e| Error::Internal(e.to_string()))?);
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        if st.apps.len() >= MAX_APPS {
            return Err(Error::Invalid(format!("Opry takes at most {MAX_APPS} connected apps")));
        }
        if st.apps.contains_key(&id) {
            return Err(Error::Cannot("That id is taken. Try again.".into()));
        }
        let def = App {
            id: id.clone(),
            label,
            key: key.clone(),
            sources,
            groups: None,
            sessions: false,
            files: false,
            listening: false,
            controls: false,
            created_at: inner.clock.wall(),
        };
        let view = AppView::from(&def);
        st.apps.insert(id.clone(), def);
        if let Err(e) = inner.save(&st) {
            st.apps.remove(&id);
            return Err(e);
        }
        tracing::info!(app = %id, "a connected app was added");
        inner.notify();
        Ok((view, key))
    }

    /// Renames an app and sets what it may see: which sources, and each grant a parent
    /// switches (a switch left `None` stays as it was). Its key stays the same.
    pub fn change_app(&self, id: &str, label: &str, sources: Option<Vec<String>>, switches: Switches) -> Result<AppView, Error> {
        let (label, sources) = (checked_label(label)?, checked_sources(sources)?);
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let app = st.apps.get_mut(id).ok_or_else(|| no_app(id))?;
        let old = app.clone();
        (app.label, app.sources) = (label, sources);
        app.sessions = switches.sessions.unwrap_or(old.sessions);
        app.files = switches.files.unwrap_or(old.files);
        app.listening = switches.listening.unwrap_or(old.listening);
        app.controls = switches.controls.unwrap_or(old.controls);
        let view = AppView::from(&*app);
        if let Err(e) = inner.save(&st) {
            st.apps.insert(id.to_owned(), old);
            return Err(e);
        }
        tracing::info!(app = id, "a connected app was changed");
        inner.notify();
        Ok(view)
    }

    /// Removes an app. Its key stops working at once; addresses it was given keep playing.
    pub fn remove_app(&self, id: &str) -> Result<(), Error> {
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let def = st.apps.remove(id).ok_or_else(|| no_app(id))?;
        if let Err(e) = inner.save(&st) {
            st.apps.insert(id.to_owned(), def);
            return Err(e);
        }
        tracing::info!(app = id, "a connected app was removed");
        inner.notify();
        Ok(())
    }

    /// What a candidate key allows, if it is an app's key. Every key is compared, so a wrong
    /// one takes as long as a right one.
    pub fn grant_for(&self, candidate: &str) -> Option<Grant> {
        let st = lock(&self.inner.state);
        let mut found = None;
        for app in st.apps.values() {
            if app.key.matches(candidate) {
                found = Some(app);
            }
        }
        found.map(|app| Grant {
            app: app.id.clone(),
            sources: app.sources.as_ref().map(|ids| ids.iter().cloned().collect()),
            groups: app.groups.as_ref().map(|ids| ids.iter().cloned().collect()),
            sessions: app.sessions,
            files: app.files,
            listening: app.listening,
            controls: app.controls,
        })
    }
}

fn checked_label(label: &str) -> Result<String, Error> {
    let label = label.trim();
    if label.is_empty() || label.len() > MAX_LABEL || label.chars().any(char::is_control) {
        return Err(Error::Invalid(format!("a connected app needs a name of at most {MAX_LABEL} characters")));
    }
    Ok(label.to_owned())
}

/// A list of source ids, sorted and without repeats. None is every source.
fn checked_sources(sources: Option<Vec<String>>) -> Result<Option<Vec<String>>, Error> {
    let Some(sources) = sources else { return Ok(None) };
    let plain = |id: &String| !id.is_empty() && id.len() <= MAX_SOURCE_ID && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b));
    if sources.is_empty() || sources.len() > MAX_SOURCES || !sources.iter().all(plain) {
        return Err(Error::Invalid(format!("choose every source, or between 1 and {MAX_SOURCES} of them")));
    }
    Ok(Some(sources.into_iter().collect::<BTreeSet<_>>().into_iter().collect()))
}

fn no_app(id: &str) -> Error {
    Error::NotFound(format!("no connected app called {id:?}"))
}
