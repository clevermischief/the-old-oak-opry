//! What a speaker is sent for a directly played title. The title's own sound starts as soon
//! as it can be read, with no words from Opry and no wait: only the Remote Control
//! address still says what it is about to resume.
use super::{
    client::invalid,
    reader::{Reader, command},
    session::{Samples, Target},
};
use crate::{
    encode::Format,
    trunk::{Error, Trunk},
};
use axum::body::Body;
use bytes::Bytes;
use futures_util::stream;
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, BufReader};

const INPUT_OPTIONS: [&str; 4] = ["-protocol_whitelist", "http,tcp", "-format_whitelist", "mov,mp3,flac,wav,ogg,aac,asf,matroska,ape"];

/// Decodes a track in a single FFmpeg process without a prior `ffprobe` pass: sample rate and
/// channels come from the streaming WAV header on stdout, while original codec and bit depth are
/// parsed asynchronously from FFmpeg's stderr stream summary (never logged).
pub(super) async fn decode(url: &str, start: f64, speed: f64) -> Result<Reader, Error> {
    let mut cmd = command("ffmpeg");
    cmd.args(["-nostdin", "-loglevel", "info"]).args(INPUT_OPTIONS).args(["-ss", &start.max(0.0).to_string(), "-i", url, "-map", "0:a:0", "-vn"]);
    if speed != 1.0 {
        cmd.args(["-af", &format!("atempo={speed}")]);
    }
    let mut child = cmd.args(["-c:a", "pcm_s32le", "-f", "wav", "pipe:1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|_| invalid())?;
    let mut pipe = child.stdout.take().ok_or_else(invalid)?;
    let stderr = child.stderr.take().ok_or_else(invalid)?;
    let (info_tx, info_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(read_input_info(stderr, info_tx));
    let (rate, channels, _) = crate::wav::read_header(&mut pipe).await.map_err(|_| invalid())?;
    if !(8000..=384_000).contains(&rate) || !(1..=8).contains(&channels) {
        return Err(invalid());
    }
    let (codec, bits) = tokio::time::timeout(Duration::from_millis(20), info_rx).await.ok().and_then(Result::ok).unwrap_or_default();
    Ok(Reader { rate, channels, child, pipe, bits, codec })
}

async fn read_input_info(stderr: tokio::process::ChildStderr, tx: tokio::sync::oneshot::Sender<(String, u32)>) {
    let mut lines = BufReader::new(stderr).lines();
    let mut sender = Some(tx);
    while let Ok(Some(line)) = lines.next_line().await {
        if sender.is_some()
            && line.contains("Audio: ")
            && let Some(parsed) = crate::wav::parse_input_audio(&line)
            && let Some(tx) = sender.take()
        {
            let _ = tx.send(parsed);
        }
    }
}

pub(crate) struct Output {
    pub format: Format,
    pub encoder: Option<tokio::process::Child>,
    pub profile: (u32, u8),
    pub slot: Option<tokio::sync::OwnedSemaphorePermit>,
    pub resume: bool,
    pub voice: std::sync::Arc<crate::guidance::Voice>,
}
type Pieces = tokio::sync::mpsc::Sender<Bytes>;

pub(crate) fn stream(trunk: Trunk, target: Target, mut pull: crate::trunk::Pull, mut out: Output) -> Body {
    let (send, recv) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        let mut stop = pull.stop.clone();
        if out.format == Format::DEFAULT {
            tokio::select! { _ = send.closed() => {}, _ = stop.changed() => {}, _ = standard(&trunk, &target, &mut pull, &out, &send) => {} }
            return;
        }
        tokio::select! { _ = send.closed() => {}, _ = stop.changed() => {}, _ = own_stream(&trunk, &target, &mut pull, &mut out, &send) => {} }
        drop(out.slot);
    });
    Body::from_stream(stream::unfold(recv, |mut rx| async move { Some((Ok::<_, std::convert::Infallible>(rx.recv().await?), rx)) }))
}

/// The stream every speaker plays: MP3 frames from the encoder the title's listeners share.
async fn standard(trunk: &Trunk, target: &Target, pull: &mut crate::trunk::Pull, out: &Output, send: &Pieces) -> Result<(), Error> {
    let arrived = tokio::time::Instant::now();
    if out.resume {
        if let Ok(clip) = out.voice.announce(&resuming(target)).await {
            send_clip(send, clip).await?;
        }
        send_clip(send, Bytes::from_static(crate::guidance::TEN)).await?;
    }
    let mut frames = begin(pull, target, out.resume.then_some(arrived)).await?.mp3()?;
    let stay = tokio::time::sleep_until(arrived + trunk.stay());
    tokio::pin!(stay);
    let (mut stayed, mut first) = (out.resume, out.resume);
    loop {
        tokio::select! {
            () = &mut stay, if !stayed => {
                stayed = true;
                if let Some(feed) = pull.stay(target)? {
                    frames = feed.mp3()?;
                }
            }
            frame = frames.recv() => {
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
                };
                send.send(frame).await.map_err(|_| Error::Closed)?;
                if std::mem::take(&mut first) {
                    pull.heard();
                }
            }
        }
    }
}

