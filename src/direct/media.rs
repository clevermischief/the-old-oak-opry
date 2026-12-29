//! A seekable, loopback-only input for FFmpeg. Credentials stay in the HTTP client.
use super::client::{Library, failure};
use crate::{secret::Key, trunk::Error};
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use bytes::Bytes;
use futures_util::{Stream, stream};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, task::JoinHandle};
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Track {
    pub content_url: String,
    pub start_offset: f64,
    pub duration: f64,
}
#[derive(Clone)]
struct Source {
    lib: Library,
    key: Key,
    tracks: Vec<String>,
}
pub(super) struct Input {
    pub base: String,
    task: JoinHandle<()>,
}
impl Drop for Input {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Input {
    pub async fn new(lib: Library, tracks: Vec<String>) -> Result<Self, Error> {
        if lib.protocol == crate::store::direct::Protocol::Books {
            for path in &tracks {
                let _ = lib.media(path)?;
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|_| failure())?;
        let key = Key::generate().map_err(|_| failure())?;
        let base = format!("http://{}/{}/", listener.local_addr().map_err(|_| failure())?, key.reveal());
        let source = Arc::new(Source { lib, key, tracks });
        let router = Router::new().route("/{key}/{index}", get(read)).with_state(source);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self { base, task })
    }
}
async fn read(State(src): State<Arc<Source>>, Path((key, index)): Path<(String, usize)>, headers: HeaderMap) -> Response {
    if !src.key.matches(&key) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(track) = src.tracks.get(index) else { return StatusCode::NOT_FOUND.into_response() };
    if src.lib.check_target().await.is_err() {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let Ok(mut req) = src.lib.media(track) else { return StatusCode::BAD_GATEWAY.into_response() };
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header(header::RANGE, range)
    }
    let Ok(request) = req.build() else { return StatusCode::BAD_GATEWAY.into_response() };
    let Ok(Ok(res)) = tokio::time::timeout(src.lib.quiet, src.lib.files.execute(request)).await else { return StatusCode::BAD_GATEWAY.into_response() };
    if !res.status().is_success() || (src.lib.protocol == crate::store::direct::Protocol::Music && !music_media(&res, &headers)) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let mut reply = Response::builder().status(res.status());
    for name in [header::CONTENT_TYPE, header::CONTENT_RANGE, header::ACCEPT_RANGES, header::CONTENT_LENGTH] {
        if let Some(v) = res.headers().get(&name) {
            reply = reply.header(name, v);
        }
    }
    reply.body(Body::from_stream(pieces(res, src.lib.quiet))).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// The file as the library server sends it. The server is given up on when it sends nothing
/// for `quiet` while the decoder is waiting for more. The time the decoder spends not asking
/// does not count: it takes a file only as fast as the sound plays, and what it has not yet
/// taken waits here for minutes.
pub(super) fn pieces(res: reqwest::Response, quiet: Duration) -> impl Stream<Item = Result<Bytes, std::io::Error>> {
    stream::unfold(Some(res), move |res| async move {
        let mut res = res?;
        match tokio::time::timeout(quiet, res.chunk()).await {
            Ok(Ok(Some(piece))) => Some((Ok(piece), Some(res))),
            Ok(Ok(None)) => None,
            _ => {
                tracing::warn!("the library server stopped sending a file before its end");
                Some((Err(std::io::Error::other("the library server stopped sending")), None))
            }
        }
    })
}

pub(super) fn music_media(response: &reqwest::Response, headers: &HeaderMap) -> bool {
    let mime = response.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().split(';').next().unwrap_or_default();
    let binary = mime.starts_with("audio/") || matches!(mime, "application/octet-stream" | "application/ogg" | "video/mp4");
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    binary && (range.is_none_or(|r| r == "bytes=0-") || response.status() == StatusCode::PARTIAL_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    const LENGTH: usize = 48 * 1024 * 1024;
    const QUIET: Duration = Duration::from_millis(300);

    /// A library server that answers any request with the head of a file of `LENGTH` bytes
    /// and then `sent` of them, and holds the connection open.
    async fn library(sent: usize) -> Library {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/library/", socket.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut caller, _)) = socket.accept().await {
                tokio::spawn(async move {
                    let mut asked = [0u8; 2048];
                    let _ = caller.read(&mut asked).await;
                    let _ = caller.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: audio/mp4\r\nContent-Length: {LENGTH}\r\n\r\n").as_bytes()).await;
                    let _ = caller.write_all(&vec![7u8; sent]).await;
                    tokio::time::sleep(Duration::from_secs(60)).await;
                });
            }
        });
        Library::with_quiet(&base, Key::from_value("fixture key"), QUIET).unwrap()
    }

    /// Reads a file through the relay as a decoder does: some, then nothing for `pause`,
    /// then the rest. It returns how many of the file's bytes arrived.
    async fn decoder(input: &Input, pause: Duration) -> usize {
        let (address, path) = input.base.trim_start_matches("http://").split_once('/').unwrap();
        let mut relay = TcpStream::connect(address).await.unwrap();
        relay.write_all(format!("GET /{path}0 HTTP/1.1\r\nHost: relay\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut got = vec![0u8; 65536];
        let first = relay.read(&mut got).await.unwrap();
        let head = got[..first].windows(4).position(|w| w == b"\r\n\r\n").expect("the head of the answer") + 4;
        tokio::time::sleep(pause).await;
        let mut rest = Vec::new();
        let _ = relay.read_to_end(&mut rest).await; // a relay that gives up may reset the connection
        first - head + rest.len()
    }

    #[tokio::test]
    async fn a_file_is_not_cut_because_the_decoder_takes_it_slowly() {
        let input = Input::new(library(LENGTH).await, vec!["file".into()]).await.unwrap();
        // The decoder asks for nothing for four times as long as the library server may be quiet.
        let got = tokio::time::timeout(Duration::from_secs(30), decoder(&input, QUIET * 4)).await.expect("the file arrives");
        assert_eq!(got, LENGTH, "the whole file arrives however slowly it is taken");
    }

    #[tokio::test]
    async fn a_library_server_that_goes_quiet_is_given_up_on() {
        let input = Input::new(library(LENGTH / 2).await, vec!["file".into()]).await.unwrap();
        let got = tokio::time::timeout(Duration::from_secs(10), decoder(&input, Duration::ZERO)).await.expect("the relay does not wait for ever");
        assert!(got > 0 && got <= LENGTH / 2, "the answer ends short of the file: {got}");
    }
}
