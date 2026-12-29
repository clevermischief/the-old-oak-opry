//! One listener's own stream: raw sound in, the format that speaker plays out.
//!
//! The sound arrives in real time, so nothing is held here beyond the encoder's own pipes.
//! When the speaker leaves, the body is dropped: the sound's source goes with it, which lets
//! its listener go, and the encoder is stopped.

use std::convert::Infallible;

use axum::body::Body;
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::{self, BoxStream};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::AbortHandle;

use crate::encode::{Encoder, Stopper};

/// Silence sent ahead of the sound. The encoder drops the first block it is given while it
/// looks at its input (16,384 bytes); this is a tenth of a second, a little more than that.
pub(crate) const LEAD_IN: usize = 17_640;

/// Everything that ends with the speaker's connection.
struct Stream {
    // Rust drops fields in declaration order. Stop FFmpeg before closing its output pipe
    // so a listener leaving mid-packet does not look like a muxer failure.
    _stopper: Stopper,
    output: Box<dyn AsyncRead + Send + Unpin>,
    feed: AbortHandle,
    _slot: OwnedSemaphorePermit, // one of the few encoders of this kind that may run at once
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.feed.abort();
    }
}

/// Returns a body that is `sound` in the encoder's format. The stream ends when the sound does.
pub(crate) fn body(encoder: Encoder, mut sound: BoxStream<'static, Bytes>, slot: OwnedSemaphorePermit) -> Body {
    let Encoder { mut input, output, stopper, lead_in, .. } = encoder;
    let feed = tokio::spawn(async move {
        if lead_in > 0 && input.write_all(&vec![0u8; lead_in]).await.is_err() {
            return;
        }
        while let Some(piece) = sound.next().await {
            if input.write_all(&piece).await.is_err() {
                return;
            }
        }
        // The sound is over: closing the encoder's input lets it finish the stream.
        let _ = input.shutdown().await;
    });
    let stream = Stream { _stopper: stopper, output, feed: feed.abort_handle(), _slot: slot };
    Body::from_stream(stream::unfold(stream, |mut stream| async move {
        let mut buf = vec![0u8; 8192];
        let n = stream.output.read(&mut buf).await.ok().filter(|n| *n > 0)?;
        buf.truncate(n);
        Some((Ok::<_, Infallible>(Bytes::from(buf)), stream))
    }))
}