/// Serves a speaker's own format: pure-Rust WAV or FLAC when rate matches (zero FFmpeg encoder),
/// or a single FFmpeg encoder tailored to the source's exact sample rate and channel count.
async fn own_stream(trunk: &Trunk, target: &Target, pull: &mut crate::trunk::Pull, out: &mut Output, send: &Pieces) -> Result<(), Error> {
    let arrived = tokio::time::Instant::now();
    if let Some(mut child) = out.encoder.take() {
        let (Some(input), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return Err(invalid()) };
        let drain = super::output::drain(stdout, send.clone());
        let feed = own_with_writer((trunk, target, pull), out, super::output::Writer::new(input, out.profile.0), arrived, None);
        let (res, ()) = tokio::join!(feed, drain);
        return res;
    }
    let mut audio = begin(pull, target, out.resume.then_some(arrived)).await?.samples;
    let Ok(first) = audio.recv().await else { return Ok(()) };
    if matches!(out.format, Format::Wav | Format::Flac) && first.rate == out.profile.0 && matches!(first.channels, 1 | 2) {
        return own_pure_direct((trunk, target, pull), out, (audio, first), (send, arrived)).await;
    }
    let shape = (first.rate, first.channels);
    let mut child = super::output::encoder_from(out.format, shape, out.profile)?;
    let (Some(input), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return Err(invalid()) };
    let drain = super::output::drain(stdout, send.clone());
    let feed = own_with_writer((trunk, target, pull), out, super::output::Writer::with_input(input, shape), arrived, Some((audio, first)));
    let (res, ()) = tokio::join!(feed, drain);
    res
}

enum PureEncoder {
    Wav { bits: u8, buf: Vec<u8> },
    Flac { enc: crate::flac::StreamEncoder, buf: Vec<u8> },
}

impl PureEncoder {
    fn new(format: Format, (rate, bits): (u32, u8)) -> Self {
        let mut buf = Vec::with_capacity(16_384);
        match format {
            Format::Flac => {
                let enc = crate::flac::StreamEncoder::new(rate, bits);
                buf.extend_from_slice(&enc.header());
                Self::Flac { enc, buf }
            }
            _ => {
                buf.extend_from_slice(&crate::wav::header(rate, 2, bits));
                Self::Wav { bits, buf }
            }
        }
    }

    async fn push(&mut self, data: &[u8], channels: u16, send: &Pieces) -> Result<(), Error> {
        let out = match self {
            Self::Wav { bits, buf } => {
                buf.extend_from_slice(&crate::wav::s32_to_wav_pcm(data, channels, *bits));
                buf
            }
            Self::Flac { enc, buf } => {
                enc.push_s32le(data, channels, buf);
                buf
            }
        };
        if !out.is_empty() {
            send.send(Bytes::from(std::mem::take(out))).await.map_err(|_| Error::Closed)?;
        }
        Ok(())
    }

