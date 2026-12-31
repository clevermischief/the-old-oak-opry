//! Admin system usage metrics collector, quantile math (median / p95 / peak), and report builder.

pub mod routes;
pub mod sampler;
mod sys;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::lock;
use crate::stamp::Stamp;
use crate::store::db::{Db, MetricBucket, MetricRow};

/// Supported Admin System Usage lookback windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatsWindow {
    #[serde(rename = "24h")]
    Hours24,
    #[serde(rename = "7d")]
    Days7,
    #[serde(rename = "30d")]
    Days30,
}

impl StatsWindow {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "24h" => Some(Self::Hours24),
            "7d" => Some(Self::Days7),
            "30d" => Some(Self::Days30),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hours24 => "24h",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
        }
    }

    pub fn bucket(self) -> MetricBucket {
        match self {
            Self::Hours24 => MetricBucket::OneMinute,
            Self::Days7 => MetricBucket::FifteenMinutes,
            Self::Days30 => MetricBucket::OneHour,
        }
    }

    pub fn duration_secs(self) -> i64 {
        match self {
            Self::Hours24 => 86_400,
            Self::Days7 => 7 * 86_400,
            Self::Days30 => 30 * 86_400,
        }
    }
}

/// Summary statistics for one metric across the selected window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub current: Option<f64>,
    pub median: Option<f64>,
    pub p95: Option<f64>,
    pub peak: Option<f64>,
}

/// One sparkline point `(timestamp_epoch_secs, value)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SparkPoint {
    pub ts: i64,
    pub v: f64,
}

/// Complete Admin System Usage payload returned by `GET /api/v1/stats`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StatsReport {
    pub window: String,
    pub enabled: bool,
    pub samples: usize,
    pub generated_at: Stamp,
    pub active_streams: Summary,
    pub active_listeners: Summary,
    pub tx_kbps: Summary,
    pub browser_lanes_used: Summary,
    pub ffmpeg_procs: Summary,
    pub dropped_pcm_bytes: Summary,
    pub rss_mb: Summary,
    pub cpu_pct: Summary,
    pub http_req_rate: Summary,
    pub http_err_5xx: Summary,
    pub http_p95_ms: Summary,
    pub auth_failures: Summary,
    pub auth_lockouts: Summary,
    pub series: SparkSeries,
}

/// Lightweight sparkline time series for phone-first inline SVG charts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SparkSeries {
    pub active_streams: Vec<SparkPoint>,
    pub tx_kbps: Vec<SparkPoint>,
    pub rss_mb: Vec<SparkPoint>,
    pub http_p95_ms: Vec<SparkPoint>,
}

/// Shared runtime counters fed by HTTP middleware, auth service, and streams.
#[derive(Clone)]
pub struct Collector {
    enabled: Arc<AtomicBool>,
    http_requests: Arc<AtomicU64>,
    http_5xx: Arc<AtomicU64>,
    http_latencies_ms: Arc<Mutex<Vec<f64>>>,
    auth_failures: Arc<AtomicU64>,
    auth_lockouts: Arc<AtomicU64>,
    proc_sampler: Arc<sys::ProcessSampler>,
}

impl Default for Collector {
    fn default() -> Self {
        Self::new(true, Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)))
    }
}

impl Collector {
    pub fn new(enabled: bool, auth_failures: Arc<AtomicU64>, auth_lockouts: Arc<AtomicU64>) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            http_requests: Arc::new(AtomicU64::new(0)),
            http_5xx: Arc::new(AtomicU64::new(0)),
            http_latencies_ms: Arc::new(Mutex::new(Vec::new())),
            auth_failures,
            auth_lockouts,
            proc_sampler: Arc::new(sys::ProcessSampler::default()),
        }
    }

    /// Whether usage is being sampled now.
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Starts or stops sampling. What was counted while it was off, or before it stopped, is dropped.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
        let _ = self.take_interval();
    }

    /// Records one completed HTTP request's status class and latency (never logs paths or PII).
    pub fn record_http(&self, status: u16, elapsed_ms: f64) {
        if !self.enabled() {
            return;
        }
        self.http_requests.fetch_add(1, Ordering::Relaxed);
        if status >= 500 {
            self.http_5xx.fetch_add(1, Ordering::Relaxed);
        }
        let mut guard = lock(&self.http_latencies_ms);
        if guard.len() < 512 {
            guard.push(elapsed_ms.max(0.0));
        }
    }

    pub(crate) fn take_interval(&self) -> (u64, u64, f64, u64, u64, Option<f64>, Option<f64>) {
        let reqs = self.http_requests.swap(0, Ordering::Relaxed);
        let errs = self.http_5xx.swap(0, Ordering::Relaxed);
        let latencies = std::mem::take(&mut *lock(&self.http_latencies_ms));
        let p95 = percentile(&latencies, 0.95).unwrap_or(0.0);
        let fails = self.auth_failures.swap(0, Ordering::Relaxed);
        let locks = self.auth_lockouts.swap(0, Ordering::Relaxed);
        let (rss, cpu) = self.proc_sampler.sample();
        (reqs, errs, p95, fails, locks, rss, cpu)
    }
}

