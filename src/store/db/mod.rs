//! Embedded SQLite database (`opry.db`) for accounts, groups, sessions, speaker grants,
//! activity history, and Admin system usage metrics.

mod activity;
mod auth;
mod downloads;
mod groups;
mod metrics;
mod migrations;
mod models;
mod speakers;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, backup::Backup};

use crate::lock;

pub(crate) use auth::{AccountChange, Sessions};
pub use downloads::{Download, DownloadState};
pub use migrations::CURRENT_SCHEMA_VERSION;
pub use models::{
    CredentialKind, DEFAULT_GROUP_ID, DEFAULT_GROUP_NAME, GroupRecord, GroupRole, MembershipRecord, MetricBucket, MetricRow, MfaFactorRecord, MfaKind,
    SessionRecord, UserRecord,
};

const DB_FILE_NAME: &str = "opry.db";

/// Thread-safe handle to `opry.db` (or an in-memory SQLite database in unit tests).
pub struct Db {
    path: Option<PathBuf>,
    conn: Mutex<Connection>,
}

impl Db {
    /// Opens or initializes `opry.db` in `dir`, running integrity checks and forward-only migrations.
    pub fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir).map_err(|e| io::Error::new(e.kind(), format!("make the data directory: {e}")))?;
        crate::store::private(dir, 0o700);
        let path = dir.join(DB_FILE_NAME);
        let mut conn = Connection::open(&path).map_err(migrations::sql_err("open opry.db"))?;
        crate::store::private(&path, 0o600);
        migrations::prepare(&mut conn, true)?;
        Ok(Self { path: Some(path), conn: Mutex::new(conn) })
    }

    /// Creates an isolated in-memory database with the full v1 schema (for tests).
    pub fn in_memory() -> io::Result<Self> {
        let mut conn = Connection::open_in_memory().map_err(migrations::sql_err("open in-memory opry.db"))?;
        migrations::prepare(&mut conn, false)?;
        Ok(Self { path: None, conn: Mutex::new(conn) })
    }

    /// Returns the filesystem path of `opry.db`, if file-backed.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Creates a consistent online backup of `opry.db` to `dest` using SQLite's backup API.
    pub fn backup_to(&self, dest: &Path) -> io::Result<()> {
        let src = lock(&self.conn);
        let mut dst = Connection::open(dest).map_err(migrations::sql_err("open backup destination"))?;
        crate::store::private(dest, 0o600);
        let backup = Backup::new(&src, &mut dst).map_err(migrations::sql_err("initialize backup"))?;
        backup.run_to_completion(100, Duration::from_millis(10), None).map_err(migrations::sql_err("run online backup"))
    }

    /// Reads one key from the `meta` table.
    pub fn meta_get(&self, key: &str) -> io::Result<Option<String>> {
        let conn = lock(&self.conn);
        match conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| row.get(0)) {
            Ok(val) => Ok(Some(val)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(migrations::sql_err("read meta")(e)),
        }
    }

    /// Sets one key in the `meta` table.
    pub fn meta_set(&self, key: &str, value: &str) -> io::Result<()> {
        let conn = lock(&self.conn);
        conn.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", [key, value]).map_err(migrations::sql_err("write meta"))?;
        Ok(())
    }

    /// Forgets some keys of the `meta` table.
    pub fn meta_forget(&self, keys: &[&str]) -> io::Result<()> {
        let conn = lock(&self.conn);
        for key in keys {
            conn.execute("DELETE FROM meta WHERE key = ?1", [key]).map_err(migrations::sql_err("forget meta"))?;
        }
        Ok(())
    }

    /// Returns the current SQLite `user_version`.
    pub fn schema_version(&self) -> io::Result<u32> {
        let conn = lock(&self.conn);
        conn.query_row("PRAGMA user_version;", [], |row| row.get(0)).map_err(migrations::sql_err("read schema version"))
    }
}
