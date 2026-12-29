//! Calls to the trunk's private door, for the commands.

use std::path::PathBuf;
use std::time::Duration;

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::Env;
use crate::{config, store};

/// The two keys.
pub(super) struct Keys {
    pub api: String,
    pub roots: String,
}

/// Returns the keys: from the environment if set there, otherwise from the state file in
/// the data directory.
pub(super) fn keys(env: Env<'_>) -> Result<Keys, String> {
    let set = |name: &str| env(name).filter(|v| !v.is_empty());
    if let (Some(api), Some(roots)) = (set("OPRY_API_KEY"), set("OPRY_ROOTS_KEY")) {
        return Ok(Keys { api, roots });
    }
    let dir = PathBuf::from(set("OPRY_DATA_DIR").unwrap_or_else(|| config::DEFAULT_DATA_DIR.to_owned()));
    let state = store::read(&dir).map_err(|e| format!("no keys in the environment and none in {}: {e}", dir.display()))?;
    Ok(Keys {
        api: set("OPRY_API_KEY").unwrap_or_else(|| state.api_key.reveal().to_owned()),
        roots: set("OPRY_ROOTS_KEY").unwrap_or_else(|| state.roots_key.reveal().to_owned()),
    })
}

/// Calls the trunk's private door.
pub(super) struct Api {
    base: String,
    key: String,
    http: Client<HttpConnector, Full<Bytes>>,
}

impl Api {
    pub(super) fn new(env: Env<'_>) -> Result<Self, String> {
        let base = env("OPRY_URL").map(|v| v.trim_end_matches('/').to_owned()).filter(|v| !v.is_empty());
        let base = base.unwrap_or_else(|| format!("http://{}", config::DEFAULT_API_ADDR));
        Ok(Self { base, key: keys(env)?.api, http: Client::builder(TokioExecutor::new()).build_http() })
    }

    /// Makes one call and reads a JSON answer.
    pub(super) async fn ask<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<Value>) -> Result<T, String> {
        let raw = self.call(method, path, body).await?;
        serde_json::from_slice(&raw).map_err(|e| format!("read the answer: {e}"))
    }

    /// Makes one call whose answer has no body worth reading.
    pub(super) async fn tell(&self, method: Method, path: &str, body: Option<Value>) -> Result<(), String> {
        self.call(method, path, body).await.map(|_| ())
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Bytes, String> {
        let mut request = Request::builder().method(method).uri(format!("{}{path}", self.base)).header(AUTHORIZATION, format!("Bearer {}", self.key));
        if body.is_some() {
            request = request.header(CONTENT_TYPE, "application/json");
        }
        let payload = body.map(|v| v.to_string()).unwrap_or_default();
        let request = request.body(Full::new(Bytes::from(payload))).map_err(|e| format!("build the request: {e}"))?;
        let unreachable = || format!("the trunk did not answer at {} (is `opry trunk` running?)", self.base);
        let exchange = async {
            let response = self.http.request(request).await.map_err(|_| unreachable())?;
            let status = response.status();
            let raw = response.into_body().collect().await.map_err(|e| format!("read the answer: {e}"))?.to_bytes();
            Ok::<_, String>((status, raw))
        };
        let (status, raw) = tokio::time::timeout(Duration::from_secs(10), exchange).await.map_err(|_| unreachable())??;
        if status.is_success() {
            return Ok(raw);
        }
        let words = serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v.get("error")?.as_str().map(str::to_owned));
        Err(words.unwrap_or_else(|| format!("the trunk answered {status}")))
    }
}

/// Makes a word safe as one segment of a path.
pub(super) fn segment(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for b in word.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
