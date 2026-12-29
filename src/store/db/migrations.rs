//! Forward-only versioned SQLite migrations and fail-closed schema validation for `opry.db`.

use std::io;

use rusqlite::Connection;

use super::models::{DEFAULT_GROUP_ID, DEFAULT_GROUP_NAME};
use crate::stamp::Stamp;

/// Current schema version stored in `PRAGMA user_version`.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    display_name TEXT NOT NULL,
    email TEXT,
    email_verified INTEGER NOT NULL DEFAULT 0,
    is_super_admin INTEGER NOT NULL DEFAULT 0,
    credential_kind TEXT NOT NULL,
    credential_hash TEXT,
    external_provider TEXT,
    external_subject TEXT,
    disabled INTEGER NOT NULL DEFAULT 0,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    external_names TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS group_memberships (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    PRIMARY KEY (user_id, group_id)
);

CREATE TABLE IF NOT EXISTS group_browsers (
    group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    browser_id TEXT NOT NULL,
    PRIMARY KEY (group_id, browser_id)
);

CREATE TABLE IF NOT EXISTS group_direct_accounts (
    group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    account_id TEXT NOT NULL,
    PRIMARY KEY (group_id, account_id)
);

CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    label TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(user_id);
CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);

CREATE TABLE IF NOT EXISTS mfa_factors (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    label TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mfa_user ON mfa_factors(user_id);

CREATE TABLE IF NOT EXISTS speaker_grants (
    speaker_key TEXT NOT NULL,
    group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    PRIMARY KEY (speaker_key, group_id)
);
CREATE INDEX IF NOT EXISTS idx_speaker_grants_group ON speaker_grants(group_id);

CREATE TABLE IF NOT EXISTS activity_visits (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    branch_id TEXT NOT NULL,
    label TEXT NOT NULL,
    source TEXT NOT NULL,
    from_addr TEXT NOT NULL DEFAULT '',
    speaker TEXT NOT NULL DEFAULT '',
    group_id TEXT,
    began INTEGER NOT NULL,
    ended INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_activity_ended ON activity_visits(ended DESC);
CREATE INDEX IF NOT EXISTS idx_activity_group ON activity_visits(group_id);

CREATE TABLE IF NOT EXISTS metrics_1m (
    ts INTEGER PRIMARY KEY,
    active_streams REAL NOT NULL,
    active_listeners REAL NOT NULL,
    tx_bytes_per_sec REAL NOT NULL,
    browser_lanes_used REAL NOT NULL,
    ffmpeg_procs REAL NOT NULL,
    dropped_pcm_bytes REAL NOT NULL,
    rss_bytes REAL,
    cpu_pct REAL,
    http_req_rate REAL NOT NULL,
    http_err_5xx REAL NOT NULL,
    http_p95_ms REAL NOT NULL,
    auth_failures REAL NOT NULL,
    auth_lockouts REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS metrics_15m (
    ts INTEGER PRIMARY KEY,
    active_streams REAL NOT NULL,
    active_listeners REAL NOT NULL,
    tx_bytes_per_sec REAL NOT NULL,
    browser_lanes_used REAL NOT NULL,
    ffmpeg_procs REAL NOT NULL,
    dropped_pcm_bytes REAL NOT NULL,
    rss_bytes REAL,
    cpu_pct REAL,
    http_req_rate REAL NOT NULL,
    http_err_5xx REAL NOT NULL,
    http_p95_ms REAL NOT NULL,
    auth_failures REAL NOT NULL,
    auth_lockouts REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS metrics_1h (
    ts INTEGER PRIMARY KEY,
    active_streams REAL NOT NULL,
    active_listeners REAL NOT NULL,
    tx_bytes_per_sec REAL NOT NULL,
    browser_lanes_used REAL NOT NULL,
    ffmpeg_procs REAL NOT NULL,
    dropped_pcm_bytes REAL NOT NULL,
    rss_bytes REAL,
    cpu_pct REAL,
    http_req_rate REAL NOT NULL,
    http_err_5xx REAL NOT NULL,
    http_p95_ms REAL NOT NULL,
    auth_failures REAL NOT NULL,
    auth_lockouts REAL NOT NULL
);
"#;

/// Applies pragmas, checks integrity, verifies schema version, and runs pending migrations.
pub(super) fn prepare(conn: &mut Connection, file_backed: bool) -> io::Result<()> {
    let journal = if file_backed { "PRAGMA journal_mode = WAL;" } else { "PRAGMA journal_mode = MEMORY;" };
    conn.execute_batch(&format!("{journal} PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;"))
        .map_err(sql_err("configure database"))?;
    let integrity: String = conn.query_row("PRAGMA quick_check;", [], |row| row.get(0)).map_err(sql_err("check database integrity"))?;
    if integrity != "ok" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("database integrity check failed: {integrity}")));
    }
    let version: u32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0)).map_err(sql_err("read database schema version"))?;
    if version > CURRENT_SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("opry.db schema version {version} is newer than this version of Opry supports ({CURRENT_SCHEMA_VERSION})"),
        ));
    }
    if version < 1 {
        apply_v1(conn)?;
    }
    super::downloads::prepare(conn)?;
    seed_default_group(conn)?;
    Ok(())
}

fn apply_v1(conn: &mut Connection) -> io::Result<()> {
    let tx = conn.transaction().map_err(sql_err("start v1 migration"))?;
    tx.execute_batch(SCHEMA_V1).map_err(sql_err("apply v1 schema"))?;
    tx.execute_batch(&format!("PRAGMA user_version = {CURRENT_SCHEMA_VERSION};")).map_err(sql_err("set schema version"))?;
    tx.commit().map_err(sql_err("commit v1 migration"))
}

fn seed_default_group(conn: &mut Connection) -> io::Result<()> {
    let seeded: Option<String> = conn.query_row("SELECT value FROM meta WHERE key = 'default_group_seeded'", [], |row| row.get(0)).ok();
    if seeded.is_some() {
        return Ok(());
    }
    let tx = conn.transaction().map_err(sql_err("seed default group"))?;
    tx.execute(
        "INSERT OR IGNORE INTO groups (id, name, external_names, created_at) VALUES (?1, ?2, '[]', ?3)",
        rusqlite::params![DEFAULT_GROUP_ID, DEFAULT_GROUP_NAME, Stamp::now().0],
    )
    .map_err(sql_err("insert default group"))?;
    tx.execute("INSERT OR IGNORE INTO group_browsers (group_id, browser_id) VALUES (?1, ?2)", rusqlite::params![DEFAULT_GROUP_ID, crate::browser::ROOT])
        .map_err(sql_err("attach default browser"))?;
    tx.execute("INSERT OR REPLACE INTO meta (key, value) VALUES ('default_group_seeded', '1')", []).map_err(sql_err("mark default group seeded"))?;
    tx.commit().map_err(sql_err("commit default group seed"))
}

pub(super) fn sql_err(what: &'static str) -> impl FnOnce(rusqlite::Error) -> io::Error {
    move |e| io::Error::new(io::ErrorKind::InvalidData, format!("{what}: {e}"))
}
