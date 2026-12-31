//! Periodic metrics sampler and bounded 1m / 15m / 1h rollup writer into `opry.db`.

use std::time::Duration;

use super::Collector;
use crate::stamp::Stamp;
use crate::store::db::{Db, MetricBucket, MetricRow};
use crate::trunk::Trunk;

const SAMPLE_INTERVAL_SECS: u64 = 60;
const RETAIN_1M_SECS: i64 = 86_400;
const RETAIN_15M_SECS: i64 = 7 * 86_400;
const RETAIN_1H_SECS: i64 = 30 * 86_400;

/// Captures one 60-second system usage snapshot and writes bounded 1m / 15m / 1h rollups.
pub fn sample_once(trunk: &Trunk, collector: &Collector, now: Stamp) {
    if !collector.enabled() {
        return;
    }
    let act = trunk.activity();
    let active_streams = act.playing.len() as f64;
    let active_listeners = act.now.len() as f64;
    let total_kbps: f64 = act.playing.iter().flat_map(|s| s.speakers.iter()).filter_map(|sp| sp.kbps).map(f64::from).sum();
    let tx_bytes_per_sec = total_kbps * 1000.0 / 8.0;
    let browser_lanes_used = f64::from(trunk.streams().in_use);
    let ffmpeg_procs = active_streams;
    let (reqs, errs, p95_ms, fails, locks, rss_bytes, cpu_pct) = collector.take_interval();

    let bucket_1m = align(now.0, MetricBucket::OneMinute.width_secs());
    let row_1m = MetricRow {
        ts: bucket_1m,
        active_streams,
        active_listeners,
        tx_bytes_per_sec,
        browser_lanes_used,
        ffmpeg_procs,
        dropped_pcm_bytes: 0.0,
        rss_bytes,
        cpu_pct,
        http_req_rate: reqs as f64 / SAMPLE_INTERVAL_SECS as f64,
        http_err_5xx: errs as f64,
        http_p95_ms: p95_ms,
        auth_failures: fails as f64,
        auth_lockouts: locks as f64,
    };

    let db = trunk.db();
    let _ = db.upsert_metric(MetricBucket::OneMinute, &row_1m);
    rollup_bucket(db, MetricBucket::OneMinute, MetricBucket::FifteenMinutes, now.0);
    rollup_bucket(db, MetricBucket::FifteenMinutes, MetricBucket::OneHour, now.0);

    let _ = db.prune_metrics(MetricBucket::OneMinute, now.0 - RETAIN_1M_SECS);
    let _ = db.prune_metrics(MetricBucket::FifteenMinutes, now.0 - RETAIN_15M_SECS);
    let _ = db.prune_metrics(MetricBucket::OneHour, now.0 - RETAIN_1H_SECS);
}

fn align(ts: i64, width: i64) -> i64 {
    ts - ts.rem_euclid(width)
}

fn rollup_bucket(db: &Db, src: MetricBucket, dst: MetricBucket, now_ts: i64) {
    let bucket_ts = align(now_ts, dst.width_secs());
    let rows = db.query_metrics(src, bucket_ts).unwrap_or_default();
    let in_bucket: Vec<&MetricRow> = rows.iter().filter(|r| r.ts >= bucket_ts && r.ts < bucket_ts + dst.width_secs()).collect();
    if in_bucket.is_empty() {
        return;
    }
    let max_of = |f: fn(&MetricRow) -> f64| in_bucket.iter().map(|r| f(r)).reduce(f64::max).unwrap_or(0.0);
    let sum_of = |f: fn(&MetricRow) -> f64| in_bucket.iter().map(|r| f(r)).sum::<f64>();
    let avg_of = |f: fn(&MetricRow) -> f64| sum_of(f) / (in_bucket.len() as f64);
    let max_opt = |f: fn(&MetricRow) -> Option<f64>| in_bucket.iter().filter_map(|r| f(r)).reduce(f64::max);

    let rolled = MetricRow {
        ts: bucket_ts,
        active_streams: max_of(|r| r.active_streams),
        active_listeners: max_of(|r| r.active_listeners),
        tx_bytes_per_sec: max_of(|r| r.tx_bytes_per_sec),
        browser_lanes_used: max_of(|r| r.browser_lanes_used),
        ffmpeg_procs: max_of(|r| r.ffmpeg_procs),
        dropped_pcm_bytes: sum_of(|r| r.dropped_pcm_bytes),
        rss_bytes: max_opt(|r| r.rss_bytes),
        cpu_pct: max_opt(|r| r.cpu_pct),
        http_req_rate: avg_of(|r| r.http_req_rate),
        http_err_5xx: sum_of(|r| r.http_err_5xx),
        http_p95_ms: max_of(|r| r.http_p95_ms),
        auth_failures: sum_of(|r| r.auth_failures),
        auth_lockouts: sum_of(|r| r.auth_lockouts),
    };
    let _ = db.upsert_metric(dst, &rolled);
}

/// Runs the periodic metrics sampler until the trunk closes. While sampling is off a tick
/// does nothing, so a super admin can turn it on without a restart.
pub async fn run(trunk: Trunk, collector: Collector) {
    sample_once(&trunk, &collector, Stamp::now());
    let mut tick = tokio::time::interval(Duration::from_secs(SAMPLE_INTERVAL_SECS));
    tick.tick().await;
    loop {
        tick.tick().await;
        if trunk.is_closed() {
            return;
        }
        sample_once(&trunk, &collector, Stamp::now());
    }
}
