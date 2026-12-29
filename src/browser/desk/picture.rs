//! A captured picture leaves as a JPEG. The encoder is a separate program fed in memory.
use crate::browser::cdp::invalid;
use std::{io, process::Stdio, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The display's pixels (blue, green, red, unused) as the plain picture format the encoder reads.
pub(super) fn portable(pixels: &[u8], width: usize, height: usize) -> io::Result<Vec<u8>> {
    if width == 0 || height == 0 || pixels.len() != width * height * 4 {
        return Err(io::Error::other("the display gave an unexpected picture format"));
    }
    let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
    out.reserve(width * height * 3);
    for [blue, green, red, _] in pixels.as_chunks::<4>().0 {
        out.extend_from_slice(&[*red, *green, *blue]);
    }
    Ok(out)
}

pub(super) fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let group = u32::from(chunk[0]) << 16 | u32::from(*chunk.get(1).unwrap_or(&0)) << 8 | u32::from(*chunk.get(2).unwrap_or(&0));
        for place in 0..4 {
            if place <= chunk.len() {
                out.push(char::from(LETTERS[(group >> (18 - 6 * place) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The live picture is sent many times a second and is kept light. A cover is taken once and kept.
pub(super) const VIEW_QUALITY: u8 = 60;
pub(super) const KEPT_QUALITY: u8 = 88;

pub(super) async fn encode(pixels: &[u8], width: usize, height: usize, quality: u8) -> io::Result<String> {
    let raw = pixels.to_vec();
    let plain = tokio::task::spawn_blocking(move || portable(&raw, width, height)).await.map_err(io::Error::other)??;
    let mut child = Command::new("cjpeg")
        .args(["-quality", &quality.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().ok_or_else(invalid)?;
    // Feed and read at once: the encoder starts writing before it has read everything.
    let feed = tokio::spawn(async move { input.write_all(&plain).await });
    let done = timeout(Duration::from_secs(4), child.wait_with_output()).await??;
    feed.await.map_err(io::Error::other)??;
    if !done.status.success() || done.stdout.is_empty() {
        return Err(io::Error::other("the picture encoder failed"));
    }
    Ok(base64(&done.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_pads_short_endings() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xd8, 0xff]), "/9j/");
    }

    #[test]
    fn pixels_are_reordered_and_the_unused_byte_dropped() {
        let picture = portable(&[1, 2, 3, 9, 4, 5, 6, 9], 2, 1).unwrap();
        assert_eq!(picture, b"P6\n2 1\n255\n\x03\x02\x01\x06\x05\x04");
        assert!(portable(&[1, 2, 3], 1, 1).is_err());
        assert!(portable(&[], 0, 0).is_err());
    }
}
