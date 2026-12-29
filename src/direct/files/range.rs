//! One range of a file, as a caller asks for it (`Range: bytes=a-b`, `a-` or `-n`) and as a
//! server answers it (`Content-Range: bytes a-b/size`).

/// A range as it was asked for, before the file's size is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Range {
    /// From byte `a` to byte `b` inclusive, or to the end.
    From(u64, Option<u64>),
    /// The last `n` bytes.
    Last(u64),
}

impl Range {
    /// Reads one range. `None` for anything else, several ranges among them.
    pub(crate) fn read(header: &str) -> Option<Self> {
        let spec = header.trim().strip_prefix("bytes=")?.trim();
        if spec.contains(',') {
            return None;
        }
        let (from, to) = spec.split_once('-')?;
        let number = |text: &str| text.trim().parse::<u64>().ok();
        match (from.trim().is_empty(), to.trim().is_empty()) {
            (true, false) => Some(Self::Last(number(to)?)),
            (false, true) => Some(Self::From(number(from)?, None)),
            (false, false) => Some(Self::From(number(from)?, Some(number(to)?))),
            (true, true) => None,
        }
    }

    /// The first and last byte it covers in a file of `size` bytes, or `None` when it covers none.
    pub(crate) fn within(self, size: u64) -> Option<(u64, u64)> {
        let last = size.checked_sub(1)?;
        match self {
            Self::From(from, to) if from <= last && to.is_none_or(|to| to >= from) => Some((from, to.map_or(last, |to| to.min(last)))),
            Self::Last(n) if n > 0 => Some((size.saturating_sub(n), last)),
            _ => None,
        }
    }
}

/// A server's `Content-Range`: first byte, last byte, whole size.
pub(super) fn given(header: &str) -> Option<(u64, u64, u64)> {
    let (span, size) = header.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (from, to) = span.split_once('-')?;
    Some((from.parse().ok()?, to.parse().ok()?, size.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_range_is_read_and_met_within_the_file() {
        let met = |header: &str, size| Range::read(header).and_then(|range| range.within(size));
        assert_eq!(met("bytes=0-1023", 4000), Some((0, 1023)));
        assert_eq!(met("bytes=1000-", 4000), Some((1000, 3999)));
        assert_eq!(met("bytes=-500", 4000), Some((3500, 3999)));
        assert_eq!(met("bytes=-9000", 4000), Some((0, 3999)), "more than the file is the whole file");
        assert_eq!(met("bytes=3000-9999", 4000), Some((3000, 3999)), "an end past the file is its end");
        for unmet in ["bytes=4000-", "bytes=10-5", "bytes=-0", "bytes=0-1,5-6", "lines=0-1", "bytes=x-1", "bytes=-"] {
            assert_eq!(met(unmet, 4000), None, "{unmet}");
        }
        assert_eq!(met("bytes=0-", 0), None, "an empty file has no range");
        assert_eq!(given("bytes 0-1023/4000"), Some((0, 1023, 4000)));
        assert_eq!(given("bytes */4000"), None);
    }
}
