//! The bridge's small state file (`state.json`) and SQLite database (`opry.db`). Never sound.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::secret::Key;
use crate::stamp::Stamp;

mod apps;
pub mod db;
pub mod direct;
mod page_check;
#[cfg(unix)]
pub(crate) mod site_data;
mod speaker;
mod types;

pub use apps::App;
pub use page_check::BookPageCheck;
pub use speaker::{KeptFormat, KnownSpeaker, Proof, SpeakerFormat};
pub use types::*;

const FILE_NAME: &str = "state.json";
const VERSION: u32 = 2;

/// Everything the bridge keeps in `state.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    /// Once the parent interface uses TLS, losing environment settings must not reopen HTTP.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tls_required: bool,
    #[serde(default)]
    pub direct: direct::DirectLibrary,
    /// The private door: the opry command, Opry's pages and any controller.
    pub api_key: Key,
    /// The add-on port: roots dialling in.
    pub roots_key: Key,
    /// Shared by the household's remote streams. Existing installations receive a new key on open.
    #[serde(default)]
    pub remote_key: Key,
    /// Dedicated key for the Sound Check stream address (`/s/<check_key>/check.mp3`).
    #[serde(default)]
    pub check_key: Key,
    #[serde(default)]
    pub roots: Vec<Root>,
    #[serde(default)]
    pub branches: Vec<Branch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controllers: Vec<Controller>,
    /// Saved-book integrations installed on the default household browser pool.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub book_integrations: Vec<String>,
    /// Saved-book integrations installed on additional named browser pools, keyed by primary root ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub browser_book_integrations: BTreeMap<String, Vec<String>>,
    /// How many days of visits a parent chose to keep on the Settings page. Unset until they choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_days: Option<u32>,
    /// How many browser streams a parent chose to allow at once on the Settings page. Unset until they choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_streams: Option<u32>,
    /// Per-browser-pool stream limits chosen on the Settings page.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub browser_pool_streams: BTreeMap<String, u32>,
    /// Finished visits, oldest first, for as many days as the household keeps them.
    /// Migrated into `opry.db` on open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<Visit>,
    /// The speakers Opry has seen: their names and formats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speakers: Vec<KnownSpeaker>,
    /// The first sound check's list, read once into `speakers` and never written.
    #[serde(default, skip_serializing)]
    pub speaker_formats: Vec<SpeakerFormat>,
    /// The programs a parent let read the collection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<App>,
}

/// Reads and writes the state file in one directory.
#[derive(Clone, Debug)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    /// Loads the state in `dir`, or starts a new one with fresh keys.
    pub fn open(dir: &Path) -> io::Result<(Self, State)> {
        fs::create_dir_all(dir).map_err(|e| context("make the data directory", e))?;
        private(dir, 0o700);
        let store = Self { path: dir.join(FILE_NAME) };
        let mut state = match read(dir) {
            Ok(state) => state,
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e),
        };
        if fill(&mut state)? {
            store.save(&state)?;
        }
        Ok((store, state))
    }

    /// Replaces the state file in one step, so a crash never leaves half a file.
    pub fn save(&self, state: &State) -> io::Result<()> {
        let mut raw = serde_json::to_vec_pretty(state).map_err(|e| context("save state", io::Error::other(e)))?;
        raw.push(b'\n');
        let tmp = self.path.with_extension(format!("{:08x}.tmp", getrandom::u32().unwrap_or(0)));
        let written = write_private(&tmp, &raw).and_then(|()| fs::rename(&tmp, &self.path));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written.map_err(|e| context("save state", e))
    }
}

/// Loads the state in `dir` without changing anything.
pub fn read(dir: &Path) -> io::Result<State> {
    let raw = fs::read(dir.join(FILE_NAME)).map_err(|e| context("read state", e))?;
    let state: State = serde_json::from_slice(&raw).map_err(|e| context("read state", io::Error::new(io::ErrorKind::InvalidData, e)))?;
    if state.version != VERSION {
        let why = format!("version {} is not understood", state.version);
        return Err(context("read state", io::Error::new(io::ErrorKind::InvalidData, why)));
    }
    Ok(state)
}

/// Sets what a new state lacks. It reports whether anything changed.
fn fill(state: &mut State) -> io::Result<bool> {
    let mut changed = false;
    if state.version == 0 {
        state.version = VERSION;
        changed = true;
    }
    for key in [&mut state.api_key, &mut state.roots_key, &mut state.remote_key, &mut state.check_key] {
        if key.is_unset() {
            *key = Key::generate()?;
            changed = true;
        }
    }
    Ok(changed)
}

fn write_private(path: &Path, raw: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    private(path, 0o600);
    file.write_all(raw)?;
    file.sync_all()
}

/// Keeps a path readable by its owner only, where the system has such a thing.
#[cfg(unix)]
pub(crate) fn private(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
pub(crate) fn private(_path: &Path, _mode: u32) {}

fn context(what: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{what}: {e}"))
}
