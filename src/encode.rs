//! Turns raw sound into the stream a speaker is sent, in a format that speaker plays.
//!
//! The encoder is FFmpeg, run as a child process. Its C code never shares memory with the
//! bridge: sound goes in through one pipe and the stream comes out of another.

use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

use crate::pcm;

/// The bit rate of the format every speaker is sent until it has been checked.
pub const BIT_RATE_KBPS: u32 = 128;
/// The most a ready-made prompt may come to as raw sound: a little over a minute.
const MOST_DECODED: u64 = 12_000_000;

/// A stream format. Every speaker plays `Mp3`. A speaker is sent one of the others only
/// once a parent has checked that it plays it, or has chosen it by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// Lossless and compressed: the samples a root gave, at about half their size.
    Flac,
    /// Lossless and plain: the samples a root gave, as they are.
    Wav,
    /// MP3 at 320 kbit/s.
    Mp3High,
    /// MP3 at 128 kbit/s, 44.1 kHz, stereo, at a constant bit rate.
    Mp3,
}

impl Format {
    /// Time between 20 ms pieces of the generated title countdown after its initial burst.
    /// A 32 KiB receiver read needs 819 ms at 320 kbit/s and 186 ms at stereo PCM's rate.
    pub(crate) fn countdown_tick(self) -> Option<std::time::Duration> {
        match self {
            Self::Mp3High => Some(std::time::Duration::from_millis(28)),
            Self::Wav => Some(std::time::Duration::from_millis(36)),
            _ => None,
        }
    }

    /// What a speaker gets until it has been checked.
    pub const DEFAULT: Self = Self::Mp3;
    /// Every format, best first. The sound check tries them in this order.
    pub const LADDER: [Self; 4] = [Self::Flac, Self::Wav, Self::Mp3High, Self::Mp3];

    /// The word in the state file and on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Wav => "wav",
            Self::Mp3High => "mp3_high",
            Self::Mp3 => "mp3",
        }
    }

    /// What a parent is shown.
    pub fn name(self) -> &'static str {
        match self {
            Self::Flac => "Lossless (FLAC)",
            Self::Wav => "Lossless (WAV)",
            Self::Mp3High => "MP3, 320 kbit/s",
            Self::Mp3 => "MP3, 128 kbit/s",
        }
    }

    /// The type a speaker is told, on `HEAD` and on `GET` alike.
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Flac => "audio/flac",
            Self::Wav => "audio/wav",
            Self::Mp3High | Self::Mp3 => "audio/mpeg",
        }
    }

    /// How FFmpeg is told to encode. No tag and no length is written in any format. MP3 has
    /// its bit reservoir off so that every frame stands alone: a listener can join part-way
    /// through. FLAC and WAV begin with a header, so a listener sent one has an encoder of
    /// its own.
    pub(crate) fn codec_args(self) -> &'static [&'static str] {
        match self {
            Self::Flac => &["-c:a", "flac", "-bitexact"],
            Self::Wav => &["-c:a", "pcm_s16le", "-bitexact"],
            Self::Mp3High => &["-c:a", "libmp3lame", "-b:a", "320k", "-reservoir", "0", "-write_xing", "0", "-id3v2_version", "0"],
            Self::Mp3 => &["-c:a", "libmp3lame", "-b:a", "128k", "-reservoir", "0", "-write_xing", "0", "-id3v2_version", "0"],
        }
    }

    /// FFmpeg's name for the container.
    pub(crate) fn container(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Wav => "wav",
            Self::Mp3High | Self::Mp3 => "mp3",
        }
    }
}

/// One running encoder: raw sound (see `pcm`) goes in, the encoded stream comes out.
pub struct Encoder {
    pub input: Box<dyn AsyncWrite + Send + Unpin>,
    pub output: Box<dyn AsyncRead + Send + Unpin>,
    pub stopper: Stopper,
    /// Silence bytes sent ahead of the sound when the encoder drops its first input block.
    pub lead_in: usize,
    /// Whether the shared branch pump should also send `lead_in` upfront (true for FFmpeg).
    pub prime_shared: bool,
}

impl Encoder {
    /// Builds an encoder from two ends that are not a child process, for tests.
    pub fn from_parts(input: impl AsyncWrite + Send + Unpin + 'static, output: impl AsyncRead + Send + Unpin + 'static) -> Self {
        Self { input: Box::new(input), output: Box::new(output), stopper: Stopper::none(), lead_in: crate::transcode::LEAD_IN, prime_shared: false }
    }
}

/// Stops an encoder's child process or in-process task. Dropping it stops the worker too.
pub struct Stopper {
    child: Option<Child>,
    task: Option<tokio::task::AbortHandle>,
}

impl Drop for Stopper {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Stopper {
    pub(crate) fn none() -> Self {
        Self { child: None, task: None }
    }

