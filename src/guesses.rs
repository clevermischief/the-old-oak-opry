//! Slows down a caller that keeps trying wrong stream addresses.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::lock;

/// Wrong addresses a caller may try in one window before it is turned away.
const ALLOWED: u32 = 20;
/// How long a window lasts, and how long a caller is then turned away.
const WINDOW: Duration = Duration::from_secs(60);
/// Callers remembered at once. Past this the oldest are forgotten.
const REMEMBERED: usize = 1024;

/// Counts wrong addresses by caller. A speaker that has its key never gets near the limit.
#[derive(Default)]
pub struct Guesses {
    callers: Mutex<HashMap<IpAddr, Tally>>,
}

#[derive(Clone, Copy)]
struct Tally {
    since: Instant,
    wrong: u32,
}

impl Guesses {
    /// Notes a wrong address from a caller.
    pub fn wrong(&self, who: IpAddr) {
        self.wrong_at(who, Instant::now());
    }

    /// Reports whether a caller is turned away right now.
    pub fn blocked(&self, who: IpAddr) -> bool {
        self.blocked_at(who, Instant::now())
    }

    pub(crate) fn wrong_at(&self, who: IpAddr, now: Instant) {
        let mut callers = lock(&self.callers);
        if callers.len() >= REMEMBERED && !callers.contains_key(&who) {
            callers.retain(|_, tally| now.saturating_duration_since(tally.since) < WINDOW * 2);
            if callers.len() >= REMEMBERED {
                callers.clear();
            }
        }
        let tally = callers.entry(who).or_insert(Tally { since: now, wrong: 0 });
        if now.saturating_duration_since(tally.since) >= WINDOW && tally.wrong < ALLOWED {
            *tally = Tally { since: now, wrong: 0 };
        }
        tally.wrong = tally.wrong.saturating_add(1);
        if tally.wrong == ALLOWED {
            tally.since = now; // the time away starts now
            tracing::warn!(caller = %who, "a caller kept trying wrong stream addresses and is turned away for a minute");
        }
    }

    pub(crate) fn blocked_at(&self, who: IpAddr, now: Instant) -> bool {
        let mut callers = lock(&self.callers);
        let Some(tally) = callers.get(&who).copied() else { return false };
        if tally.wrong < ALLOWED {
            return false;
        }
        if now.saturating_duration_since(tally.since) >= WINDOW {
            callers.remove(&who);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{ALLOWED, Guesses, WINDOW};
    use std::net::IpAddr;
    use std::time::{Duration, Instant};

    #[test]
    fn a_caller_that_keeps_guessing_is_turned_away_for_a_while() {
        let g = Guesses::default();
        let who: IpAddr = "10.0.0.9".parse().unwrap();
        let other: IpAddr = "10.0.0.10".parse().unwrap();
        let start = Instant::now();
        for _ in 0..ALLOWED - 1 {
            g.wrong_at(who, start);
        }
        assert!(!g.blocked_at(who, start), "turned away before the limit");
        g.wrong_at(who, start);
        assert!(g.blocked_at(who, start + Duration::from_secs(30)));
        assert!(!g.blocked_at(other, start), "another caller was turned away too");
        assert!(!g.blocked_at(who, start + WINDOW), "still turned away after the time away");
    }

    #[test]
    fn a_few_wrong_addresses_spread_out_never_add_up() {
        let g = Guesses::default();
        let who: IpAddr = "10.0.0.9".parse().unwrap();
        let start = Instant::now();
        for minute in 0..100u64 {
            g.wrong_at(who, start + Duration::from_secs(minute * 61));
            assert!(!g.blocked_at(who, start + Duration::from_secs(minute * 61)));
        }
    }
}
