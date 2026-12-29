//! Fixed-vocabulary observations only. Page text, addresses, headers and bodies never leave the pipe.
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    hash::{BuildHasher, RandomState},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

pub(super) struct Watch {
    pub session: String,
    output: mpsc::Sender<String>,
    start: Instant,
    counts: BTreeMap<String, u32>,
    media_paths: HashSet<u64>,
    hash: RandomState,
}

impl Watch {
    pub fn new(output: mpsc::Sender<String>) -> Self {
        Self { session: String::new(), output, start: Instant::now(), counts: BTreeMap::new(), media_paths: HashSet::new(), hash: RandomState::new() }
    }

    pub fn finished(&self) -> bool {
        self.start.elapsed() >= Duration::from_secs(180) || self.output.is_closed()
    }

    pub fn send(&self, label: &str) {
        let _ = self.output.try_send(format!("+{:03}s {label}", self.start.elapsed().as_secs()));
    }

    fn count(&mut self, label: String) {
        if self.counts.len() < 64 || self.counts.contains_key(&label) {
            let count = self.counts.entry(label).or_default();
            *count = count.saturating_add(1);
        }
    }

    pub fn flush(&mut self) {
        for (label, count) in std::mem::take(&mut self.counts) {
            self.send(&format!("{label} ({count})"));
        }
    }

    pub fn observe(&mut self, data: &Value) {
        if data["sessionId"].as_str() != Some(&self.session) {
            return;
        }
        let p = &data["params"];
        match data["method"].as_str() {
            Some("Network.responseReceived") => {
                if let Some(label) = self.response(p) {
                    self.count(label);
                }
            }
            Some("Network.loadingFailed") => self.count(format!("{} request {}", resource(p), failure(p))),
            Some("Inspector.targetCrashed") => self.count("renderer crashed".into()),
            Some("Console.messageAdded") => self.console(&p["message"]),
            Some("Log.entryAdded") => self.console(&p["entry"]),
            Some("Media.playerCreated" | "Media.playersCreated") => self.count("media player observed".into()),
            Some("Media.playerErrorsRaised") => {
                for error in p["errors"].as_array().into_iter().flatten() {
                    self.count(media_error(error));
                }
            }
            Some("Media.playerEventsAdded") => {
                for event in p["events"].as_array().into_iter().flatten() {
                    if let Some(label) = player_event(&event["value"]) {
                        self.count(label.into());
                    }
                }
            }
            _ => (),
        }
    }

    fn response(&mut self, p: &Value) -> Option<String> {
        let reply = &p["response"];
        let status = u16::try_from(reply["status"].as_u64()?).ok()?;
        let mime = reply["mimeType"].as_str().unwrap_or("");
        let audio_video = mime.starts_with("audio/") || mime.starts_with("video/");
        // Correlate a denial with previously delivered media, including fetch/XHR. Keep only a
        // per-capture keyed hash of the address before its query. Never retain or emit the address.
        let path = reply["url"].as_str().and_then(|s| s.split(['?', '#']).next()).map(|s| self.hash.hash_one(s));
        let success = (200..300).contains(&status);
        if success
            && audio_video
            && self.media_paths.len() < 128
            && let Some(path) = path
        {
            self.media_paths.insert(path);
        }
        let ty = if audio_video {
            "audio/video"
        } else if path.is_some_and(|h| self.media_paths.contains(&h)) {
            "previous media endpoint"
        } else {
            resource(p)
        };
        ((400..=599).contains(&status) || (success && (audio_video || ty == "media"))).then(|| format!("HTTP {status} {ty}"))
    }

    fn console(&mut self, entry: &Value) {
        if !matches!(entry["level"].as_str(), Some("warning" | "error")) {
            return;
        }
        let text = entry["text"].as_str().unwrap_or("");
        let source = match entry["source"].as_str() {
            _ if text.contains("CONTEXT_LOST_WEBGL") || text.contains("WebGL context lost") => "WebGL context loss",
            _ if text.contains("WebGL") => "WebGL",
            Some("javascript") => "JavaScript",
            Some("console-api") => "page console",
            Some("network") => "network console",
            Some("rendering") => "rendering",
            Some("security") => "browser security",
            _ => "browser console",
        };
        let level = if entry["level"] == "error" { "error" } else { "warning" };
        self.count(format!("{source} {level}"));
    }
}

fn resource(p: &Value) -> &'static str {
    match p["type"].as_str() {
        Some("Media") => "media",
        Some("Fetch") => "fetch",
        Some("XHR") => "XHR",
        Some("Document") => "document",
        Some("Script") => "script",
        _ => "other",
    }
}

fn failure(p: &Value) -> &'static str {
    match p["errorText"].as_str() {
        Some("net::ERR_CONNECTION_RESET") => "reset",
        Some("net::ERR_TIMED_OUT" | "net::ERR_CONNECTION_TIMED_OUT") => "timed out",
        Some("net::ERR_NAME_NOT_RESOLVED") => "DNS failure",
        Some("net::ERR_BLOCKED_BY_CLIENT") => "blocked by client",
        Some("net::ERR_ABORTED") => "aborted",
        _ if p["canceled"] == true => "cancelled",
        _ => "failed",
    }
}

fn media_error(error: &Value) -> String {
    let group = match error["errorType"].as_str() {
        Some("PipelineStatus") => "pipeline",
        Some("DecoderStatus") => "decoder",
        Some("DemuxerStatus") => "demuxer",
        _ => "media",
    };
    match error["code"].as_u64().and_then(|n| u16::try_from(n).ok()) {
        Some(code) => format!("{group} error code {code}"),
        None => format!("{group} error"),
    }
}

fn player_event(value: &Value) -> Option<&'static str> {
    let event: Value = serde_json::from_str(value.as_str()?).ok()?;
    match event["event"].as_str()? {
        "kPlay" => Some("player play"),
        "kPause" => Some("player pause"),
        "kEnded" => Some("player ended"),
        "kLoad" => Some("player load"),
        "kSuspended" => Some("player suspended"),
        "kBufferingStateChanged" => Some("buffering changed"),
        _ => None,
    }
}

pub(super) fn feature(value: &Value) -> &'static str {
    match value.as_str() {
        Some("enabled" | "enabled_on" | "enabled_readback" | "enabled_force" | "enabled_force_on") => "enabled",
        Some("unavailable_software" | "disabled_software") => "software fallback",
        Some("unavailable_off" | "disabled_off" | "disabled_off_ok" | "unavailable_off_ok") => "off",
        _ => "unknown",
    }
}