/// Where a super admin's own choice is kept. It wins over the installation's setting.
const CHOICE: &str = "metrics_choice";

/// What a super admin chose on the Settings page, if anyone has chosen.
pub fn chosen(db: &Db) -> Option<bool> {
    match db.meta_get(CHOICE).ok().flatten()?.as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Takes a super admin's choice. Turning sampling off erases every rollup kept so far.
pub fn choose(db: &Db, collector: &Collector, on: bool) -> std::io::Result<()> {
    db.meta_set(CHOICE, if on { "on" } else { "off" })?;
    collector.set_enabled(on);
    if !on {
        for bucket in [MetricBucket::OneMinute, MetricBucket::FifteenMinutes, MetricBucket::OneHour] {
            db.prune_metrics(bucket, i64::MAX)?;
        }
    }
    Ok(())
}

/// Computes `(current, median, p95, peak)` from ordered sample values (oldest first).
pub fn summarize(values: &[f64]) -> Summary {
    let clean: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if clean.is_empty() {
        return Summary::default();
    }
    let current = clean.last().copied().map(round2);
    let peak = clean.iter().copied().reduce(f64::max).map(round2);
    let median = percentile(&clean, 0.50).map(round2);
    let p95 = percentile(&clean, 0.95).map(round2);
    Summary { current, median, p95, peak }
}

/// Computes an exact linear-interpolated percentile (`q` in `0.0..=1.0`).
pub fn percentile(values: &[f64], q: f64) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    Some(sorted[lo] + frac * (sorted[hi] - sorted[lo]))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn downsample(points: Vec<SparkPoint>, max_points: usize) -> Vec<SparkPoint> {
    if points.len() <= max_points || max_points == 0 {
        return points;
    }
    let step = (points.len() as f64) / (max_points as f64);
    (0..max_points)
        .map(|i| {
            let idx = ((i as f64 * step).floor() as usize).min(points.len() - 1);
            points[idx].clone()
        })
        .collect()
}

/// Builds a `StatsReport` from `opry.db` for the requested window (`24h`, `7d`, `30d`).
pub fn build_report(db: &Db, enabled: bool, window: StatsWindow, now: Stamp) -> StatsReport {
    let since = now.0 - window.duration_secs();
    let rows: Vec<MetricRow> = db.query_metrics(window.bucket(), since).unwrap_or_default();
    let extract = |f: fn(&MetricRow) -> f64| -> Vec<f64> { rows.iter().map(f).collect() };
    let extract_opt = |f: fn(&MetricRow) -> Option<f64>| -> Vec<f64> { rows.iter().filter_map(f).collect() };
    let tx_kbps_vals: Vec<f64> = rows.iter().map(|r| r.tx_bytes_per_sec * 8.0 / 1000.0).collect();
    let rss_mb_vals: Vec<f64> = rows.iter().filter_map(|r| r.rss_bytes.map(|b| b / (1024.0 * 1024.0))).collect();

    let series = SparkSeries {
        active_streams: downsample(rows.iter().map(|r| SparkPoint { ts: r.ts, v: round2(r.active_streams) }).collect(), 60),
        tx_kbps: downsample(rows.iter().map(|r| SparkPoint { ts: r.ts, v: round2(r.tx_bytes_per_sec * 8.0 / 1000.0) }).collect(), 60),
        rss_mb: downsample(rows.iter().filter_map(|r| r.rss_bytes.map(|b| SparkPoint { ts: r.ts, v: round2(b / (1024.0 * 1024.0)) })).collect(), 60),
        http_p95_ms: downsample(rows.iter().map(|r| SparkPoint { ts: r.ts, v: round2(r.http_p95_ms) }).collect(), 60),
    };

    StatsReport {
        window: window.as_str().to_owned(),
        enabled,
        samples: rows.len(),
        generated_at: now,
        active_streams: summarize(&extract(|r| r.active_streams)),
        active_listeners: summarize(&extract(|r| r.active_listeners)),
        tx_kbps: summarize(&tx_kbps_vals),
        browser_lanes_used: summarize(&extract(|r| r.browser_lanes_used)),
        ffmpeg_procs: summarize(&extract(|r| r.ffmpeg_procs)),
        dropped_pcm_bytes: summarize(&extract(|r| r.dropped_pcm_bytes)),
        rss_mb: summarize(&rss_mb_vals),
        cpu_pct: summarize(&extract_opt(|r| r.cpu_pct)),
        http_req_rate: summarize(&extract(|r| r.http_req_rate)),
        http_err_5xx: summarize(&extract(|r| r.http_err_5xx)),
        http_p95_ms: summarize(&extract(|r| r.http_p95_ms)),
        auth_failures: summarize(&extract(|r| r.auth_failures)),
        auth_lockouts: summarize(&extract(|r| r.auth_lockouts)),
        series,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_and_summarize_compute_exact_median_p95_and_peak() {
        let vals = vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0];
        let s = summarize(&vals);
        assert_eq!(s.current, Some(100.0));
        assert_eq!(s.median, Some(55.0));
        assert_eq!(s.p95, Some(95.5));
        assert_eq!(s.peak, Some(100.0));
        assert_eq!(summarize(&[]), Summary::default());
    }
}
