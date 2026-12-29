//! A full recording with a dedicated player page, a track-local clock and named transport controls.
use super::{
    Desk, book_seek,
    catalog::names,
    reader::{Obj, Reader, Target},
    saved_player::{local_output, named},
    shop_player,
};
use crate::{
    browser::{BookCommand, SeekTarget, cdp::invalid},
    integrations::SavedBooks,
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::sleep;

pub(super) async fn identified(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Obj> {
    let page = target.page.as_ref().ok_or_else(invalid)?;
    if !reader.own_tab().await? || named(reader, page, 27, &format!("{}{title}", setup.cover_label)).await?.is_none() {
        return Err(invalid());
    }
    let path = target.address.strip_prefix(setup.origin()).and_then(|p| p.strip_prefix(&setup.book_path)).ok_or_else(invalid)?;
    if setup.address(path).as_deref() != Some(&target.address) {
        return Err(invalid());
    }
    Ok(page.clone())
}
pub(super) fn seconds(clock: &str) -> Option<u64> {
    let mut time = 0u64;
    let parts: Vec<_> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    for (i, p) in parts.iter().enumerate() {
        let n = p.parse::<u64>().ok()?;
        if i > 0 && (p.len() != 2 || n >= 60) {
            return None;
        }
        time = time.checked_mul(60)?.checked_add(n)?;
    }
    Some(time)
}
fn after(lines: &[String], label: &str) -> Option<u64> {
    seconds(lines.get(lines.iter().position(|s| s == label)? + 1)?.trim())
}
pub(super) fn rate(value: &str) -> Option<u16> {
    let (a, b) = value.split_once('.').unwrap_or((value, "0"));
    let whole = a.parse::<u16>().ok()?;
    if b.len() > 2 {
        return None;
    }
    let fraction = b.parse::<u16>().ok()?.checked_mul(if b.len() == 1 { 10 } else { 1 })?;
    let result = whole.checked_mul(100)?.checked_add(fraction)?;
    (25..=500).contains(&result).then_some(result)
}
/// What the player shows. It cannot be read while the page redraws its clock, so it is tried again a few times.
pub(super) async fn report(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    report_retries(reader, target, title, setup, 4).await
}

/// Fast single-pass read for startup polling so the outer poll loop drives retries without stalling.
pub(super) async fn report_fast(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    report_retries(reader, target, title, setup, 0).await
}

async fn report_retries(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks, retries: usize) -> io::Result<Value> {
    if setup.shop().is_some() {
        return if retries == 0 {
            shop_player::report_fast(reader, target, title, setup).await
        } else {
            shop_player::report(reader, target, title, setup).await
        };
    }
    let page = identified(reader, target, title, setup).await?;
    for _ in 0..retries {
        if let Ok(state) = read(reader, target, (title, setup), &page).await {
            return Ok(state);
        }
        sleep(Duration::from_millis(120)).await;
    }
    read(reader, target, (title, setup), &page).await
}

async fn read(reader: &Reader, target: &Target, (title, setup): (&str, &SavedBooks), page: &Obj) -> io::Result<Value> {
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let lines = names(reader, page, &[116]).await?;
    let chapter = lines.iter().position(|s| s == title).and_then(|i| lines.get(i + 1)).filter(|s| !s.trim().is_empty()).ok_or_else(invalid)?;
    let buttons = names(reader, page, &[43]).await?;
    let has = |s: &String| buttons.iter().filter(|l| *l == s).count() == 1;
    let playing = match (has(&labels.play), has(&labels.pause)) {
        (true, false) => false,
        (false, true) => true,
        _ => return Err(invalid()),
    };
    let pos = after(&lines, "Time since start of track:").ok_or_else(invalid)?;
    let left = after(&lines, "Time until end of track:").ok_or_else(invalid)?;
    let speed = lines.iter().find_map(|s| rate(s.strip_prefix(&setup.speed_prefix)?.strip_suffix("x)")?));
    let end = reader.target().await?;
    if end.page != target.page || end.address != target.address {
        return Err(invalid());
    }
    let seek = track_bounds(reader, target, pos + left).await;
    Ok(json!({"ok":true,"matched":true,"seek":seek,"playing":playing,"native_playing":playing && local_output().await,"visible_transport":true,
        "chapter":chapter,"speed_percent":speed,"timing":{"scope":"media","position_seconds":pos,"duration_seconds":pos+left},
        "chapter_controls":{"step_seconds":30,"back":has(&setup.skip_back),"forward":has(&setup.skip_forward),"previous":has(&setup.previous),"next":has(&setup.next)}}))
}
pub(super) async fn button(reader: &Reader, target: &Target, label: &str) -> io::Result<()> {
    let page = target.page.as_ref().ok_or_else(invalid)?;
    let b = named(reader, page, 43, label).await?.ok_or_else(invalid)?;
    let now = reader.target().await?;
    if now.page != target.page || now.address != target.address || !reader.own_tab().await? || !reader.act(&b).await? {
        return Err(invalid());
    }
    Ok(())
}
pub(super) async fn control(desk: &Desk, address: &str, title: &str, setup: &SavedBooks, cmd: BookCommand) -> io::Result<Value> {
    let target = desk.reader.target().await?;
    if target.address != address {
        return Err(invalid());
    }
    if setup.shop().is_some() {
        return shop_player::control(desk, &target, title, setup, cmd).await;
    }
    let state = report(&desk.reader, &target, title, setup).await?;
    let wanted = matches!(cmd, BookCommand::Play);
    if state["playing"] != wanted {
        let labels = setup.paged.as_ref().ok_or_else(invalid)?;
        button(&desk.reader, &target, if wanted { &labels.play } else { &labels.pause }).await?;
    }
    Ok(json!({"ok":true,"matched":true}))
}

async fn slider_value(reader: &Reader, slider: &Obj, prop: &str) -> io::Result<f64> {
    let v: zbus::OwnedVariant = reader.ask(slider, "org.freedesktop.DBus.Properties", "Get", &("org.a11y.atspi.Value", prop)).await?;
    f64::try_from(v).map_err(|_| invalid())
}
async fn slider(reader: &Reader, target: &Target) -> io::Result<Obj> {
    named(reader, target.page.as_ref().ok_or_else(invalid)?, 51, "Playback position").await?.ok_or_else(invalid)
}
async fn book_clock(reader: &Reader, slider: &Obj, state: &Value) -> io::Result<f64> {
    let first = slider_value(reader, slider, "MinimumValue").await?;
    let elapsed = state["timing"]["position_seconds"].as_u64().ok_or_else(invalid)?;
    Ok(first + elapsed as f64)
}
async fn seek_track(desk: &Desk, target: &Target, slider: &Obj, wanted: f64) -> io::Result<()> {
    let reader = &desk.reader;
    let min = slider_value(reader, slider, "MinimumValue").await?;
    let max = slider_value(reader, slider, "MaximumValue").await?;
    if !(min..=max).contains(&wanted) || max <= min {
        return Err(invalid());
    }
    let thumb = reader.area(slider).await?;
    let owner = if thumb.w >= 80 { slider.clone() } else { reader.parent(slider).await? };
    let rail = reader.area(&owner).await?;
    if rail.within(desk.screen.size()) != Some(rail) || rail.w < 80 || rail.h > 80 {
        return Err(invalid());
    }
    let point = (rail.x + ((wanted - min) / (max - min) * f64::from(rail.w - 1)).round() as i32, rail.centre().1);
    let hit: Obj = reader.ask(target.page.as_ref().ok_or_else(invalid)?, "org.a11y.atspi.Component", "GetAccessibleAtPoint", &(point.0, point.1, 0u32)).await?;
    if !super::book_player::contains(reader, &owner, hit).await? {
        return Err(invalid());
    }
    desk.screen.click(point)
}
async fn track_bounds(reader: &Reader, target: &Target, duration: u64) -> Option<Value> {
    let thumb = slider(reader, target).await.ok()?;
    let first = slider_value(reader, &thumb, "MinimumValue").await.ok()?;
    let last = slider_value(reader, &thumb, "MaximumValue").await.ok()?;
    (first >= 0.0 && last > first && (last - first - duration as f64).abs() <= 2.0)
        .then(|| json!({"scope":"book","first":first.ceil() as u64,"last":last.floor() as u64}))
}
async fn skip(reader: &Reader, target: &Target, setup: &SavedBooks, seconds: i32) -> io::Result<()> {
    let label = if seconds > 0 { &setup.skip_forward } else { &setup.skip_back };
    for _ in 0..seconds.unsigned_abs() / 15 {
        button(reader, target, label).await?;
        sleep(Duration::from_millis(240)).await;
    }
    Ok(())
}
pub(super) async fn seek(desk: &Desk, address: &str, title: &str, setup: &SavedBooks, action: SeekTarget) -> io::Result<Value> {
    let reader = &desk.reader;
    let start = reader.target().await?;
    if start.address != address {
        return Err(invalid());
    }
    if setup.shop().is_some() {
        return shop_player::seek(desk, &start, title, setup, action).await;
    }
    let before = report(reader, &start, title, setup).await?;
    let slider = slider(reader, &start).await?;
    let was = book_clock(reader, &slider, &before).await?;
    let mut wanted = None;
    match action {
        SeekTarget::Relative(n @ (-30 | -15 | 15 | 30)) => {
            skip(reader, &start, setup, n).await?;
            wanted = Some((was + f64::from(n)).max(0.0));
        }
        SeekTarget::PreviousChapter if before["timing"]["position_seconds"].as_u64().is_some_and(|s| s > 15) => {
            let first = slider_value(reader, &slider, "MinimumValue").await?;
            seek_track(desk, &start, &slider, first).await?;
            wanted = Some(first);
        }
        SeekTarget::PreviousChapter => button(reader, &start, &setup.previous).await?,
        SeekTarget::NextChapter => button(reader, &start, &setup.next).await?,
        SeekTarget::Book(sec) if !before["seek"].is_null() => {
            seek_track(desk, &start, &slider, sec.into()).await?;
            wanted = Some(sec.into());
        }
        _ => return Err(invalid()),
    }
    verify_seek(reader, &start, (title, setup), &before, wanted).await
}

async fn verify_seek(reader: &Reader, start: &Target, (title, setup): (&str, &SavedBooks), before: &Value, wanted: Option<f64>) -> io::Result<Value> {
    for _ in 0..10 {
        sleep(Duration::from_millis(120)).await;
        let after = report(reader, start, title, setup).await?;
        let now = book_clock(reader, &slider(reader, start).await?, &after).await?;
        let landed = wanted.map_or(after["chapter"] != before["chapter"], |at| (now - at).abs() <= 2.0);
        if landed && after["playing"] == before["playing"] {
            return Ok(book_seek::confirmed(&after));
        }
    }
    Err(invalid())
}
