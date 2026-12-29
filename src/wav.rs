//! Pure-Rust streaming WAV muxer, header reader, and PCM converter.
//!
//! Eliminates FFmpeg subprocess startup (~265 ms) and steady-state pipe buffering (~60 ms) for
//! uncompressed WAV streams while matching FFmpeg's bit-exact 44-byte streaming RIFF header.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::encode::{Encoder, Stopper};

/// Standard 44-byte streaming RIFF/WAVE header with unknown length (`0xFFFFFFFF`).
pub fn header(rate: u32, channels: u16, bits: u8) -> [u8; 44] {
    let block_align = channels.saturating_mul(u16::from(bits) / 8);
    let byte_rate = rate.saturating_mul(u32::from(block_align));
    let mut out = [0u8; 44];
    out[0..4].copy_from_slice(b"RIFF");
    out[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    out[8..12].copy_from_slice(b"WAVE");
    out[12..16].copy_from_slice(b"fmt ");
    out[16..20].copy_from_slice(&16u32.to_le_bytes());
    out[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    out[22..24].copy_from_slice(&channels.to_le_bytes());
    out[24..28].copy_from_slice(&rate.to_le_bytes());
    out[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    out[32..34].copy_from_slice(&block_align.to_le_bytes());
    out[34..36].copy_from_slice(&u16::from(bits).to_le_bytes());
    out[36..40].copy_from_slice(b"data");
    out[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    out
}

/// Pure-Rust live WAV encoder: emits the 44-byte RIFF header immediately, then forwards raw PCM
/// bytes with zero buffering delay and no child process.
pub fn encoder(rate: u32, channels: u16, bits: u8) -> Encoder {
    let (in_write, mut in_read) = tokio::io::duplex(65_536);
    let (mut out_write, out_read) = tokio::io::duplex(65_536);
    let hdr = header(rate, channels, bits);
    let task = tokio::spawn(async move {
        if out_write.write_all(&hdr).await.is_err() {
            return;
        }
        let mut buf = [0u8; 8192];
        while let Ok(n) = in_read.read(&mut buf).await {
            if n == 0 || out_write.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
        let _ = out_write.shutdown().await;
    });
    Encoder { input: Box::new(in_write), output: Box::new(out_read), stopper: Stopper::task(task.abort_handle()), lead_in: 0, prime_shared: false }
}

/// Reads a streaming RIFF/WAVE header up to the start of the `data` payload, returning
/// `(sample_rate, channels, bits_per_sample)`. Handles both 16-byte PCM `fmt ` and 40-byte
/// `WAVE_FORMAT_EXTENSIBLE` chunks as well as intermediate `LIST`/`fact` chunks.
pub async fn read_header<R: AsyncRead + Unpin>(pipe: &mut R) -> io::Result<(u32, u16, u16)> {
    let mut riff = [0u8; 12];
    pipe.read_exact(&mut riff).await?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a WAV stream"));
    }
    let mut fmt = None;
    for _ in 0..32 {
        let mut chunk = [0u8; 8];
        pipe.read_exact(&mut chunk).await?;
        let id = &chunk[0..4];
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as usize;
        if id == b"data" {
            return fmt.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "WAV missing fmt chunk"));
        }
        if size > 65_536 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "WAV chunk too large"));
        }
        let padded = size + (size & 1);
        let mut body = vec![0u8; padded];
        pipe.read_exact(&mut body).await?;
        if id == b"fmt " && body.len() >= 16 {
            let channels = u16::from_le_bytes([body[2], body[3]]);
            let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let bits = u16::from_le_bytes([body[14], body[15]]);
            fmt = Some((rate, channels, bits));
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "WAV missing data chunk"))
}

/// Converts native `s32le` PCM (1 or 2 channels) directly into stereo 16-bit or 24-bit WAV PCM
/// without spawning an FFmpeg process.
pub fn s32_to_wav_pcm(s32: &[u8], in_channels: u16, out_bits: u8) -> Vec<u8> {
    let bytes_per_sample = if out_bits == 24 { 3 } else { 2 };
    let samples = s32.len() / 4;
    let out_samples = if in_channels == 1 { samples * 2 } else { samples };
    let mut out = Vec::with_capacity(out_samples * bytes_per_sample);
    for sample in s32.as_chunks::<4>().0 {
        let bytes = if out_bits == 24 { &sample[1..4] } else { &sample[2..4] };
        out.extend_from_slice(bytes);
        if in_channels == 1 {
            out.extend_from_slice(bytes);
        }
    }
    out
}

/// Extracts `(codec_name, bits)` from FFmpeg's `Input #0` `Stream #0:... Audio:` stderr line so
/// direct playback does not need a separate `ffprobe` process.
pub fn parse_input_audio(line: &str) -> Option<(String, u32)> {
    let after = line.split_once("Audio: ")?.1;
    let codec = after.split(|c: char| c.is_whitespace() || c == ',').next()?.trim();
    if codec.is_empty() {
        return None;
    }
    let bits = parse_bits(after);
    Some((codec.to_owned(), bits))
}

