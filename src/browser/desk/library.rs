//! Read a bounded set of link targets and control labels from the current document.
//! Only counts and known labels leave the agent. An observation is never a complete catalog.
use super::{
    origin,
    reader::{Obj, Reader},
};
use crate::browser::cdp::invalid;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};
use zbus::OwnedVariant;

const LINK: u32 = 88;
const BUTTON: u32 = 43;
const HEADING: u32 = 83;
const LIMIT: i32 = 96;

pub(super) async fn inspect(reader: &Reader, site: &str, prefix: &str) -> io::Result<Value> {
    let target = reader.target().await?;
    if !origin(&target.address).eq_ignore_ascii_case(site) || target.page.is_none() {
        return Ok(json!({"ok":true,"on_site":false}));
    }
    let page = target.page.as_ref().ok_or_else(invalid)?;
    // A slow or changing page should leave the parent able to retry.
    let (loans, recordings, labels, limited) = timeout(Duration::from_secs(4), observe(reader, page, site, prefix)).await.map_err(|_| invalid())??;
    let player = if loan_parts(&target.address, site, prefix).is_some() { player_clock().await } else { None };
    let end = reader.target().await?;
    if end.address != target.address || end.page != target.page {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"on_site":true,"loans":loans,"recordings":recordings,"labels":labels,"limited":limited,"player":player}))
}

fn loan_parts<'a>(address: &'a str, site: &str, prefix: &str) -> Option<(&'a str, &'a str)> {
    let path = address.get(site.len()..)?;
    if !address.get(..site.len())?.eq_ignore_ascii_case(site) {
        return None;
    }
    let (loan, recording) = path.strip_prefix(prefix)?.split_once('/')?;
    let opaque = |s: &str| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    (opaque(loan) && opaque(recording)).then_some((loan, recording))
}

async fn observe(reader: &Reader, page: &Obj, site: &str, prefix: &str) -> io::Result<(usize, usize, BTreeSet<&'static str>, bool)> {
    let links = reader.matching(page, &[], &[LINK], LIMIT + 1).await?;
    let controls = reader.matching(page, &[], &[BUTTON, HEADING], LIMIT + 1).await?;
    let mut limited = links.len() > LIMIT as usize || controls.len() > LIMIT as usize;
    let mut loans = BTreeSet::new();
    let mut recordings = BTreeSet::new();
    for obj in links.iter().take(LIMIT as usize) {
        let uri: io::Result<String> = reader.ask(obj, "org.a11y.atspi.Hyperlink", "GetURI", &(0i32,)).await;
        let Ok(uri) = uri else {
            limited = true;
            continue;
        };
        if let Some((loan, item)) = loan_parts(&uri, site, prefix) {
            loans.insert((loan.to_owned(), item.to_owned()));
            recordings.insert(item.to_owned());
        }
    }
    let mut labels = BTreeSet::new();
    for obj in controls.iter().take(LIMIT as usize) {
        let value: OwnedVariant = reader.ask(obj, "org.freedesktop.DBus.Properties", "Get", &("org.a11y.atspi.Accessible", "Name")).await?;
        let name = <&str>::try_from(&value).map_err(|_| invalid())?;
        for word in name.split(|c: char| !c.is_alphabetic()) {
            if let Some(label) =
                ["audiobooks", "loans", "libraries", "cards", "chapter", "chapters", "contents", "due"].into_iter().find(|s| s.eq_ignore_ascii_case(word))
            {
                labels.insert(label);
            }
        }
    }
    Ok((loans.len(), recordings.len(), labels, limited))
}

pub(super) async fn native_title(title: &str) -> bool {
    if !crate::browser::native::reaches_active().await {
        return false;
    }
    let run = Command::new("playerctl")
        .args(["--all-players", "metadata", "--format", "{{xesam:title}}|{{xesam:album}}"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let Ok(Ok(out)) = timeout(Duration::from_secs(1), run).await else {
        return false;
    };
    let report = String::from_utf8_lossy(&out.stdout);
    out.status.success() && report.trim().lines().count() == 1 && report.trim().split('|').any(|s| s.trim().eq_ignore_ascii_case(title))
}

/// Read timing from exactly one native session. Unknown or ambiguous timing stays absent.
pub(super) async fn player_clock() -> Option<Value> {
    if !crate::browser::native::reaches_active().await {
        return None;
    }
    let run = Command::new("playerctl")
        .args(["--all-players", "metadata", "--format", "{{status}}|{{position}}|{{mpris:length}}"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = timeout(Duration::from_secs(1), run).await.ok()?.ok()?;
    if !output.status.success() {
        return None;
    }
    let report = std::str::from_utf8(&output.stdout).ok()?.trim();
    let mut fields = report.split('|');
    let status = fields.next()?;
    let position = fields.next()?.parse::<u64>().ok()?;
    let duration = fields.next()?.parse::<u64>().ok()?;
    if fields.next().is_some() || !matches!(status, "Playing" | "Paused") || duration == 0 || position > duration {
        return None;
    }
    Some(json!({"state":status,"position_seconds":position/1_000_000,"duration_seconds":duration/1_000_000}))
}
