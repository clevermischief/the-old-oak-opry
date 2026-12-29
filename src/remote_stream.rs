//! Per-request spoken introductions precede the shared encoder on this HTTP body only.
//! `raw` speaks the same introductions as raw sound, for a listener sent a format of its own.
pub(crate) mod raw;

use crate::{
    browser::SeekTarget,
    guidance::{self, Voice},
    trunk::{Error, IntroKind, Listener, RemoteRequest},
};
use axum::body::Body;
use bytes::Bytes;
use futures_util::stream;
use std::{collections::VecDeque, convert::Infallible, sync::Arc, time::Duration};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep_until};

enum Step {
    Sound(Bytes),
    Announce(RemoteRequest, Arc<Voice>),
    Resume(RemoteRequest),
    Seek(RemoteRequest, Arc<str>, SeekTarget),
    Waiting(oneshot::Receiver<Result<Listener, Error>>, &'static [u8]),
    ChimeLoop,
    Quiet,
}

impl Step {
    fn sound(clip: &'static [u8]) -> Self {
        Self::Sound(Bytes::from_static(clip))
    }
}

struct Playback {
    steps: VecDeque<Step>,
    listener: Option<Listener>,
    next_frame: Instant,
}

fn remote_steps(target: Option<RemoteRequest>, voice: Arc<Voice>) -> VecDeque<Step> {
    match target {
        Some(target) => VecDeque::from([Step::Announce(target, voice)]),
        None => VecDeque::from([Step::sound(guidance::EMPTY), Step::Quiet]),
    }
}

pub(super) fn title_clip(kind: IntroKind) -> &'static [u8] {
    match kind {
        IntroKind::Audiobook => guidance::OPENING,
        IntroKind::Music => guidance::OPENING_MUSIC,
        IntroKind::WebStream => guidance::OPENING_STREAM,
        IntroKind::None => guidance::QUIET,
    }
}

fn title_steps(kind: IntroKind) -> VecDeque<Step> {
    // Speak the kind-aware cue immediately, pause ~2 s for fast loads, then play a gentle chime every ~3.5 s if still loading.
    VecDeque::from([Step::sound(title_clip(kind)), Step::sound(guidance::QUIET), Step::sound(guidance::QUIET), Step::ChimeLoop])
}

fn seek_steps(target: Option<(RemoteRequest, Arc<str>)>, seek: SeekTarget) -> VecDeque<Step> {
    match target {
        Some((target, socket)) => VecDeque::from([Step::sound(guidance::THREE), Step::Seek(target, socket, seek)]),
        None => VecDeque::from([Step::sound(guidance::EMPTY), Step::Quiet]),
    }
}

/// What a listener hears when a seek could not be confirmed.
fn seek_failed(seek: SeekTarget) -> &'static [u8] {
    if seek == SeekTarget::Relative(-30) { guidance::REWIND_FAILED } else { guidance::SEEK_FAILED }
}

async fn prepare(steps: &mut VecDeque<Step>, target: RemoteRequest, voice: Arc<Voice>) {
    if let Ok(clip) = voice.announce(&target.announcement).await {
        steps.extend([Step::Sound(clip), Step::sound(guidance::TEN), Step::Resume(target)]);
    } else {
        unavailable(steps);
    }
}

fn unavailable(steps: &mut VecDeque<Step>) {
    steps.extend([Step::sound(guidance::BUSY), Step::Quiet]);
}

pub(crate) fn remote(target: Option<RemoteRequest>, voice: Arc<Voice>) -> Body {
    Playback { steps: remote_steps(target, voice), listener: None, next_frame: Instant::now() }.body()
}

pub(crate) fn title(listener: Listener, kind: IntroKind) -> Body {
    Playback { steps: title_steps(kind), listener: Some(listener), next_frame: Instant::now() }.body()
}

pub(crate) fn seek(target: Option<(RemoteRequest, Arc<str>)>, seek: SeekTarget) -> Body {
    Playback { steps: seek_steps(target, seek), listener: None, next_frame: Instant::now() }.body()
}

impl Playback {
    fn body(self) -> Body {
        Body::from_stream(stream::unfold(self, |mut p| async move {
            let bytes = p.next().await?;
            Some((Ok::<_, Infallible>(bytes), p))
        }))
    }

    async fn next(&mut self) -> Option<Bytes> {
        loop {
            sleep_until(self.next_frame).await;
            if let Some(listener) = &mut self.listener {
                if self.steps.is_empty() || listener.delivering_title() {
                    self.steps.clear();
                    return listener.next().await;
                }
                listener.discard_waiting_audio();
            }
            let step = self.steps.pop_front()?;
            match step {
                Step::Sound(bytes) => return self.frame(bytes),
                Step::ChimeLoop => self.steps.extend([Step::sound(guidance::WAITING), Step::ChimeLoop]),
                Step::Quiet => self.steps.extend([Step::sound(guidance::QUIET), Step::Quiet]),
                Step::Announce(target, voice) => prepare(&mut self.steps, target, voice).await,
                Step::Seek(target, socket, seek) => {
                    self.steps.push_front(Step::Waiting(crate::browser::seek_track(target, socket, seek), seek_failed(seek)));
                }
                Step::Waiting(mut result, failed) => match result.try_recv() {
                    Ok(Ok(listener)) => self.listener = Some(listener),
                    Err(oneshot::error::TryRecvError::Empty) => {
                        self.steps.push_front(Step::Waiting(result, failed));
                        // Send one complete silent frame while the official player seeks.
                        let quiet = Bytes::from_static(guidance::QUIET);
                        let length = 417 + usize::from((quiet[2] >> 1) & 1);
                        return self.frame(quiet.slice(..length));
                    }
                    _ => self.steps.extend([Step::sound(failed), Step::Quiet]),
                },
                Step::Resume(target) => match target.listen() {
                    Ok(listener) => self.listener = Some(listener),
                    Err(_) => unavailable(&mut self.steps),
                },
            }
        }
    }

    fn frame(&mut self, mut bytes: Bytes) -> Option<Bytes> {
        // Every prompt is MPEG-1 Layer III at 128 kbps and 44.1 kHz. Yield whole frames;
        // an eager HTTP reader must still wait through the countdown before attaching.
        let mut length = 0;
        let mut frames = 0;
        while frames < 4 && length < bytes.len() {
            let header = bytes.get(length..length + 4)?;
            if header[..2] != [0xff, 0xfb] || header[2] & 0xfc != 0x90 {
                return None;
            }
            length += 417 + usize::from((header[2] >> 1) & 1);
            frames += 1;
        }
        if length > bytes.len() {
            return None;
        }
        let part = bytes.split_to(length);
        if !bytes.is_empty() {
            self.steps.push_front(Step::Sound(bytes));
        }
        let duration = Duration::from_secs_f64(f64::from(frames) * 1152.0 / 44100.0);
        self.next_frame = self.next_frame.max(Instant::now() - Duration::from_millis(30)) + duration;
        Some(part)
    }
}