fn parse_bits(desc: &str) -> u32 {
    if let Some((_, rest)) = desc.split_once('(')
        && let Some((num, _)) = rest.split_once(" bit)")
        && let Ok(n) = num.trim().parse::<u32>()
    {
        return n;
    }
    for part in desc.split(',').map(str::trim) {
        match part.split_whitespace().next().unwrap_or_default() {
            "u8" | "u8p" => return 8,
            "s16" | "s16p" => return 16,
            "s24" | "s24p" => return 24,
            "s32" | "s32p" => return 32,
            _ => {}
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_matches_ffmpeg_bitexact_streaming_wav() {
        let hdr = header(44_100, 2, 16);
        let expected = [
            0x52, 0x49, 0x46, 0x46, 0xff, 0xff, 0xff, 0xff, 0x57, 0x41, 0x56, 0x45, 0x66, 0x6d, 0x74, 0x20, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00,
            0x44, 0xac, 0x00, 0x00, 0x10, 0xb1, 0x02, 0x00, 0x04, 0x00, 0x10, 0x00, 0x64, 0x61, 0x74, 0x61, 0xff, 0xff, 0xff, 0xff,
        ];
        assert_eq!(hdr, expected);
    }

    #[tokio::test]
    async fn read_header_parses_standard_and_extensible_wav_with_list_chunk() {
        let mut data = header(44_100, 2, 16).to_vec();
        data.extend_from_slice(&[1, 2, 3, 4]);
        let mut cursor = io::Cursor::new(data);
        assert_eq!(read_header(&mut cursor).await.unwrap(), (44_100, 2, 16));
        let mut rest = [0u8; 4];
        cursor.read_exact(&mut rest).await.unwrap();
        assert_eq!(rest, [1, 2, 3, 4]);

        // Extensible 40-byte fmt + LIST chunk before data (as FFmpeg writes for pcm_s32le)
        let mut ext = Vec::new();
        ext.extend_from_slice(b"RIFF\xff\xff\xff\xffWAVEfmt ");
        ext.extend_from_slice(&40u32.to_le_bytes());
        let mut fmt = [0u8; 40];
        fmt[0..2].copy_from_slice(&0xfffeu16.to_le_bytes());
        fmt[2..4].copy_from_slice(&2u16.to_le_bytes());
        fmt[4..8].copy_from_slice(&48_000u32.to_le_bytes());
        fmt[14..16].copy_from_slice(&32u16.to_le_bytes());
        ext.extend_from_slice(&fmt);
        ext.extend_from_slice(b"LIST");
        ext.extend_from_slice(&4u32.to_le_bytes());
        ext.extend_from_slice(b"INFO");
        ext.extend_from_slice(b"data\xff\xff\xff\xff\xaa\xbb");
        let mut cursor = io::Cursor::new(ext);
        assert_eq!(read_header(&mut cursor).await.unwrap(), (48_000, 2, 32));
        let mut tail = [0u8; 2];
        cursor.read_exact(&mut tail).await.unwrap();
        assert_eq!(tail, [0xaa, 0xbb]);
    }

    #[test]
    fn s32_to_wav_pcm_converts_mono_and_stereo_16_and_24_bit() {
        let s32 = [0x11, 0x22, 0x33, 0x44];
        assert_eq!(s32_to_wav_pcm(&s32, 1, 16), vec![0x33, 0x44, 0x33, 0x44]);
        assert_eq!(s32_to_wav_pcm(&s32, 1, 24), vec![0x22, 0x33, 0x44, 0x22, 0x33, 0x44]);
        let stereo = [0x01, 0x02, 0x03, 0x04, 0x11, 0x12, 0x13, 0x14];
        assert_eq!(s32_to_wav_pcm(&stereo, 2, 16), vec![0x03, 0x04, 0x13, 0x14]);
        assert_eq!(s32_to_wav_pcm(&stereo, 2, 24), vec![0x02, 0x03, 0x04, 0x12, 0x13, 0x14]);
    }

    #[test]
    fn parse_input_audio_extracts_codec_and_bit_depth() {
        assert_eq!(parse_input_audio("  Stream #0:0: Audio: flac, 48000 Hz, stereo, s32 (24 bit)"), Some(("flac".into(), 24)));
        assert_eq!(parse_input_audio("  Stream #0:0(und): Audio: aac (LC) (mp4a / 0x6134706D), 22050 Hz, mono, fltp, 64 kb/s"), Some(("aac".into(), 0)));
        assert_eq!(parse_input_audio("  Stream #0:0: Audio: pcm_s16le, 44100 Hz, mono, s16, 705 kb/s"), Some(("pcm_s16le".into(), 16)));
    }
}
