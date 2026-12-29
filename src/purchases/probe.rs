//! Inspect the original in place. Only metadata and a checksum come back from the children.
use super::{Directory, Purchase};
use crate::direct::files::{Mark, Original, Refusal, Timeline};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const BAD: Refusal = Refusal::Unavailable("The purchased M4B could not be verified. Check that the book offers an M4B and sync again.");
#[derive(Deserialize)]
struct Report {
    streams: Vec<Stream>,
    format: Format,
    #[serde(default)]
    chapters: Vec<Chapter>,
}
#[derive(Deserialize)]
struct Stream {
    codec_name: String,
}
#[derive(Deserialize)]
struct Format {
    duration: String,
}
#[derive(Deserialize)]
struct Chapter {
    start_time: String,
    tags: Option<Tags>,
}
#[derive(Deserialize)]
struct Tags {
    title: Option<String>,
}

async fn inspect_metadata(path: &Path) -> Result<Report, Refusal> {
    let mut child = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name:format=duration:chapter=start_time:chapter_tags=title",
            "-of",
            "json",
            "-i",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| BAD)?;
    let mut reader = child.stdout.take().ok_or(BAD)?.take(2 * 1024 * 1024);
    let mut data = Vec::new();
    let status = timeout(Duration::from_secs(60), async {
        reader.read_to_end(&mut data).await?;
        if data.len() >= 2 * 1024 * 1024 {
            return Err(std::io::Error::other("Too many chapter marks."));
        }
        child.wait().await
    })
    .await
    .map_err(|_| BAD)?
    .map_err(|_| BAD)?;
    if !status.success() {
        return Err(BAD);
    }
    serde_json::from_slice(&data).map_err(|_| BAD)
}

async fn tag(path: &Path) -> Result<u64, Refusal> {
    let out = timeout(Duration::from_secs(180), Command::new("sha256sum").arg(path).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output())
        .await
        .map_err(|_| BAD)?
        .map_err(|_| BAD)?;
    let prefix = std::str::from_utf8(out.stdout.get(..16).ok_or(BAD)?).map_err(|_| BAD)?;
    if !out.status.success() {
        return Err(BAD);
    }
    u64::from_str_radix(prefix, 16).map_err(|_| BAD)
}

pub(super) async fn inspect(dir: Directory, path: PathBuf, expected: Vec<String>) -> Result<Purchase, Refusal> {
    let info = inspect_metadata(&path).await?;
    let duration = info.format.duration.parse::<f64>().map_err(|_| BAD)?;
    if !duration.is_finite() || duration <= 0.0 || duration > 30.0 * 86400.0 || !info.streams.first().is_some_and(|s| s.codec_name == "aac") {
        return Err(BAD);
    }
    let mut marks: Vec<Mark> = Vec::new();
    for (i, c) in info.chapters.into_iter().enumerate() {
        let raw_start = c.start_time.parse::<f64>().map_err(|_| BAD)?;
        // AAC encoder priming delay can produce a slight negative start on chapter 0.
        let start = if i == 0 && (-1.0..0.0).contains(&raw_start) { 0.0 } else { raw_start };
        let name = c.tags.and_then(|t| t.title).unwrap_or_else(|| format!("Chapter {}", i + 1));
        if i >= 4096 || name.len() > 512 || !(0.0..duration).contains(&start) || marks.last().is_some_and(|m| m.start >= start) {
            tracing::warn!(chapter_index = i, "purchased audio chapter metadata rejected");
            return Err(BAD);
        }
        marks.push(Mark { start, title: name });
    }
    // The catalog permits an empty chapter list when the file's numbering cannot be
    // matched to the published parts. The complete original is still available.
    if !expected.is_empty() && (expected.len() != marks.len() || !expected.iter().zip(&marks).all(|(a, b)| a.trim().eq_ignore_ascii_case(b.title.trim()))) {
        marks.clear();
    }
    let size = std::fs::metadata(&path).map_err(|_| BAD)?.len();
    let original = Original { size, content_type: "audio/mp4".into(), duration, tag: tag(&path).await? };
    Ok(Purchase { timeline: Timeline::held(vec![original], marks, vec![path]), _dir: dir })
}
