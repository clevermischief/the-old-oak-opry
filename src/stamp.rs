//! A moment in time, as the state file and the private door write it.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// A moment, kept as whole seconds since 1970 and written as RFC 3339 in UTC, such as
/// `2026-11-23T12:00:00Z`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp(pub i64);

impl Stamp {
    /// The system clock's time.
    pub fn now() -> Self {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        Self(i64::try_from(secs).unwrap_or(i64::MAX))
    }

    /// Reads `YYYY-MM-DDTHH:MM:SSZ`. Anything else is refused.
    pub fn parse(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        let shape = b.len() == 20 && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':' && b[16] == b':' && b[19] == b'Z';
        if !shape {
            return None;
        }
        let num = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
        let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
        let (hour, minute, second) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
        let in_range = (1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && minute < 60 && second < 60;
        if !in_range {
            return None;
        }
        let stamp = Self(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second);
        // A day that does not exist, such as 30 February, does not survive the round trip.
        (stamp.to_string() == text).then_some(stamp)
    }

    /// Reads an ISO 8601 / RFC 3339 timestamp with optional fractional seconds and `Z` or `±HH:MM` offset.
    pub fn parse_iso(text: &str) -> Option<Self> {
        let s = text.trim();
        if s.len() < 20 {
            return None;
        }
        let prefix = s.get(..19)?;
        let base = Self::parse(&format!("{prefix}Z"))?;
        let mut tail = s.get(19..)?;
        if let Some(after_dot) = tail.strip_prefix('.') {
            tail = after_dot.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        if tail == "Z" || tail == "z" {
            return Some(base);
        }
        let sign = match tail.as_bytes().first().copied()? {
            b'+' => 1_i64,
            b'-' => -1_i64,
            _ => return None,
        };
        let tz = tail.get(1..)?;
        let (hh, mm) = tz.split_once(':')?;
        if hh.len() != 2 || mm.len() != 2 {
            return None;
        }
        let hours: i64 = hh.parse().ok()?;
        let mins: i64 = mm.parse().ok()?;
        if hours > 23 || mins > 59 {
            return None;
        }
        Some(Self(base.0 - sign * (hours * 3_600 + mins * 60)))
    }
}

impl fmt::Display for Stamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = civil_from_days(self.0.div_euclid(86_400));
        let rest = self.0.rem_euclid(86_400);
        write!(f, "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3_600, rest % 3_600 / 60, rest % 60)
    }
}

impl Serialize for Stamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Stamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| de::Error::custom("a time is written as YYYY-MM-DDTHH:MM:SSZ"))
    }
}

// Both conversions are Howard Hinnant's public-domain calendar algorithms.

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::Stamp;

    #[test]
    fn parse_iso_accepts_fractional_seconds_and_offsets() {
        let base = Stamp::parse("2026-12-19T12:00:00Z").unwrap();
        assert_eq!(Stamp::parse_iso("2026-12-19T12:00:00Z"), Some(base));
        assert_eq!(Stamp::parse_iso("2026-12-19T12:00:00.123456Z"), Some(base));
        assert_eq!(Stamp::parse_iso("2026-12-19T14:00:00+02:00"), Some(base));
        assert_eq!(Stamp::parse_iso("2026-12-19T07:00:00.5-05:00"), Some(base));
        assert_eq!(Stamp::parse_iso("not-a-timestamp"), None);
    }
}
