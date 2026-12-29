//! Calls to a speaker controller through the household controller contract.
//!
//! The contract names no product, and Opry reads nothing into a speaker's id. A controller
//! that does not answer stops nothing else: saved speaker addresses and presets keep working.
//! Neither the controller's key nor a stream address ever reaches a log line.

use std::time::Duration;

use axum::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST};
use axum::http::{Method, Request, StatusCode, Uri};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::secret::Key;

/// How long one call may take before the controller counts as not answering.
const PATIENCE: Duration = Duration::from_secs(8);
/// The most Opry reads of an answer.
const MOST: usize = 256 * 1024;
/// The most speakers Opry lists from one controller.
const MOST_SPEAKERS: usize = 64;

/// One speaker, as a controller lists it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Speaker {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub online: bool,
    /// `idle`, `stream` or `other`.
    #[serde(default)]
    pub playing: String,
    /// The stream address it plays, when it plays one. It may carry a key.
    #[serde(default)]
    pub stream_url: Option<String>,
}

/// A speaker as Opry's pages see it: whether it plays one of Opry's addresses, never which.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerView {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub playing: String,
    /// It is playing one of this Opry's addresses.
    pub ours: bool,
}

/// Why a controller did not do what Opry asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No answer, or an answer that is not the contract's.
    Unreachable,
    /// The key is wrong or has been withdrawn.
    Key,
    /// The controller said no, in one of the contract's words.
    Said(String),
}

impl Refusal {
    /// The refusal in a parent's words.
    pub fn words(&self) -> String {
        match self {
            Self::Unreachable => "the speaker controller did not answer".to_owned(),
            Self::Key => "the speaker controller did not take Opry's key: make a new key there and add the controller again".to_owned(),
            Self::Said(word) => match word.as_str() {
                "offline" => "the speaker is asleep or offline".to_owned(),
                "not_allowed" => "the speaker controller does not let Opry use that speaker".to_owned(),
                "no_source" => "the speaker controller has no way to play this address on that speaker".to_owned(),
                "closed" => "the speaker controller is paused or closed to Opry".to_owned(),
                "in_use" => "that speaker is already in use".to_owned(),
                _ => "the speaker controller said no".to_owned(),
            },
        }
    }
}

/// Lists the speakers the key may use.
pub async fn list(base: &str, key: &Key) -> Result<Vec<Speaker>, Refusal> {
    #[derive(Deserialize)]
    struct Answer {
        speakers: Vec<Speaker>,
    }
    let raw = call(base, key, Method::GET, "/speakers", None).await?;
    let answer: Answer = serde_json::from_slice(&raw).map_err(|_| Refusal::Unreachable)?;
    Ok(answer.speakers.into_iter().filter(|s| !s.id.is_empty()).take(MOST_SPEAKERS).collect())
}

/// Asks the controller to play a stream address on a speaker, replacing whatever the
/// speaker is currently playing.
pub async fn play(base: &str, key: &Key, speaker: &str, address: &str) -> Result<(), Refusal> {
    play_with_occupancy(base, key, speaker, address, false).await
}

/// Asks the controller to play a stream address, optionally requesting `occupancy: "if_idle"`.
pub async fn play_with_occupancy(base: &str, key: &Key, speaker: &str, address: &str, if_idle: bool) -> Result<(), Refusal> {
    let path = format!("/speakers/{}/play", segment(speaker));
    let body = if if_idle { json!({ "stream_url": address, "occupancy": "if_idle" }) } else { json!({ "stream_url": address }) };
    call(base, key, Method::POST, &path, Some(body)).await.map(drop)
}

/// Asks the controller to stop a speaker.
pub async fn stop(base: &str, key: &Key, speaker: &str) -> Result<(), Refusal> {
    let path = format!("/speakers/{}/stop", segment(speaker));
    call(base, key, Method::POST, &path, Some(json!({}))).await.map(drop)
}

async fn call(base: &str, key: &Key, method: Method, path: &str, body: Option<Value>) -> Result<Bytes, Refusal> {
    let uri: Uri = format!("{base}{path}").parse().map_err(|_| Refusal::Unreachable)?;
    let host = uri.host().ok_or(Refusal::Unreachable)?;
    let default_port = if uri.scheme_str() == Some("https") { 443 } else { 80 };
    let blocked = crate::homenet::internal_ports();
    let addrs = crate::homenet::check_outbound_resolved(host, uri.port_u16().or(Some(default_port)), &blocked).await.map_err(|_| Refusal::Unreachable)?;
    let target = addrs.first().ok_or(Refusal::Unreachable)?;
    let authority = uri.authority().ok_or(Refusal::Unreachable)?.as_str().to_owned();
    let pinned_uri = Uri::builder()
        .scheme(uri.scheme_str().unwrap_or("http"))
        .authority(target.to_string())
        .path_and_query(uri.path_and_query().map_or("/", |pq| pq.as_str()))
        .build()
        .map_err(|_| Refusal::Unreachable)?;
    let mut request = Request::builder()
        .method(method)
        .uri(pinned_uri)
        .header(HOST, authority)
        .header(AUTHORIZATION, format!("Bearer {}", key.reveal()))
        .header(ACCEPT, "application/json");
    if body.is_some() {
        request = request.header(CONTENT_TYPE, "application/json");
    }
    let payload = body.map(|v| v.to_string()).unwrap_or_default();
    let request = request.body(Full::new(Bytes::from(payload))).map_err(|_| Refusal::Unreachable)?;
    let http = Client::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let answer = async {
        let response = http.request(request).await.map_err(|_| Refusal::Unreachable)?;
        let status = response.status();
        let raw = Limited::new(response.into_body(), MOST).collect().await.map_err(|_| Refusal::Unreachable)?.to_bytes();
        Ok::<_, Refusal>((status, raw))
    };
    let (status, raw) = tokio::time::timeout(PATIENCE, answer).await.map_err(|_| Refusal::Unreachable)??;
    if status.is_success() {
        return Ok(raw);
    }
    if status == StatusCode::UNAUTHORIZED {
        return Err(Refusal::Key);
    }
    let word = serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v.get("error")?.as_str().map(str::to_owned));
    tracing::info!(status = status.as_u16(), "a speaker controller refused a call");
    Err(word.map_or(Refusal::Unreachable, Refusal::Said))
}

/// Makes a word safe as one segment of a path.
fn segment(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for b in word.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Refusal, segment};

    #[test]
    fn a_speaker_id_cannot_leave_its_segment() {
        assert_eq!(segment("abc-1_2~"), "abc-1_2~");
        assert_eq!(segment(".."), "%2E%2E");
        assert_eq!(segment("x y/?#"), "x%20y%2F%3F%23");
    }

    #[test]
    fn every_contract_word_has_its_own_plain_words() {
        let words: Vec<String> =
            ["offline", "not_allowed", "no_source", "closed", "in_use", "something new"].iter().map(|w| Refusal::Said((*w).to_owned()).words()).collect();
        for (i, w) in words.iter().enumerate() {
            assert!(!w.is_empty() && words.iter().filter(|other| *other == w).count() == 1, "word {i} is not its own: {w}");
        }
    }
}
