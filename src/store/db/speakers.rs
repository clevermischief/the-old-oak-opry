//! Canonical speaker-to-group grants stored in `opry.db`.
//!
//! A speaker is identified globally by its canonical key (LAN IP address or `ctrl:<controller>:<id>`)
//! so two groups never create duplicate entries for the same physical speaker.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use super::Db;
use super::migrations::sql_err;

impl Db {
    /// Replaces the set of groups granted access to `speaker_key`.
    pub fn set_speaker_grants(&self, speaker_key: &str, group_ids: &[String]) -> io::Result<()> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction().map_err(sql_err("start set_speaker_grants"))?;
        tx.execute("DELETE FROM speaker_grants WHERE speaker_key = ?1", [speaker_key]).map_err(sql_err("clear speaker grants"))?;
        for group_id in group_ids {
            tx.execute("INSERT OR IGNORE INTO speaker_grants (speaker_key, group_id) VALUES (?1, ?2)", [speaker_key, group_id])
                .map_err(sql_err("insert speaker grant"))?;
        }
        tx.commit().map_err(sql_err("commit set_speaker_grants"))
    }

    /// Grants one group access to `speaker_key`.
    pub fn grant_speaker(&self, speaker_key: &str, group_id: &str) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute("INSERT OR IGNORE INTO speaker_grants (speaker_key, group_id) VALUES (?1, ?2)", [speaker_key, group_id])
            .map_err(sql_err("grant speaker"))?;
        Ok(())
    }

    /// Revokes one group's access to `speaker_key`.
    pub fn revoke_speaker(&self, speaker_key: &str, group_id: &str) -> io::Result<bool> {
        let conn = crate::lock(&self.conn);
        let rows =
            conn.execute("DELETE FROM speaker_grants WHERE speaker_key = ?1 AND group_id = ?2", [speaker_key, group_id]).map_err(sql_err("revoke speaker"))?;
        Ok(rows > 0)
    }

    /// Removes all grants for a forgotten speaker.
    pub fn forget_speaker_grants(&self, speaker_key: &str) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute("DELETE FROM speaker_grants WHERE speaker_key = ?1", [speaker_key]).map_err(sql_err("forget speaker grants"))?;
        Ok(())
    }

    /// Lists all group IDs granted access to `speaker_key`.
    pub fn groups_for_speaker(&self, speaker_key: &str) -> io::Result<Vec<String>> {
        let conn = crate::lock(&self.conn);
        let mut stmt =
            conn.prepare("SELECT group_id FROM speaker_grants WHERE speaker_key = ?1 ORDER BY group_id ASC").map_err(sql_err("prepare speaker groups"))?;
        let rows = stmt.query_map([speaker_key], |r| r.get(0)).map_err(sql_err("query speaker groups"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect speaker groups"))
    }

    /// Returns a map from `speaker_key` to its granted `group_id`s.
    pub fn all_speaker_grants(&self) -> io::Result<BTreeMap<String, BTreeSet<String>>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn.prepare("SELECT speaker_key, group_id FROM speaker_grants").map_err(sql_err("prepare all speaker grants"))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(sql_err("query all speaker grants"))?;
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for pair in rows {
            let (speaker_key, group_id) = pair.map_err(sql_err("read speaker grant row"))?;
            out.entry(speaker_key).or_default().insert(group_id);
        }
        Ok(out)
    }
}
