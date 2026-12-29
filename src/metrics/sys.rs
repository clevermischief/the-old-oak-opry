//! Pure-Rust process resource sampler (RSS memory & CPU %) reading `/proc/self/*` on Linux.
//! Returns `(None, None)` cleanly on non-Linux hosts without `unsafe` or native bindings.

use std::sync::Mutex;
use std::time::Instant;

use crate::lock;

/// Stateful process CPU/RSS reader that computes CPU% from monotonic deltas.
#[derive(Default)]
pub struct ProcessSampler {
    prev: Mutex<Option<(u64, Instant)>>,
}

impl ProcessSampler {
    /// Returns `(rss_bytes, cpu_pct)` for the current trunk process.
    pub fn sample(&self) -> (Option<f64>, Option<f64>) {
        #[cfg(target_os = "linux")]
        {
            let rss = read_linux_rss_bytes();
            let cpu = read_linux_cpu_ticks().and_then(|ticks| {
                let now = Instant::now();
                let mut guard = lock(&self.prev);
                let pct = guard.and_then(|(prev_ticks, prev_at)| {
                    let elapsed = now.saturating_duration_since(prev_at).as_secs_f64();
                    if elapsed < 0.1 || ticks < prev_ticks {
                        return None;
                    }
                    // Standard Linux USER_HZ is 100 ticks/sec.
                    let cpu_secs = (ticks - prev_ticks) as f64 / 100.0;
                    Some((cpu_secs / elapsed * 100.0).clamp(0.0, 10_000.0))
                });
                *guard = Some((ticks, now));
                pct
            });
            (rss, cpu)
        }
        #[cfg(not(target_os = "linux"))]
        {
            drop(lock(&self.prev));
            (None, None)
        }
    }
}

#[cfg(target_os = "linux")]
fn read_linux_rss_bytes() -> Option<f64> {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kb = rest.split_whitespace().next()?.parse::<f64>().ok()?;
                return Some(kb * 1024.0);
            }
        }
    }
    std::fs::read_to_string("/sys/fs/cgroup/memory.current").ok()?.trim().parse::<f64>().ok()
}

#[cfg(target_os = "linux")]
fn read_linux_cpu_ticks() -> Option<u64> {
    let raw = std::fs::read_to_string("/proc/self/stat").ok()?;
    let after_comm = raw.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    // Fields after `)`: state(0), ppid(1), ..., utime(11), stime(12).
    let utime = fields.get(11)?.parse::<u64>().ok()?;
    let stime = fields.get(12)?.parse::<u64>().ok()?;
    Some(utime.saturating_add(stime))
}
