//! Correlation IDs, uniform API response headers, and per-caller rate limiting.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::header::{CACHE_CONTROL, HeaderName, HeaderValue, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS};
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;

use crate::net::Peer;

/// Response and optional caller header carrying the safe correlation ID.
pub const HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// Attaches a safe correlation ID to the tracing span and response header.
pub async fn attach(request: Request, next: Next) -> Response {
    let id = caller_id(&request).unwrap_or_else(generate_id);
    let span = tracing::info_span!("request", req_id = %id);
    let mut response = next.run(request).instrument(span).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(HEADER, value);
    }
    response
}

/// Applies uniform no-sniff, no-store and referrer-policy headers to JSON/control API responses.
pub async fn api_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.entry(X_CONTENT_TYPE_OPTIONS).or_insert_with(|| HeaderValue::from_static("nosniff"));
    headers.entry(CACHE_CONTROL).or_insert_with(|| HeaderValue::from_static("no-store"));
    headers.entry(REFERRER_POLICY).or_insert_with(|| HeaderValue::from_static("no-referrer"));
    response
}

/// Extracts the caller's peer IP when `ConnectInfo<Peer>` is present, or loopback in socketless unit tests.
pub fn peer_ip(request: &Request) -> IpAddr {
    request.extensions().get::<axum::extract::ConnectInfo<Peer>>().map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |info| info.0.0.ip().to_canonical())
}

fn caller_id(request: &Request) -> Option<String> {
    let raw = request.headers().get(&HEADER)?.to_str().ok()?.trim();
    if !raw.is_empty() && raw.len() <= 32 && raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) { Some(raw.to_owned()) } else { None }
}

fn generate_id() -> String {
    static FALLBACK_SEQ: AtomicU64 = AtomicU64::new(1);
    let n = getrandom::u64().unwrap_or_else(|_| FALLBACK_SEQ.fetch_add(1, Ordering::Relaxed));
    format!("{n:016x}")
}

/// Sliding-window per-IP rate limiter for authentication failures and sensitive writes.
#[derive(Clone, Debug)]
pub struct RateLimiter {
    max_requests: usize,
    window: Duration,
    hits: Arc<Mutex<HashMap<IpAddr, VecDeque<Instant>>>>,
}

impl RateLimiter {
    pub fn new(max_requests: usize, window: Duration) -> Self {
        Self { max_requests, window, hits: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// Records one attempt for `ip` and reports whether it stays within the budget.
    pub fn allow(&self, ip: IpAddr, now: Instant) -> bool {
        let mut table = crate::lock(&self.hits);
        if table.len() > 256 {
            table.retain(|_, q| q.back().is_some_and(|t| now.saturating_duration_since(*t) < self.window));
        }
        let entries = table.entry(ip).or_default();
        while entries.front().is_some_and(|t| now.saturating_duration_since(*t) >= self.window) {
            entries.pop_front();
        }
        if entries.len() >= self.max_requests {
            return false;
        }
        entries.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn rate_limiter_blocks_after_budget_and_recovers_after_window() {
        let limiter = RateLimiter::new(2, Duration::from_secs(60));
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5));
        let start = Instant::now();
        assert!(limiter.allow(ip, start));
        assert!(limiter.allow(ip, start + Duration::from_secs(10)));
        assert!(!limiter.allow(ip, start + Duration::from_secs(20)));
        assert!(limiter.allow(ip, start + Duration::from_secs(61)));
    }
}
