//! A file on the household's library or music server, read through the server's own download
//! route. When the server's answer cannot be passed on, one warning says why, as a class (its
//! status, the kind of thing it sent, lengths that do not agree, a range it did not meet, a
//! server that did not answer), never with a path, a title, a key or an address.

use std::fmt;

use axum::body::Body;
use futures_util::StreamExt;
use reqwest::{StatusCode, header};
use tokio::sync::OwnedSemaphorePermit;

use super::{Server, range, trimmed};
use crate::direct::client::{failure, invalid};
use crate::direct::media::pieces;
use crate::trunk::Error;

/// Why a server's answer for a file was not passed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// No answer: the connection failed.
    Unreachable,
    /// No answer in time.
    Timeout,
    /// An answer that is not the file.
    Status(u16),
    /// Something other than audio: its kind of content.
    Kind(&'static str),
    /// A length other than the file's: the size Opry has and the one the server gave.
    Length(u64, Option<u64>),
    /// A range other than the one asked for.
    Range,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => write!(f, "no answer"),
            Self::Timeout => write!(f, "timed out"),
            Self::Status(code) => write!(f, "status {code}"),
            Self::Kind(kind) => write!(f, "content of kind {kind}"),
            Self::Length(listed, Some(given)) => write!(f, "length {given} where the file has {listed}"),
            Self::Length(listed, None) => write!(f, "no length where the file has {listed}"),
            Self::Range => write!(f, "another range than the one asked for"),
        }
    }
}

/// The kind of content an answer says it is, as a class: never its exact words.
fn kind(res: &reqwest::Response) -> Option<&'static str> {
    let mime = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let mime = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let audio = mime.starts_with("audio/") || matches!(mime.as_str(), "application/octet-stream" | "application/ogg" | "video/mp4");
    if audio {
        return None;
    }
    Some(match mime.as_str() {
        "" => "none",
        "application/json" => "json",
        _ if mime.starts_with("text/") => "text",
        _ => "other",
    })
}

/// Sends the download request, with a range when one is asked for.
async fn ask(server: &Server, index: usize, range: Option<(u64, u64)>) -> Result<reqwest::Response, Why> {
    let lib = &server.lib;
    let path = server.paths.get(index).ok_or(Why::Status(404))?;
    lib.check_target().await.map_err(|_| Why::Unreachable)?;
    let mut request = lib.download(path).map_err(|_| Why::Unreachable)?;
    if let Some((from, to)) = range {
        request = request.header(header::RANGE, format!("bytes={from}-{to}"));
    }
    let request = request.build().map_err(|_| Why::Unreachable)?;
    let res = tokio::time::timeout(lib.quiet, lib.files.execute(request)).await.map_err(|_| Why::Timeout)?.map_err(|_| Why::Unreachable)?;
    if !res.status().is_success() {
        return Err(Why::Status(res.status().as_u16()));
    }
    if let Some(kind) = kind(&res) {
        return Err(Why::Kind(kind));
    }
    Ok(res)
}

fn warn(why: Why) {
    tracing::warn!(reason = %why, "a file to copy could not be read from its server");
}

/// The file's size as the server sends it, from one byte of it. `None` when it does not say.
pub(super) async fn measure(server: &Server, index: usize) -> Option<u64> {
    let res = match ask(server, index, Some((0, 0))).await {
        Ok(res) => res,
        Err(why) => {
            warn(why);
            return None;
        }
    };
    // A server that answers the whole file for one byte says its length; nothing more is read.
    match res.status() {
        StatusCode::PARTIAL_CONTENT => res.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(range::given).map(|(_, _, size)| size),
        _ => res.content_length(),
    }
}

/// One original, whole or from `range`. A server that answers the whole file for a range is
/// cut to it here.
pub(super) async fn read(server: &Server, index: usize, size: u64, range: Option<(u64, u64)>, place: OwnedSemaphorePermit) -> Result<Body, Error> {
    let res = ask(server, index, range).await.inspect_err(|why| warn(*why)).map_err(|_| failure())?;
    let at = start(&res, size, range).inspect_err(|why| warn(*why)).map_err(|_| invalid())?;
    let wanted = range.unwrap_or((0, size.saturating_sub(1)));
    let quiet = server.lib.quiet;
    let body = trimmed(pieces(res, quiet), at, wanted).map(move |block| {
        let _held = &place;
        block
    });
    Ok(Body::from_stream(body))
}

/// Where the server's answer starts in the file: its own range, or the file's start.
fn start(res: &reqwest::Response, size: u64, range: Option<(u64, u64)>) -> Result<u64, Why> {
    match (res.status(), range) {
        (StatusCode::PARTIAL_CONTENT, Some(asked)) => {
            let given = res.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(range::given);
            match given {
                Some((from, to, whole)) if (from, to) == asked && whole == size => Ok(from),
                Some((_, _, whole)) if whole != size => Err(Why::Length(size, Some(whole))),
                _ => Err(Why::Range),
            }
        }
        (StatusCode::OK, _) => match res.content_length() {
            Some(length) if length == size => Ok(0),
            length => Err(Why::Length(size, length)),
        },
        (status, _) => Err(Why::Status(status.as_u16())),
    }
}

#[cfg(test)]
mod tests {
    use super::Why;

    #[test]
    fn a_reason_is_a_class_with_numbers_at_most() {
        assert_eq!(Why::Length(3_549_434, Some(3_549_000)).to_string(), "length 3549000 where the file has 3549434");
        assert_eq!(Why::Kind("json").to_string(), "content of kind json");
        assert_eq!(Why::Status(403).to_string(), "status 403");
    }
}
