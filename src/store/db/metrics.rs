//! Bounded time-series rollups (`metrics_1m`, `metrics_15m`, `metrics_1h`) for Admin system usage stats.

use std::io;

use rusqlite::{Row, params};

use super::Db;
use super::migrations::sql_err;
use super::models::{MetricBucket, MetricRow};

const METRIC_COLS: &str = "ts, active_streams, active_listeners, tx_bytes_per_sec, browser_lanes_used, ffmpeg_procs, dropped_pcm_bytes, rss_bytes, cpu_pct, http_req_rate, http_err_5xx, http_p95_ms, auth_failures, auth_lockouts";

fn row_to_metric(row: &Row<'_>) -> rusqlite::Result<MetricRow> {
    Ok(MetricRow {
        ts: row.get(0)?,
        active_streams: row.get(1)?,
        active_listeners: row.get(2)?,
        tx_bytes_per_sec: row.get(3)?,
        browser_lanes_used: row.get(4)?,
        ffmpeg_procs: row.get(5)?,
        dropped_pcm_bytes: row.get(6)?,
        rss_bytes: row.get(7)?,
        cpu_pct: row.get(8)?,
        http_req_rate: row.get(9)?,
        http_err_5xx: row.get(10)?,
        http_p95_ms: row.get(11)?,
        auth_failures: row.get(12)?,
        auth_lockouts: row.get(13)?,
    })
}

impl Db {
    /// Inserts or replaces one metric rollup row in the selected resolution table.
    pub fn upsert_metric(&self, bucket: MetricBucket, row: &MetricRow) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        let table = bucket.table_name();
        conn.execute(
            &format!("INSERT OR REPLACE INTO {table} ({METRIC_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)"),
            params![
                row.ts,
                row.active_streams,
                row.active_listeners,
                row.tx_bytes_per_sec,
                row.browser_lanes_used,
                row.ffmpeg_procs,
                row.dropped_pcm_bytes,
                row.rss_bytes,
                row.cpu_pct,
                row.http_req_rate,
                row.http_err_5xx,
                row.http_p95_ms,
                row.auth_failures,
                row.auth_lockouts,
            ],
        )
        .map_err(sql_err("upsert metric row"))?;
        Ok(())
    }

    /// Queries metric rows at or after `since_ts`, ordered oldest first.
    pub fn query_metrics(&self, bucket: MetricBucket, since_ts: i64) -> io::Result<Vec<MetricRow>> {
        let conn = crate::lock(&self.conn);
        let table = bucket.table_name();
        let mut stmt = conn.prepare(&format!("SELECT {METRIC_COLS} FROM {table} WHERE ts >= ?1 ORDER BY ts ASC")).map_err(sql_err("prepare query metrics"))?;
        let rows = stmt.query_map([since_ts], row_to_metric).map_err(sql_err("query metrics"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect metrics"))
    }

    /// Prunes metric rows older than `oldest_ts` from the selected resolution table.
    pub fn prune_metrics(&self, bucket: MetricBucket, oldest_ts: i64) -> io::Result<usize> {
        let conn = crate::lock(&self.conn);
        let table = bucket.table_name();
        conn.execute(&format!("DELETE FROM {table} WHERE ts < ?1"), [oldest_ts]).map_err(sql_err("prune metrics"))
    }
}
