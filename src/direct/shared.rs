//! The standard MP3 encoder belongs to the account's live recording. Its listeners join at a frame boundary.
use super::{
    output::{Writer, encoder_from},
    session::Samples,
};
use crate::{encode::Format, lock, trunk::Error};
use bytes::Bytes;
use std::sync::{Arc, Mutex};
use tokio::{io::AsyncReadExt, sync::broadcast};

#[derive(Default, Clone)]
pub(super) struct Shared(Arc<Mutex<Option<broadcast::WeakSender<Bytes>>>>);

pub(crate) struct Feed {
    pub(super) samples: broadcast::Receiver<Samples>,
    pub(super) shared: Shared,
}

impl Feed {
    pub fn mp3(self) -> Result<broadcast::Receiver<Bytes>, Error> {
        let mut current = lock(&self.shared.0);
        if let Some(active) = current.as_ref().and_then(|weak| weak.upgrade())
            && active.receiver_count() > 0
        {
            return Ok(active.subscribe());
        }
        let (send, receive) = broadcast::channel(64);
        *current = Some(send.downgrade());
        let mut samples = self.samples;
        tokio::spawn(async move {
            let Ok(first) = samples.recv().await else { return };
            let shape = (first.rate, first.channels);
            let Ok(mut child) = encoder_from(Format::DEFAULT, shape, (44100, 16)) else { return };
            let (Some(input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) else { return };
            let feed = async move {
                let mut writer = Writer::with_input(input, shape);
                writer.write(&first).await?;
                loop {
                    match samples.recv().await {
                        Ok(s) => writer.write(&s).await?,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                writer.finish().await
            };
            // Session::track already paces PCM cleanly; emit complete MP3 frames immediately without drift.
            let frames = async {
                let mut frame = [0; 418];
                while output.read_exact(&mut frame[..4]).await.is_ok() {
                    if frame[..2] != [0xff, 0xfb] || frame[2] & 0xfc != 0x90 {
                        break;
                    }
                    let size = 417 + usize::from((frame[2] >> 1) & 1);
                    if output.read_exact(&mut frame[4..size]).await.is_err() || send.send(Bytes::copy_from_slice(&frame[..size])).is_err() {
                        break;
                    }
                }
            };
            tokio::select! { _ = send.closed() => {}, _ = async { let _ = tokio::join!(feed, frames); } => {} }
            drop(child);
        });
        Ok(receive)
    }
}
