//! Files connected apps asked Opry to copy, in `opry.db`. Kept as long as visits are.

use std::io;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::Db;
use super::migrations::sql_err;
use crate::stamp::Stamp;

/// Asking again within this long is the same request.
const SAME_REQUEST: i64 = 1800;

/// A table of its own, added beside the others. An older Opry ignores it, so it does not raise the
/// schema version, which would stop that older Opry from opening the file after a rollback.
const TABLE: &str = "CREATE TABLE IF NOT EXISTS activity_downloads (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    app_id TEXT NOT NULL, app TEXT NOT NULL, item TEXT NOT NULL, title TEXT NOT NULL, source TEXT NOT NULL,
    state TEXT NOT NULL, asked INTEGER NOT NULL, changed INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS activity_downloads_changed ON activity_downloads (changed);";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    /// Others are ahead of it, or the browser is busy.
    Waiting,
    Downloading,
    Done,
    Failed,
    /// The app stopped asking, lost its permission, or Opry restarted.
    Stopped,
}

impl DownloadState {
    fn word(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Downloading => "downloading",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    fn read(word: &str) -> Self {
        [Self::Waiting, Self::Downloading, Self::Done, Self::Failed].into_iter().find(|state| state.word() == word).unwrap_or(Self::Stopped)
    }
}

/// One title an app asked for: who asked, what for, and how it went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Download {
    /// The app's id, which tells two apps of one name apart.
    #[serde(skip)]
    pub app_id: String,
    /// What a parent calls the app.
    pub app: String,
    pub item: String,
    pub title: String,
    pub source: String,
    pub state: DownloadState,
    pub asked: Stamp,
    pub changed: Stamp,
}

fn row(row: &Row<'_>) -> rusqlite::Result<Download> {
    Ok(Download {
        app_id: row.get(0)?,
        app: row.get(1)?,
        item: row.get(2)?,
        title: row.get(3)?,
        source: row.get(4)?,
        state: DownloadState::read(&row.get::<_, String>(5)?),
        asked: Stamp(row.get(6)?),
        changed: Stamp(row.get(7)?),
    })
}

/// Makes the table, and closes what an earlier run left open.
pub(super) fn prepare(conn: &Connection) -> io::Result<()> {
    conn.execute_batch(TABLE).map_err(sql_err("prepare downloads"))?;
    conn.execute("UPDATE activity_downloads SET state = 'stopped' WHERE state IN ('waiting', 'downloading')", []).map_err(sql_err("close old downloads"))?;
    Ok(())
}

impl Db {
    /// Moves a request on, or begins one.
    pub fn note_download(&self, now: &Download) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        let open: Option<i64> = conn
            .query_row(
                "SELECT id FROM activity_downloads WHERE app_id = ?1 AND item = ?2 AND (state IN ('waiting', 'downloading') OR changed >= ?3) ORDER BY id DESC LIMIT 1",
                params![now.app_id, now.item, now.changed.0 - SAME_REQUEST],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err("find download"))?;
        match open {
            Some(id) => conn.execute("UPDATE activity_downloads SET state = ?1, changed = ?2 WHERE id = ?3", params![now.state.word(), now.changed.0, id]),
            None => conn.execute(
                "INSERT INTO activity_downloads (app_id, app, item, title, source, state, asked, changed) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![now.app_id, now.app, now.item, now.title, now.source, now.state.word(), now.asked.0, now.changed.0],
            ),
        }
        .map_err(sql_err("write download"))?;
        Ok(())
    }

    /// The latest requests, newest first.
    pub fn list_downloads(&self, limit: u32) -> io::Result<Vec<Download>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare("SELECT app_id, app, item, title, source, state, asked, changed FROM activity_downloads ORDER BY asked DESC, id DESC LIMIT ?1")
            .map_err(sql_err("prepare list downloads"))?;
        let rows = stmt.query_map([limit], row).map_err(sql_err("query downloads"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect downloads"))
    }
}