    async fn finish(&mut self, send: &Pieces) {
        if let Self::Flac { enc, buf } = self {
            enc.finish(buf);
            if !buf.is_empty() {
                let _ = send.send(Bytes::from(std::mem::take(buf))).await;
            }
        }
    }
}

async fn drain_resampler(resampler: &mut Option<super::output::Resampler>, enc: &mut PureEncoder, send: &Pieces) -> Result<(), Error> {
    let Some(mut r) = resampler.take() else { return Ok(()) };
    r.close_input();
    while let Some(chunk) = r.next().await {
        enc.push(&chunk, 2, send).await?;
    }
    Ok(())
}

async fn next_resampled(resampler: &mut Option<super::output::Resampler>) -> Option<Bytes> {
    match resampler.as_mut() {
        Some(r) => r.next().await,
        None => std::future::pending().await,
    }
}

async fn feed_pure(samples: Samples, rate: u32, resampler: &mut Option<super::output::Resampler>, enc: &mut PureEncoder, send: &Pieces) -> Result<(), Error> {
    if samples.rate == rate && matches!(samples.channels, 1 | 2) {
        drain_resampler(resampler, enc, send).await?;
        return enc.push(&samples.data, samples.channels, send).await;
    }
    let shape = (samples.rate, samples.channels);
    if resampler.as_ref().is_some_and(|r| r.shape() != shape) {
        drain_resampler(resampler, enc, send).await?;
    }
    if resampler.is_none() {
        *resampler = Some(super::output::Resampler::spawn(shape, rate)?);
    }
    if let Some(r) = resampler.as_ref() {
        r.send(samples.data).await?;
    }
    Ok(())
}