    pub(crate) fn task(handle: tokio::task::AbortHandle) -> Self {
        Self { child: None, task: Some(handle) }
    }

    /// Stops the child or task and waits for it to be gone.
    pub async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill().await;
        }
    }
}

/// Starts one encoder for a format. It must be called from inside the async runtime.
pub type Factory = Arc<dyn Fn(Format) -> io::Result<Encoder> + Send + Sync>;

/// Turns one of Opry's own ready-made prompts into raw sound (see `pcm`). Only generated
/// speech goes through it: a root's sound arrives raw and needs no decoding.
pub type Decoder = Arc<dyn Fn(Bytes) -> BoxFuture<'static, io::Result<Bytes>> + Send + Sync>;

/// The arguments for a live encoder reading raw sound on stdin and writing `format` to stdout.
pub fn ffmpeg_args(format: Format) -> Vec<String> {
    let rate = pcm::RATE.to_string();
    let channels = pcm::CHANNELS.to_string();
    #[rustfmt::skip]
    let input = [
        "-hide_banner", "-loglevel", "error",
        "-fflags", "nobuffer", "-probesize", "32", "-analyzeduration", "0",
        "-f", "s16le", "-ar", &rate, "-ac", &channels, "-i", "pipe:0", "-vn",
    ];
    let output = format.codec_args().iter().copied().chain(["-flush_packets", "1", "-f", format.container(), "pipe:1"]);
    input.into_iter().chain(output).map(str::to_owned).collect()
}

/// Returns a factory that runs the FFmpeg program at `path` as a child process, or streams WAV
/// and FLAC directly in pure Rust with zero process startup or FFmpeg pipe buffering delay.
pub fn ffmpeg(path: PathBuf) -> Factory {
    Arc::new(move |format| {
        if format == Format::Wav {
            return Ok(crate::wav::encoder(pcm::RATE, pcm::CHANNELS as u16, 16));
        }
        if format == Format::Flac {
            return Ok(crate::flac::encoder(pcm::RATE, 16));
        }
        let mut child = Command::new(&path)
            .args(ffmpeg_args(format))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("start the encoder: {e}")))?;
        let input = child.stdin.take().ok_or_else(no_pipes)?;
        let output = child.stdout.take().ok_or_else(no_pipes)?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(log_lines(stderr));
        }
        Ok(Encoder {
            input: Box::new(input),
            output: Box::new(output),
            stopper: Stopper { child: Some(child), task: None },
            lead_in: crate::transcode::LEAD_IN,
            prime_shared: true,
        })
    })
}

/// Returns a decoder that runs the FFmpeg program at `path` once for each prompt.
pub fn ffmpeg_decoder(path: PathBuf) -> Decoder {
    Arc::new(move |prompt| {
        let path = path.clone();
        Box::pin(async move { decode(&path, prompt).await })
    })
}

/// A decoder for a trunk that speaks no prompts.
pub fn no_decoder() -> Decoder {
    Arc::new(|_| Box::pin(async { Err(io::Error::other("no decoder")) }))
}

async fn decode(path: &PathBuf, prompt: Bytes) -> io::Result<Bytes> {
    let (rate, channels) = (pcm::RATE.to_string(), pcm::CHANNELS.to_string());
    #[rustfmt::skip]
    let args = ["-nostdin", "-hide_banner", "-loglevel", "error", "-i", "pipe:0", "-vn", "-f", "s16le", "-ar", &rate, "-ac", &channels, "pipe:1"];
    let mut child = Command::new(path).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
    let mut input = child.stdin.take().ok_or_else(no_pipes)?;
    let output = child.stdout.take().ok_or_else(no_pipes)?;
    // Written and read at once: either pipe alone fills up and stops the other.
    let writing = tokio::spawn(async move {
        let _ = input.write_all(&prompt).await;
    });
    let mut raw = Vec::new();
    output.take(MOST_DECODED).read_to_end(&mut raw).await?;
    // A prompt that came to the limit is refused without waiting: the program is still writing.
    let whole = (raw.len() as u64) < MOST_DECODED && writing.await.is_ok() && child.wait().await?.success();
    raw.truncate(raw.len() - raw.len() % pcm::BYTES_PER_FRAME);
    if raw.is_empty() || !whole {
        return Err(io::Error::other("the prompt could not be decoded"));
    }
    Ok(Bytes::from(raw))
}

fn no_pipes() -> io::Error {
    io::Error::other("the encoder started without its pipes")
}

/// Logs what the encoder says on its error output. It is given raw sound only, so its
/// messages carry no title and no key.
async fn log_lines(stderr: impl AsyncRead + Unpin) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        tracing::warn!(line = %line.chars().take(300).collect::<String>(), "the encoder said");
    }
}
