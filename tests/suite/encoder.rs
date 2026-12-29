//! The real encoder. Fails loudly when FFmpeg is not installed unless
//! `OPRY_ALLOW_MISSING_FFMPEG=1` is set explicitly (for FFmpeg-less Linux containers). It needs no network.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use opry::encode::{self, Format};
use opry::pcm;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn ffmpeg_is_installed() -> bool {
    Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn require_ffmpeg() -> bool {
    if ffmpeg_is_installed() {
        return true;
    }
    if std::env::var_os("OPRY_ALLOW_MISSING_FFMPEG").is_some_and(|v| v == "1") {
        // Explicit skip marker for container logs when FFmpeg is unavailable.
        #[allow(clippy::print_stderr)]
        {
            eprintln!("skipped: ffmpeg is not installed (OPRY_ALLOW_MISSING_FFMPEG=1)");
        }
        return false;
    }
    panic!("ffmpeg is not installed; install ffmpeg on PATH or set OPRY_ALLOW_MISSING_FFMPEG=1 for an FFmpeg-less container");
}

#[tokio::test]
async fn ffmpeg_makes_a_live_mp3_stream() {
    if !require_ffmpeg() {
        return;
    }
    let encoder = encode::ffmpeg(PathBuf::from("ffmpeg"))(Format::Mp3).unwrap();
    let (mut input, mut output, stopper) = (encoder.input, encoder.output, encoder.stopper);

    let feeding = tokio::spawn(async move {
        // Two seconds of silence, sent as fast as the encoder takes it.
        let _ = input.write_all(&vec![0u8; 2 * pcm::BYTES_PER_SEC]).await;
        input
    });
    let mut head = [0u8; 4096];
    tokio::time::timeout(Duration::from_secs(15), output.read_exact(&mut head)).await.expect("the encoder gave nothing in 15 seconds").unwrap();

    // An MPEG-1 Layer III frame header, with no tag in front of it: sync bits, then
    // 128 kbit/s at 44.1 kHz. The last two bits of the third byte are padding and private.
    assert!(
        head[0] == 0xFF && head[1] & 0xFE == 0xFA && head[2] & 0xFC == 0x90,
        "the stream starts with {:02X?}, not an MP3 frame at 128 kbit/s and 44.1 kHz",
        &head[..4]
    );

    stopper.stop().await;
    let _ = feeding.await;
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(5), output.read_to_end(&mut rest)).await;
    assert!(ended.is_ok(), "the stream did not end after the encoder was stopped");
}

#[tokio::test]
async fn a_missing_encoder_is_an_error() {
    assert!(encode::ffmpeg(PathBuf::from("no-such-encoder-program"))(Format::Mp3).is_err());
}

#[test]
fn the_encoder_is_told_to_write_a_plain_live_stream() {
    let args = encode::ffmpeg_args(Format::Mp3).join(" ");
    for part in ["-f s16le -ar 44100 -ac 2 -i pipe:0", "-b:a 128k", "-reservoir 0", "-write_xing 0", "-id3v2_version 0", "-f mp3 pipe:1"] {
        assert!(args.contains(part), "the encoder's arguments lack {part:?}: {args}");
    }
    // The stream every speaker plays is told exactly what it was before there were others.
    let before = "-hide_banner -loglevel error -fflags nobuffer -probesize 32 -analyzeduration 0 -f s16le -ar 44100 -ac 2 -i pipe:0 \
                  -vn -c:a libmp3lame -b:a 128k -reservoir 0 -write_xing 0 -id3v2_version 0 -flush_packets 1 -f mp3 pipe:1";
    assert_eq!(args, before);
    for (format, parts) in [
        (Format::Mp3High, ["-b:a 320k", "-reservoir 0", "-f mp3 pipe:1"]),
        (Format::Flac, ["-c:a flac", "-bitexact", "-f flac pipe:1"]),
        (Format::Wav, ["-c:a pcm_s16le", "-bitexact", "-f wav pipe:1"]),
    ] {
        let args = encode::ffmpeg_args(format).join(" ");
        for part in parts {
            assert!(args.contains(part) && args.contains("-f s16le -ar 44100 -ac 2 -i pipe:0"), "{format:?}'s arguments lack {part:?}: {args}");
        }
    }
}

/// Runs raw sound through the real encoder for a format and returns the stream.
async fn encoded(format: Format, raw: Vec<u8>) -> Vec<u8> {
    let encoder = encode::ffmpeg(PathBuf::from("ffmpeg"))(format).unwrap();
    let (mut input, mut output) = (encoder.input, encoder.output);
    let feeding = tokio::spawn(async move {
        let _ = input.write_all(&raw).await;
        let _ = input.shutdown().await;
    });
    let mut stream = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), output.read_to_end(&mut stream)).await.expect("the encoder did not finish").unwrap();
    let _ = feeding.await;
    stream
}

/// Sound that is not silence and does not repeat: a rising tone on the left, a falling one on the right.
fn sweep(seconds: usize) -> Vec<u8> {
    let frames = seconds * pcm::BYTES_PER_SEC / pcm::BYTES_PER_FRAME;
    let mut raw = Vec::with_capacity(frames * pcm::BYTES_PER_FRAME);
    for n in 0..frames {
        let t = n as f64 / f64::from(pcm::RATE);
        let (left, right) = ((6.0 * t * (300.0 + 200.0 * t)).sin(), (6.0 * t * (900.0 - 100.0 * t)).sin());
        raw.extend_from_slice(&((left * 12_000.0) as i16).to_le_bytes());
        raw.extend_from_slice(&((right * 12_000.0) as i16).to_le_bytes());
    }
    raw
}

#[tokio::test]
async fn the_lossless_formats_give_back_the_samples_that_went_in() {
    if !require_ffmpeg() {
        return;
    }
    // The encoder drops the first block it is given, so a listener's own stream leads with
    // silence. Past that, what comes out must be what went in, sample for sample.
    let lead = 17_640;
    let sound = sweep(3);
    let raw: Vec<u8> = vec![0u8; lead].into_iter().chain(sound.iter().copied()).collect();
    let decode = encode::ffmpeg_decoder(PathBuf::from("ffmpeg"));
    for (format, magic) in [(Format::Flac, &b"fLaC"[..]), (Format::Wav, &b"RIFF"[..])] {
        let stream = encoded(format, raw.clone()).await;
        assert!(stream.starts_with(magic), "{format:?} starts with {:02X?}", &stream[..4]);
        let back = decode(bytes::Bytes::from(stream)).await.unwrap();
        assert!(back.len() >= sound.len() && back.ends_with(&sound), "{format:?} changed the samples: {} bytes back for {} in", back.len(), sound.len());
    }
    // MP3 at either rate is not lossless, and is smaller for it. The higher rate is the larger.
    let (high, usual) = (encoded(Format::Mp3High, raw.clone()).await, encoded(Format::Mp3, raw.clone()).await);
    assert!(
        high[0] == 0xFF && high[1] & 0xFE == 0xFA && high[2] & 0xF0 == 0xE0,
        "the high stream starts with {:02X?}, not an MP3 frame at 320 kbit/s",
        &high[..4]
    );
    assert!(usual.len() * 2 < high.len() && high.len() * 2 < raw.len(), "sizes: {} usual, {} high, {} raw", usual.len(), high.len(), raw.len());
}