async fn own_pure_direct(
    (trunk, target, pull): (&Trunk, &Target, &mut crate::trunk::Pull),
    out: &Output,
    (mut audio, first): (tokio::sync::broadcast::Receiver<Samples>, Samples),
    (send, arrived): (&Pieces, tokio::time::Instant),
) -> Result<(), Error> {
    let mut enc = PureEncoder::new(out.format, out.profile);
    enc.push(&first.data, first.channels, send).await?;
    let stay = tokio::time::sleep_until(arrived + trunk.stay());
    tokio::pin!(stay);
    let (mut stayed, mut mark) = (out.resume, out.resume);
    if std::mem::take(&mut mark) {
        pull.heard();
    }
    let mut resampler = None;
    loop {
        tokio::select! {
            () = &mut stay, if !stayed => {
                stayed = true;
                if let Some(feed) = pull.stay(target)? {
                    audio = feed.samples;
                }
            }
            resampled = next_resampled(&mut resampler) => {
                if let Some(chunk) = resampled {
                    enc.push(&chunk, 2, send).await?;
                } else {
                    resampler = None;
                }
            }
            samples = audio.recv() => {
                let samples = match samples {
                    Ok(samples) => samples,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                feed_pure(samples, out.profile.0, &mut resampler, &mut enc, send).await?;
            }
        }
    }
    let _ = drain_resampler(&mut resampler, &mut enc, send).await;
    enc.finish(send).await;
    Ok(())
}

async fn prepare_writer(
    (trunk, target, pull): (&Trunk, &Target, &mut crate::trunk::Pull),
    out: &Output,
    writer: &mut super::output::Writer,
    arrived: tokio::time::Instant,
    started: Option<(tokio::sync::broadcast::Receiver<Samples>, Samples)>,
) -> Result<tokio::sync::broadcast::Receiver<Samples>, Error> {
    if let Some((audio, first)) = started {
        writer.write(&first).await?;
        return Ok(audio);
    }
    if out.resume {
        if let Ok(clip) = out.voice.announce(&resuming(target)).await {
            prompt(trunk, writer, clip).await?;
        }
        prompt(trunk, writer, Bytes::from_static(crate::guidance::TEN)).await?;
    }
    Ok(begin(pull, target, out.resume.then_some(arrived)).await?.samples)
}

async fn own_with_writer(
    (trunk, target, pull): (&Trunk, &Target, &mut crate::trunk::Pull),
    out: &Output,
    mut writer: super::output::Writer,
    arrived: tokio::time::Instant,
    started: Option<(tokio::sync::broadcast::Receiver<Samples>, Samples)>,
) -> Result<(), Error> {
    let mut audio = prepare_writer((trunk, target, pull), out, &mut writer, arrived, started).await?;
    let stay = tokio::time::sleep_until(arrived + trunk.stay());
    tokio::pin!(stay);
    let (mut stayed, mut first) = (out.resume, out.resume);
    loop {
        tokio::select! {
            () = &mut stay, if !stayed => {
                stayed = true;
                if let Some(feed) = pull.stay(target)? {
                    audio = feed.samples;
                }
            }
            samples = audio.recv() => {
                let samples = match samples {
                    Ok(samples) => samples,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                writer.write(&samples).await?;
                if std::mem::take(&mut first) {
                    pull.heard();
                }
            }
        }
    }
    writer.finish().await
}

/// The title's sound. A speaker on the Remote Control address has been told what is coming
/// and waits out the count from when it arrived; anyone else hears the title at once.
async fn begin(pull: &mut crate::trunk::Pull, target: &Target, counted_from: Option<tokio::time::Instant>) -> Result<super::Feed, Error> {
    match counted_from {
        Some(arrived) => {
            tokio::time::sleep_until(arrived + RESUME_AFTER).await;
            pull.qualify(target)
        }
        None => pull.start(target).await,
    }
}

/// How long the Remote Control address counts before it resumes a title.
const RESUME_AFTER: Duration = Duration::from_secs(10);
fn resuming(target: &Target) -> String {
    format!("You were listening to {}. Resuming in", target.title)
}

pub(crate) fn explanation(trunk: Trunk, ip: std::net::IpAddr, reason: String, mut out: Output) -> Body {
    let (send, recv) = tokio::sync::mpsc::channel(2);
    tokio::spawn(async move {
        let speak = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            trunk.direct_notice(ip, reason.clone());
            let clip = out.voice.announce(&reason).await.unwrap_or_else(|_| Bytes::from_static(crate::guidance::BUSY));
            if let Some(mut child) = out.encoder.take() {
                let input = child.stdin.take().ok_or_else(invalid)?;
                let stdout = child.stdout.take().ok_or_else(invalid)?;
                let feed = async {
                    let mut w = super::output::Writer::new(input, out.profile.0);
                    prompt(&trunk, &mut w, clip).await?;
                    w.finish().await
                };
                let (result, ()) = tokio::join!(feed, super::output::drain(stdout, send.clone()));
                result
            } else {
                send_clip(&send, clip).await
            }
        };
        tokio::select! { _ = send.closed() => {}, _ = speak => {} }
        drop(out.slot);
    });
    Body::from_stream(stream::unfold(recv, |mut rx| async move { Some((Ok::<_, std::convert::Infallible>(rx.recv().await?), rx)) }))
}

async fn send_clip(send: &Pieces, mut clip: Bytes) -> Result<(), Error> {
    let mut next = tokio::time::Instant::now();
    while clip.len() >= 4 {
        let len = 417 + usize::from((clip[2] >> 1) & 1);
        if clip.len() < len {
            return Err(invalid());
        }
        send.send(clip.split_to(len)).await.map_err(|_| Error::Closed)?;
        next += Duration::from_secs_f64(1152.0 / 44100.0);
        tokio::time::sleep_until(next).await;
    }
    Ok(())
}

async fn prompt(t: &Trunk, writer: &mut super::output::Writer, clip: Bytes) -> Result<(), Error> {
    let Ok(raw) = (t.decoder())(clip).await else { return Ok(()) };
    for frame in raw.chunks(3528) {
        let wide = frame.as_chunks::<2>().0.iter().flat_map(|v| [0, 0, v[0], v[1]]).collect::<Vec<_>>();
        writer.write(&Samples { data: wide.into(), rate: 44100, channels: 2 }).await?;
        tokio::time::sleep(Duration::from_secs_f64(frame.len() as f64 / 176400.0)).await;
    }
    Ok(())
}
