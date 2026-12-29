//! Controls in the saved audiobook's identified Now Playing bar.
use super::{
    catalog::nodes,
    reader::{Obj, Reader, Target},
    saved_player::{named, report},
};
use crate::{
    browser::{SeekTarget, cdp::invalid},
    integrations::SavedBooks,
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::sleep;

async fn bar(reader: &Reader, target: &Target, setup: &SavedBooks) -> io::Result<Obj> {
    named(reader, target.page.as_ref().ok_or_else(invalid)?, 110, &setup.player_bar).await?.ok_or_else(invalid)
}

async fn current(reader: &Reader, address: &str) -> io::Result<Target> {
    let target = reader.target().await?;
    if target.address != address || !reader.own_tab().await? {
        return Err(invalid());
    }
    Ok(target)
}

fn rate(label: &str, setup: &SavedBooks) -> Option<u16> {
    let text = label.strip_prefix(&setup.speed_prefix)?.strip_suffix('×')?;
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let whole: u16 = whole.parse().ok()?;
    let fraction = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u16>().ok()? * 10,
        2 => fraction.parse().ok()?,
        _ => return None,
    };
    let percent = whole.checked_mul(100)?.checked_add(fraction)?;
    (25..=400).contains(&percent).then_some(percent)
}

async fn speed_button(reader: &Reader, bar: &Obj, setup: &SavedBooks) -> io::Result<(Obj, String, u16)> {
    let mut found = None;
    for button in nodes(reader, bar, &[43]).await? {
        let label = reader.name(&button).await?;
        if let Some(percent) = rate(&label, setup)
            && found.replace((button, label, percent)).is_some()
        {
            return Err(invalid());
        }
    }
    found.ok_or_else(invalid)
}

pub(super) async fn describe(reader: &Reader, address: &str, setup: &SavedBooks, state: &mut Value) {
    if state["matched"] != true {
        return;
    }
    let Ok(target) = current(reader, address).await else { return };
    let Ok(bar) = bar(reader, &target, setup).await else { return };
    if let Ok((_, _, percent)) = speed_button(reader, &bar, setup).await {
        state["speed_percent"] = json!(percent);
    }
    for (field, label) in [("back", &setup.skip_back), ("forward", &setup.skip_forward), ("previous", &setup.previous), ("next", &setup.next)] {
        state["chapter_controls"][field] = json!(named(reader, &bar, 43, label).await.is_ok_and(|button| button.is_some()));
    }
}

async fn press(reader: &Reader, node: &Obj) -> io::Result<()> {
    if reader.ask::<_, bool>(node, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? { Ok(()) } else { Err(invalid()) }
}

fn landed(target: SeekTarget, before: &Value, after: &Value) -> bool {
    let Some(at) = after["timing"]["position_seconds"].as_i64() else { return false };
    let Some(was) = before["timing"]["position_seconds"].as_i64() else { return false };
    match target {
        SeekTarget::Relative(seconds) => {
            let Some(end) = before["timing"]["duration_seconds"].as_i64() else { return false };
            let expected = (was + i64::from(seconds)).clamp(0, end);
            (before["chapter"] == after["chapter"] && at.abs_diff(expected) <= 2)
                || (seconds > 0 && expected == end && before["chapter"] != after["chapter"] && at <= 2)
        }
        SeekTarget::PreviousChapter => before["chapter"] != after["chapter"] || (was > 0 && at <= 2 && at < was),
        SeekTarget::NextChapter => before["chapter"] != after["chapter"],
        _ => false,
    }
}

pub(super) async fn seek(reader: &Reader, address: &str, title: &str, setup: &SavedBooks, target: SeekTarget) -> io::Result<Value> {
    let label = match target {
        SeekTarget::Relative(-15) => &setup.skip_back,
        SeekTarget::Relative(15) => &setup.skip_forward,
        SeekTarget::PreviousChapter => &setup.previous,
        SeekTarget::NextChapter => &setup.next,
        _ => return Err(invalid()),
    };
    let start = current(reader, address).await?;
    let before = report(reader, &start, title, setup).await?;
    if before["matched"] != true {
        return Err(invalid());
    }
    let bar = bar(reader, &start, setup).await?;
    let button = named(reader, &bar, 43, label).await?.ok_or_else(invalid)?;
    if current(reader, address).await?.page != start.page {
        return Err(invalid());
    }
    press(reader, &button).await?;
    for _ in 0..12 {
        sleep(Duration::from_millis(140)).await;
        let now = current(reader, address).await?;
        if now.page != start.page {
            return Err(invalid());
        }
        let after = report(reader, &now, title, setup).await?;
        if after["matched"] == true && landed(target, &before, &after) {
            if before["playing"] == false && after["playing"] == true {
                crate::browser::agent::media("pause").await?;
                continue;
            }
            return Ok(super::book_seek::confirmed(&after));
        }
    }
    Err(invalid())
}

async fn menu(reader: &Reader, start: &Target, label: &str, setup: &SavedBooks) -> io::Result<Vec<(u16, Obj)>> {
    let page = start.page.as_ref().ok_or_else(invalid)?;
    let menu = named(reader, page, 33, label).await?.ok_or_else(invalid)?;
    let mut choices = Vec::new();
    for item in nodes(reader, &menu, &[45]).await? {
        choices.push((rate(&reader.name(&item).await?, setup).ok_or_else(invalid)?, item));
    }
    choices.sort_by_key(|(rate, _)| *rate);
    if choices.is_empty() || choices.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(invalid());
    }
    Ok(choices)
}

async fn wait_menu(reader: &Reader, address: &str, start: &Target, label: &str, setup: &SavedBooks) -> io::Result<Vec<(u16, Obj)>> {
    for _ in 0..8 {
        sleep(Duration::from_millis(100)).await;
        let now = current(reader, address).await?;
        if now.page != start.page {
            return Err(invalid());
        }
        if let Ok(choices) = menu(reader, &now, label, setup).await {
            return Ok(choices);
        }
    }
    Ok(Vec::new())
}

pub(super) async fn speed(reader: &Reader, address: &str, title: &str, setup: &SavedBooks, wanted: Option<u16>) -> io::Result<Value> {
    let start = current(reader, address).await?;
    let before = report(reader, &start, title, setup).await?;
    if before["matched"] != true {
        return Err(invalid());
    }
    let bar = bar(reader, &start, setup).await?;
    let (button, label, percent) = speed_button(reader, &bar, setup).await?;
    if menu(reader, &start, &label, setup).await.is_ok() {
        return Err(invalid());
    }
    press(reader, &button).await?;
    let choices = wait_menu(reader, address, &start, &label, setup).await?;
    let selected = wanted.and_then(|n| choices.iter().find(|(rate, _)| *rate == n));
    press(reader, selected.map_or(&button, |(_, node)| node)).await?;
    if choices.is_empty() {
        return Err(invalid());
    }
    if wanted.is_some() && selected.is_none() {
        return Ok(json!({"ok":true,"outside":true}));
    }
    let rates: Vec<_> = choices.iter().map(|(rate, _)| *rate).collect();
    for _ in 0..8 {
        sleep(Duration::from_millis(100)).await;
        let now = current(reader, address).await?;
        if now.page != start.page {
            return Err(invalid());
        }
        let state = report(reader, &now, title, setup).await?;
        if state["matched"] == true
            && state["chapter"] == before["chapter"]
            && speed_button(reader, &bar, setup).await.is_ok_and(|(_, _, n)| n == wanted.unwrap_or(percent))
        {
            return Ok(json!({"ok":true,"percent":wanted.unwrap_or(percent),"choices":rates}));
        }
    }
    Err(invalid())
}
