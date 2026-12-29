//! The private capture monitor feeds every speaker. Silence it before loading another audio part.
use std::{
    io,
    process::Stdio,
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

static TRANSPORT: AtomicU8 = AtomicU8::new(0);
/// The lane whose output is silenced.
static LANE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The output the driver is acting on: its lane's own, or the one output of a browser with no lanes.
fn monitor() -> (Option<String>, String) {
    let stage = super::stage::stage();
    match stage.active.clone().filter(|_| stage.routed) {
        Some(lane) => (Some(lane.clone()), format!("{}.monitor", super::stage::sink(&lane))),
        None => (None, format!("{}.monitor", super::stage::PARKING)),
    }
}

pub(super) fn reported(lane: &str) -> Option<&'static str> {
    if crate::lock(&LANE).as_deref().is_some_and(|silenced| silenced != lane) {
        return None;
    }
    match TRANSPORT.load(Ordering::Acquire) {
        1 => Some("paused"),
        2 => Some("playing"),
        _ => None,
    }
}

async fn pulse(args: &[&str]) -> io::Result<Vec<u8>> {
    let cmd = Command::new("pactl").args(args).env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output();
    let out = timeout(Duration::from_secs(2), cmd).await??;
    if !out.status.success() {
        return Err(io::Error::other("browser monitor unavailable"));
    }
    Ok(out.stdout)
}

async fn muted(monitor: &str) -> io::Result<bool> {
    match pulse(&["get-source-mute", monitor]).await?.as_slice() {
        b"Mute: yes\n" => Ok(true),
        b"Mute: no\n" => Ok(false),
        _ => Err(io::Error::other("unknown monitor mute state")),
    }
}

pub(super) struct QuietSeek {
    was_muted: bool,
    monitor: String,
}

impl QuietSeek {
    pub(super) async fn begin(playing: bool) -> io::Result<Self> {
        let (lane, monitor) = monitor();
        if let Some(lane) = &lane {
            super::stage::ensure_sink(lane).await?;
        }
        let was_muted = muted(&monitor).await?;
        if !was_muted {
            pulse(&["set-source-mute", &monitor, "1"]).await?;
            if !muted(&monitor).await? {
                return Err(io::Error::other("could not silence the browser monitor"));
            }
        }
        *crate::lock(&LANE) = lane;
        TRANSPORT.store(if playing { 2 } else { 1 }, Ordering::Release);
        Ok(Self { was_muted, monitor })
    }

    pub(super) async fn finish(self) -> io::Result<()> {
        if !self.was_muted {
            pulse(&["set-source-mute", &self.monitor, "0"]).await?;
            if muted(&self.monitor).await? {
                return Err(io::Error::other("could not restore the browser monitor"));
            }
        }
        Ok(())
    }
}

impl Drop for QuietSeek {
    fn drop(&mut self) {
        TRANSPORT.store(0, Ordering::Release);
    }
}
