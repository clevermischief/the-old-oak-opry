//! The add-on port: how a root dials in to the trunk.
//!
//! A root opens two TCP connections. Each starts with one JSON line, the hello, and the trunk
//! answers with one JSON line. After that:
//!
//! - the control connection carries JSON lines both ways: the root reports its state, the
//!   trunk sends commands;
//! - the sound connection carries raw sound from the root, in the format of `pcm`.

mod client;
mod server;

use std::io;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::trunk::{Command, RootState};

pub use client::{Client, ControlReader, ControlWriter};
pub use server::serve;

/// The protocol version in every hello.
pub const VERSION: u32 = 1;

const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const LINE_LIMIT: usize = 16 * 1024;

/// The two channels a root opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Control,
    Sound,
}

/// The first line on every connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hello {
    pub opry: u32,
    pub channel: Channel,
    pub root: String,
    pub key: crate::secret::Key,
    /// Control only: what the root can be asked to do.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub can: Vec<Command>,
}

/// The trunk's answer to a hello.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// What a root reports on its control connection. Title and artist are optional.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StateLine {
    pub state: RootState,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
}

/// What the trunk sends on a control connection.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CommandLine {
    pub cmd: Command,
}

async fn write_line(w: &mut (impl AsyncWrite + Unpin), line: &impl Serialize) -> io::Result<()> {
    let mut raw = serde_json::to_vec(line).map_err(io::Error::other)?;
    raw.push(b'\n');
    match tokio::time::timeout(WRITE_TIMEOUT, w.write_all(&raw)).await {
        Ok(done) => done,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "the other end stopped reading")),
    }
}

/// Reads one line of at most `LINE_LIMIT` bytes. A longer line, or the end of the
/// connection, is an error.
async fn read_line(r: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the connection closed"));
        }
        let (take, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(at) => (at + 1, true),
            None => (buf.len(), false),
        };
        if line.len() + take > LINE_LIMIT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a line is too long"));
        }
        line.extend_from_slice(&buf[..take]);
        r.consume(take);
        if done {
            return Ok(line);
        }
    }
}

async fn read_json<T: for<'de> Deserialize<'de>>(r: &mut (impl AsyncBufRead + Unpin)) -> io::Result<T> {
    let line = read_line(r).await?;
    serde_json::from_slice(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
