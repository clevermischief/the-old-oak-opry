//! How far a file that is not ready has come, as the app that asked for it is told.
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What has arrived of one file, and about how much there is to come.
#[derive(Default)]
pub(super) struct Arrived {
    received: AtomicU64,
    total: AtomicU64,
}

impl Arrived {
    #[cfg_attr(not(unix), allow(dead_code, reason = "only the Linux build fetches"))]
    pub(super) fn received(&self, bytes: u64) {
        self.received.store(bytes, Relaxed);
    }

    #[cfg_attr(not(unix), allow(dead_code, reason = "only the Linux build fetches"))]
    pub(super) fn expect(&self, bytes: u64) {
        self.total.store(bytes, Relaxed);
    }

    pub(super) fn standing(&self) -> Standing {
        let received = self.received.load(Relaxed);
        // The source rounds its size. One that has been passed says nothing more.
        let total = Some(self.total.load(Relaxed)).filter(|total| *total > 0 && *total >= received);
        Standing { state: "downloading", ahead: 0, received_bytes: Some(received), total_bytes: total }
    }
}

/// Where a title that is not ready stands (`contracts/media-catalog/files.md`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Standing {
    pub(crate) state: &'static str,
    /// Titles that come before it, the one being fetched included.
    pub(crate) ahead: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) received_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total_bytes: Option<u64>,
}

impl Standing {
    pub(super) fn waiting(ahead: usize) -> Self {
        Self { state: "waiting", ahead, received_bytes: None, total_bytes: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// The contract's example answer by this name, without the words for a person.
    fn example(name: &str) -> Value {
        let all: Value = serde_json::from_str(include_str!("../../contracts/media-catalog/files.examples.json")).unwrap();
        let found = all["exchanges"].as_array().unwrap().iter().find(|e| e["name"] == name).unwrap();
        assert_eq!((&found["response"]["status"], &found["response"]["body"]["error"]), (&409.into(), &"files_unavailable".into()));
        assert!(found["response"]["headers"]["Retry-After"].is_string());
        let mut body = found["response"]["body"].clone();
        body.as_object_mut().unwrap().retain(|key, _| key != "error" && key != "message");
        body
    }

    #[test]
    fn a_standing_reads_as_the_contract_s_examples() {
        assert_eq!(serde_json::to_value(Standing::waiting(2)).unwrap(), example("files-waiting"));
        let arrived = Arrived::default();
        // No size is claimed before one is known.
        assert_eq!(arrived.standing().total_bytes, None);
        arrived.expect(373_293_056);
        arrived.received(104_857_600);
        assert_eq!(serde_json::to_value(arrived.standing()).unwrap(), example("files-downloading"));
        // A size that was rounded down is not shown once it has been passed.
        arrived.received(373_293_057);
        assert_eq!(arrived.standing().total_bytes, None);
    }
}
