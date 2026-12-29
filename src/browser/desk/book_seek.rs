//! Map a verified book position into the current native media segment.
use super::{book_player, reader::Reader};
use crate::browser::{SeekTarget, cdp::invalid};
use serde_json::{Value, json};
use std::{io, process::Stdio, time::Duration};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

const SECOND: i64 = 1_000_000;
struct Segment {
    instance: String,
    position: i64,
    length: i64,
}

async fn native_segment() -> Option<Segment> {
    if !crate::browser::native::reaches_active().await {
        return None;
    }
    let run = Command::new("playerctl")
        .args(["--all-players", "metadata", "--format", "{{playerInstance}}|{{position}}|{{mpris:length}}"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = timeout(Duration::from_secs(1), run).await.ok()?.ok()?;
    let text = std::str::from_utf8(&out.stdout).ok()?.trim();
    let fields: Vec<_> = text.split('|').collect();
    let [name, pos, len] = fields.as_slice() else { return None };
    if !out.status.success() || name.is_empty() || name.starts_with('-') || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) {
        return None;
    }
    let (position, length) = (pos.parse().ok()?, len.parse().ok()?);
    if !(1..=864_000 * SECOND).contains(&length) || !(0..=length).contains(&position) {
        return None;
    }
    let instance = (*name).to_owned();
    let bus = zbus::Connection::session().await.ok()?;
    let service = format!("org.mpris.MediaPlayer2.{instance}");
    let result = bus
        .call_method(
            Some(service.as_str()),
            "/org/mpris/MediaPlayer2",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.mpris.MediaPlayer2.Player", "CanSeek"),
        )
        .await
        .ok()?;
    let value: zbus::OwnedVariant = result.body().deserialize().ok()?;
    bool::try_from(&value).ok()?.then_some(Segment { instance, position, length })
}

struct Window {
    segment: Segment,
    book: i64,
    first: i64,
    last: i64,
}

async fn window(report: &Value) -> Option<Window> {
    let clock = &report["timing"];
    if report["matched"] != true || clock["scope"] != "book" {
        return None;
    }
    let book = clock["position_seconds"].as_i64()?;
    let total = clock["duration_seconds"].as_i64()?;
    let segment = timeout(Duration::from_secs(2), native_segment()).await.ok()??;
    let first = (book - segment.position / SECOND).max(0);
    let last = (book + (segment.length - segment.position) / SECOND).min(total);
    Some(Window { segment, book, first, last })
}

pub(super) async fn bounds(report: &Value) -> Option<(i64, i64)> {
    let w = window(report).await?;
    Some((w.first, w.last))
}

pub(super) fn position(report: &Value) -> Option<u32> {
    if report["matched"] != true || report["timing"]["scope"] != "book" {
        return None;
    }
    report["timing"]["position_seconds"].as_u64()?.try_into().ok()
}

async fn whole(reader: &Reader, addresses: &[String], title: &str, state: &Value) -> bool {
    position(state).is_some() && state["chapter"].is_string() && book_player::named_page(reader, addresses, title).await.is_ok()
}

pub(super) async fn inspect(reader: &Reader, addresses: &[String], title: &str) -> io::Result<Value> {
    let mut report = book_player::report(reader, addresses, title).await?;
    if let [address] = addresses
        && let Some(setup) = crate::integrations::SavedBooks::for_address(address)
    {
        if setup.paged.is_some() {
            return Ok(report);
        }
        super::saved_transport::describe(reader, address, &setup, &mut report).await;
        return Ok(report);
    }
    if report["matched"] == true
        && let Some(rate) = super::speed::current(reader, addresses, title).await
    {
        report["speed_percent"] = json!(rate);
    }
    if whole(reader, addresses, title, &report).await {
        report["seek"] = json!({"scope":"book","first":0,"last":report["timing"]["duration_seconds"]});
    } else if let Some((first, last)) = bounds(&report).await {
        report["seek"] = json!({"scope":"media","first":first,"last":last});
    }
    Ok(report)
}

pub(super) fn confirmed(state: &Value) -> Value {
    json!({"ok":true,"confirmed":true,"timing":state["timing"],"chapter":state["chapter"]})
}

pub(super) async fn seek(desk: &super::Desk, addresses: &[String], title: &str, target: SeekTarget) -> io::Result<Value> {
    if let [address] = addresses
        && let Some(setup) = crate::integrations::SavedBooks::for_address(address)
    {
        if setup.paged.is_some() {
            return super::track_player::seek(desk, address, title, &setup, target).await;
        }
        return super::saved_transport::seek(&desk.reader, address, title, &setup, target).await;
    }
    let reader = &desk.reader;
    let state = book_player::report(reader, addresses, title).await?;
    let before = position(&state).ok_or_else(invalid)?;
    let total = u32::try_from(state["timing"]["duration_seconds"].as_u64().ok_or_else(invalid)?).map_err(|_| invalid())?;
    let dest = match target {
        SeekTarget::Book(n) => n,
        SeekTarget::Relative(n @ (-30 | 30)) => before.saturating_add_signed(n).min(total),
        _ => return Err(invalid()),
    };
    if before == dest {
        return Ok(confirmed(&state));
    }
    if dest <= total {
        let result = local(reader, addresses, title, dest).await?;
        if let Some(confirmed) = result.as_ref().filter(|v| v["confirmed"] == true) {
            return Ok(confirmed.clone());
        }
        if whole(reader, addresses, title, &state).await {
            return super::book_jump::jump(desk, addresses, title, &state, dest).await;
        }
        if let Some(result) = result {
            return Ok(result);
        }
    }
    Ok(json!({"ok":true,"outside":true}))
}

pub(super) async fn local(reader: &Reader, addresses: &[String], title: &str, dest: u32) -> io::Result<Option<Value>> {
    let initial = reader.target().await?;
    let first = local_once(reader, addresses, title, dest).await?;
    if first.as_ref().is_some_and(|r| r["confirmed"] == false) {
        let state = book_player::report(reader, addresses, title).await?;
        let current = reader.target().await?;
        // Independently rounded book and file clocks can be one second apart after a seek.
        if current.page == initial.page
            && current.address == initial.address
            && state["playing"] == false
            && position(&state).is_some_and(|p| p.abs_diff(dest) == 1)
        {
            return local_once(reader, addresses, title, dest).await;
        }
    }
    Ok(first)
}

async fn local_once(reader: &Reader, addresses: &[String], title: &str, dest: u32) -> io::Result<Option<Value>> {
    let start = reader.target().await?;
    let report = book_player::report(reader, addresses, title).await?;
    if position(&report) == Some(dest) {
        return Ok(Some(confirmed(&report)));
    }
    let Some(w) = window(&report).await else {
        return Ok(None);
    };
    let dest = i64::from(dest);
    if !(w.first..=w.last).contains(&dest) {
        return Ok(None);
    }
    let end = reader.target().await?;
    if start.address != end.address || start.page != end.page {
        return Err(invalid());
    }
    let micros = (w.segment.position + (dest - w.book) * SECOND).clamp(0, w.segment.length);
    let arg = format!("{}.{:06}", micros / SECOND, micros % SECOND);
    let cmd = Command::new("playerctl")
        .args(["--player", &w.segment.instance, "position", &arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status();
    if !timeout(Duration::from_secs(2), cmd).await??.success() {
        return Err(invalid());
    }
    for _ in 0..5 {
        sleep(Duration::from_millis(200)).await;
        let state = book_player::report(reader, addresses, title).await?;
        if state["matched"] != true {
            return Err(invalid());
        }
        if state["playing"] == report["playing"]
            && state["timing"]["scope"] == "book"
            && state["timing"]["position_seconds"].as_i64().is_some_and(|v| v.abs_diff(dest) <= if state["playing"] == true { 2 } else { 0 })
        {
            return Ok(Some(confirmed(&state)));
        }
    }
    Ok(Some(json!({"ok":true,"confirmed":false})))
}
