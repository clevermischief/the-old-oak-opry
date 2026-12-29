//! Generated interface speech only. Source audio never enters this cache or the synthesizer.
use crate::{lock, trunk::Trunk};
use bytes::Bytes;
use std::{
    collections::HashMap,
    io,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{OnceCell, Semaphore},
    time::timeout,
};

pub(crate) const EMPTY: &[u8] = include_bytes!("../voice/clips/empty.mp3");
pub(crate) const BUSY: &[u8] = include_bytes!("../voice/clips/busy.mp3");
pub(crate) const SEEK_FAILED: &[u8] = include_bytes!("../voice/clips/seek.mp3");
pub(crate) const REWIND_FAILED: &[u8] = include_bytes!("../voice/clips/rewind.mp3");
pub(crate) const THREE: &[u8] = include_bytes!("../voice/clips/three.mp3");
pub(crate) const TEN: &[u8] = include_bytes!("../voice/clips/ten.mp3");
pub(crate) const QUIET: &[u8] = include_bytes!("../voice/clips/quiet.mp3");
pub(crate) const OPENING: &[u8] = include_bytes!("../voice/clips/opening.mp3");
pub(crate) const OPENING_MUSIC: &[u8] = include_bytes!("../voice/clips/opening_music.mp3");
pub(crate) const OPENING_STREAM: &[u8] = include_bytes!("../voice/clips/opening_stream.mp3");
pub(crate) const WAITING: &[u8] = include_bytes!("../voice/clips/waiting.mp3");

type Clip = Arc<OnceCell<Bytes>>;
pub(crate) struct Voice {
    titles: Mutex<HashMap<String, Clip>>,
    /// Opry's own fixed sentences, such as the sound check's. They are few and are kept.
    lines: Mutex<HashMap<String, Clip>>,
    renderer: Semaphore,
}

impl Voice {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { titles: Mutex::default(), lines: Mutex::default(), renderer: Semaphore::new(1) })
    }

    pub async fn announce(&self, text: &str) -> io::Result<Bytes> {
        let clip = lock(&self.titles).entry(text.into()).or_default().clone();
        self.say(clip, text).await
    }

    /// One of Opry's own fixed sentences, if it has been rendered. It never waits.
    pub fn line(&self, text: &str) -> Option<Bytes> {
        lock(&self.lines).get(text).and_then(|clip| clip.get().cloned())
    }

    async fn say(&self, clip: Clip, text: &str) -> io::Result<Bytes> {
        clip.get_or_try_init(|| async {
            let _permit = self.renderer.acquire().await.map_err(io::Error::other)?;
            timeout(Duration::from_secs(22), render(text)).await?
        })
        .await
        .cloned()
    }

    /// Warm only available title announcements after startup and inventory changes.
    pub async fn warm(self: Arc<Self>, trunk: Trunk) {
        for text in crate::soundcheck::lines() {
            let clip = lock(&self.lines).entry(text.clone()).or_default().clone();
            if self.say(clip, &text).await.is_err() {
                break;
            }
        }
        let mut changes = trunk.subscribe();
        loop {
            let titles = trunk.available_announcements();
            lock(&self.titles).retain(|text, _| titles.contains(text));
            for text in titles {
                if self.announce(&text).await.is_err() {
                    break;
                }
            }
            if trunk.is_closed() || changes.changed().await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

async fn render(text: &str) -> io::Result<Bytes> {
    let python = std::env::var_os("OPRY_VOICE_PYTHON").unwrap_or_else(|| "/opt/opry/tts/bin/python".into());
    let script = std::env::var_os("OPRY_VOICE_SCRIPT").unwrap_or_else(|| "/opt/opry/voice/render.py".into());
    let mut child = Command::new(python).arg(script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
    let missing = || io::Error::other("the voice process has no pipe");
    child.stdin.take().ok_or_else(missing)?.write_all(text.as_bytes()).await?;
    let mut output = Vec::new();
    child.stdout.take().ok_or_else(missing)?.take(1_000_001).read_to_end(&mut output).await?;
    if output.is_empty() || output.len() > 1_000_000 || !child.wait().await?.success() {
        return Err(io::Error::other("speech unavailable"));
    }
    Ok(Bytes::from(output))
}
