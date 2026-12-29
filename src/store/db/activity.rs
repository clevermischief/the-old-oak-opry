//! Finished Activity visit storage in `opry.db`, honoring the household retention policy.

use std::io;

use rusqlite::{Row, params};

use super::Db;
use super::migrations::sql_err;
use crate::stamp::Stamp;
use crate::store::Visit;

const DAY: i64 = 86_400;
const LEGACY_MIGRATED_KEY: &str = "legacy_activity_migrated";

/// A stored visit paired with its optional household group tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredVisit {
    pub visit: Visit,
    pub group_id: Option<String>,
}

fn row_to_visit(row: &Row<'_>) -> rusqlite::Result<StoredVisit> {
    Ok(StoredVisit {
        visit: Visit {
            branch_id: row.get(0)?,
            label: row.get(1)?,
            source: row.get(2)?,
            from: row.get(3)?,
            speaker: row.get(4)?,
            began: Stamp(row.get(6)?),
            ended: Stamp(row.get(7)?),
        },
        group_id: row.get(5)?,
    })
}

impl Db {
    /// Imports legacy `state.json` visits into `opry.db` once, idempotently.
    pub fn migrate_legacy_visits(&self, visits: &[Visit]) -> io::Result<bool> {
        if self.meta_get(LEGACY_MIGRATED_KEY)?.is_some() {
            return Ok(false);
        }
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction().map_err(sql_err("start legacy activity migration"))?;
        for visit in visits {
            tx.execute(
                "INSERT INTO activity_visits (branch_id, label, source, from_addr, speaker, group_id, began, ended) VALUES (?1,?2,?3,?4,?5,NULL,?6,?7)",
                params![visit.branch_id, visit.label, visit.source, visit.from, visit.speaker, visit.began.0, visit.ended.0],
            )
            .map_err(sql_err("insert migrated visit"))?;
        }
        tx.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')", [LEGACY_MIGRATED_KEY]).map_err(sql_err("mark legacy activity migrated"))?;
        tx.commit().map_err(sql_err("commit legacy activity migration"))?;
        Ok(!visits.is_empty())
    }

    /// Inserts one finished visit into `opry.db`.
    pub fn insert_visit(&self, visit: &Visit, group_id: Option<&str>) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute(
            "INSERT INTO activity_visits (branch_id, label, source, from_addr, speaker, group_id, began, ended) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![visit.branch_id, visit.label, visit.source, visit.from, visit.speaker, group_id, visit.began.0, visit.ended.0],
        )
        .map_err(sql_err("insert visit"))?;
        Ok(())
    }

    /// Lists stored visits, oldest first, bounded to `limit` most recent rows.
    pub fn list_visits(&self, limit: usize) -> io::Result<Vec<StoredVisit>> {
        let conn = crate::lock(&self.conn);
        let cap = i64::try_from(limit).unwrap_or(1000);
        let mut stmt = conn
            .prepare("SELECT branch_id, label, source, from_addr, speaker, group_id, began, ended FROM (SELECT id, branch_id, label, source, from_addr, speaker, group_id, began, ended FROM activity_visits ORDER BY ended DESC, id DESC LIMIT ?1) ORDER BY ended ASC, id ASC")
            .map_err(sql_err("prepare list visits"))?;
        let rows = stmt.query_map([cap], row_to_visit).map_err(sql_err("query visits"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect visits"))
    }

    /// Prunes visits older than `days` (or deletes all visits when `days == 0`), keeping at most `most`.
    pub fn prune_visits(&self, days: u32, now: Stamp, most: usize) -> io::Result<usize> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction().map_err(sql_err("start prune visits"))?;
        let removed = if days == 0 {
            tx.execute("DELETE FROM activity_downloads", []).map_err(sql_err("clear all downloads"))?;
            tx.execute("DELETE FROM activity_visits", []).map_err(sql_err("clear all visits"))?
        } else {
            let oldest = now.0 - i64::from(days) * DAY;
            tx.execute("DELETE FROM activity_downloads WHERE changed < ?1", [oldest]).map_err(sql_err("prune old downloads"))?;
            let by_age = tx.execute("DELETE FROM activity_visits WHERE ended < ?1", [oldest]).map_err(sql_err("prune old visits"))?;
            let cap = i64::try_from(most).unwrap_or(1000);
            let by_cap = tx
                .execute("DELETE FROM activity_visits WHERE id NOT IN (SELECT id FROM activity_visits ORDER BY ended DESC, id DESC LIMIT ?1)", [cap])
                .map_err(sql_err("cap visits"))?;
            by_age + by_cap
        };
        tx.commit().map_err(sql_err("commit prune visits"))?;
        Ok(removed)
    }
}
