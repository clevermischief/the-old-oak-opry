//! A continuous output encoder, with resampling folded into the encoder whenever possible.
use super::{client::invalid, reader::command, session::Samples};
use crate::{encode::Format, trunk::Error};
use bytes::Bytes;
use std::process::Stdio;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin},
    task::JoinHandle,
};

pub(super) struct Writer {
    input: Option<ChildStdin>,
    converter: Option<Converter>,
    input_shape: (u32, u16),
}

struct Converter {
    shape: (u32, u16),
    sink: Option<ChildStdin>,
    _child: Child,
    drain: JoinHandle<ChildStdin>,
}

impl Drop for Converter {
    fn drop(&mut self) {
        self.drain.abort();
    }
}

impl Writer {
    pub fn new(input: ChildStdin, rate: u32) -> Self {
        Self::with_input(input, (rate, 2))
    }

    pub fn with_input(input: ChildStdin, input_shape: (u32, u16)) -> Self {
        Self { input: Some(input), input_shape, converter: None }
    }

    pub async fn write(&mut self, piece: &Samples) -> Result<(), Error> {
        let shape = (piece.rate, piece.channels);
        if self.converter.as_ref().is_some_and(|c| c.shape != shape) {
            self.finish().await?;
        }
        if shape != self.input_shape && self.converter.is_none() {
            self.convert(shape)?;
        }
        let input = match self.converter.as_mut() {
            Some(c) => c.sink.as_mut(),
            None => self.input.as_mut(),
        }
        .ok_or_else(invalid)?;
        input.write_all(&piece.data).await.map_err(|_| invalid())
    }

    fn convert(&mut self, shape: (u32, u16)) -> Result<(), Error> {
        let mut output = self.input.take().ok_or_else(invalid)?;
        let mut child = command("ffmpeg")
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-f",
                "s32le",
                "-ar",
                &shape.0.to_string(),
                "-ac",
                &shape.1.to_string(),
                "-i",
                "pipe:0",
                "-ar",
                &self.input_shape.0.to_string(),
                "-ac",
                &self.input_shape.1.to_string(),
                "-f",
                "s32le",
                "-flush_packets",
                "1",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| invalid())?;
        let sink = child.stdin.take();
        let mut source = child.stdout.take().ok_or_else(invalid)?;
        let drain = tokio::spawn(async move {
            let _ = tokio::io::copy(&mut source, &mut output).await;
            output
        });
        self.converter = Some(Converter { shape, sink, _child: child, drain });
        Ok(())
    }

    pub async fn finish(&mut self) -> Result<(), Error> {
        if let Some(mut c) = self.converter.take() {
            drop(c.sink.take());
            self.input = Some((&mut c.drain).await.map_err(|_| invalid())?);
        }
        Ok(())
    }
}

/// Spawns one FFmpeg encoder expecting `input` `(rate, channels)` `s32le` PCM on stdin and
/// encoding to `format` at stereo `profile` `(rate, bits)`, eliminating a separate resampler.
pub(super) fn encoder_from(format: Format, input: (u32, u16), profile: (u32, u8)) -> Result<Child, Error> {
    let mut cmd = command("ffmpeg");
    cmd.args([
        "-nostdin",
        "-loglevel",
        "error",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-f",
        "s32le",
        "-ar",
        &input.0.to_string(),
        "-ac",
        &input.1.to_string(),
        "-i",
        "pipe:0",
        "-vn",
    ]);
    if input != (profile.0, 2) {
        cmd.args(["-ar", &profile.0.to_string(), "-ac", "2"]);
    }
    if profile.1 == 24 && format == Format::Wav {
        cmd.args(["-c:a", "pcm_s24le"]);
    } else {
        cmd.args(format.codec_args());
        if format == Format::Flac {
            cmd.args(["-sample_fmt", if profile.1 == 24 { "s32" } else { "s16" }]);
        }
    }
    cmd.args(["-flush_packets", "1", "-f", format.container(), "pipe:1"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(|_| invalid())
}

pub(crate) fn encoder(format: Format, profile: (u32, u8)) -> Result<Child, Error> {
    encoder_from(format, (profile.0, 2), profile)
}

pub(super) async fn drain(mut output: tokio::process::ChildStdout, send: tokio::sync::mpsc::Sender<Bytes>) {
    let mut buf = [0; 8192];
    while let Ok(n) = output.read(&mut buf).await {
        if n == 0 || send.send(Bytes::copy_from_slice(&buf[..n])).await.is_err() {
            break;
        }
    }
}

/// Lazily resamples mid-stream `s32le` chunks whose `(rate, channels)` differ from a pure-Rust
/// WAV or FLAC stream's output rate (for example, a mixed-sample-rate music playlist).
pub(super) struct Resampler {
    shape: (u32, u16),
    sink: Option<tokio::sync::mpsc::Sender<Bytes>>,
    out: tokio::process::ChildStdout,
    _child: Child,
    _writer: JoinHandle<()>,
}

impl Drop for Resampler {
    fn drop(&mut self) {
        self._writer.abort();
    }
}

impl Resampler {
    pub fn spawn(shape: (u32, u16), target_rate: u32) -> Result<Self, Error> {
        let mut child = command("ffmpeg")
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-f",
                "s32le",
                "-ar",
                &shape.0.to_string(),
                "-ac",
                &shape.1.to_string(),
                "-i",
                "pipe:0",
                "-ar",
                &target_rate.to_string(),
                "-ac",
                "2",
                "-f",
                "s32le",
                "-flush_packets",
                "1",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| invalid())?;
        let mut stdin = child.stdin.take().ok_or_else(invalid)?;
        let out = child.stdout.take().ok_or_else(invalid)?;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(8);
        let _writer = tokio::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                if stdin.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self { shape, sink: Some(tx), out, _child: child, _writer })
    }

    pub fn shape(&self) -> (u32, u16) {
        self.shape
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Error> {
        let Some(tx) = self.sink.as_ref() else { return Err(invalid()) };
        tx.send(data).await.map_err(|_| invalid())
    }

    pub async fn next(&mut self) -> Option<Bytes> {
        let mut buf = [0u8; 8192];
        match self.out.read(&mut buf).await {
            Ok(0) | Err(_) => None,
            Ok(n) => Some(Bytes::copy_from_slice(&buf[..n])),
        }
    }

    pub fn close_input(&mut self) {
        self.sink.take();
    }
}
