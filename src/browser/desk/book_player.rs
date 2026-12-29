//! Identify the open recording and read its own whole-book timeline.
use super::{
    catalog::{names, nodes},
    library::{native_title, player_clock},
    reader::{Obj, Reader},
};
use crate::browser::cdp::invalid;
use crate::browser::{BookCommand, agent::media};
use serde_json::{Value, json};
use std::io;

pub(super) fn duration(text: &str) -> Option<u64> {
    let mut words = text.split_whitespace();
    let mut previous = u64::MAX;
    let mut seconds = 0u64;
    while let Some(number) = words.next() {
        let n = if number == "one" { 1 } else { number.parse::<u64>().ok()? };
        let unit = match words.next()?.trim_end_matches('s') {
            "hour" => 3600,
            "minute" => 60,
            "second" => 1,
            _ => return None,
        };
        if unit >= previous {
            return None;
        }
        previous = unit;
        seconds = seconds.checked_add(n.checked_mul(unit)?)?;
    }
    (previous != u64::MAX && seconds <= 864_000).then_some(seconds)
}

fn one_time(labels: &[String], suffix: &str) -> Option<u64> {
    let mut values = labels.iter().filter_map(|s| s.trim().strip_suffix(suffix));
    let first = duration(values.next()?)?;
    values.all(|s| duration(s) == Some(first)).then_some(first)
}

fn book_clock(labels: &[String]) -> Option<Value> {
    let position = one_time(labels, " elapsed")?;
    let total = position + one_time(labels, " remaining")?;
    (total > 0 && total <= 864_000).then(|| json!({"scope":"book","position_seconds":position,"duration_seconds":total}))
}

fn announces(labels: &[String], title: &str) -> bool {
    let title = title.to_lowercase();
    labels.iter().any(|s| {
        let line = s.trim().to_lowercase();
        let Some((mode, credit)) = line.split_once(" mode. ") else { return false };
        matches!(mode, "you are in navigating" | "you are in listening") && credit.strip_prefix(&title).is_some_and(|rest| rest.starts_with(", "))
    })
}

pub(super) async fn named_page(reader: &Reader, addresses: &[String], title: &str) -> io::Result<Obj> {
    let target = reader.target().await?;
    let p = target.page.ok_or_else(invalid)?;
    if !addresses.iter().any(|a| Some(a.as_str()) == target.address.split('#').next())
        || !reader.own_tab().await?
        || !reader.name(&p).await?.rsplit_once(" - Open: ").is_some_and(|(_, t)| t.trim().eq_ignore_ascii_case(title))
    {
        return Err(invalid());
    }
    Ok(p)
}

pub(super) async fn report(reader: &Reader, addresses: &[String], title: &str) -> io::Result<Value> {
    report_mode(reader, addresses, title, false).await
}

pub(super) async fn report_fast(reader: &Reader, addresses: &[String], title: &str) -> io::Result<Value> {
    report_mode(reader, addresses, title, true).await
}

async fn report_mode(reader: &Reader, addresses: &[String], title: &str, fast: bool) -> io::Result<Value> {
    let start = reader.target().await?;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    let path = start.address.split('#').next().ok_or_else(invalid)?;
    if !addresses.iter().any(|address| address == path) || !reader.own_tab().await? {
        return Ok(json!({"ok":true,"matched":false}));
    }
    if let Some(setup) = crate::integrations::SavedBooks::for_address(path) {
        return if fast {
            super::saved_player::report_fast(reader, &start, title, &setup).await
        } else {
            super::saved_player::report(reader, &start, title, &setup).await
        };
    }
    let labels = names(reader, page, &[116]).await?;
    let contents_open = labels.iter().any(|s| s.eq_ignore_ascii_case("You are in a dialog -- Contents."));
    let named_document = reader.name(page).await?.rsplit_once(" - Open: ").is_some_and(|(_, t)| t.trim().eq_ignore_ascii_case(title));
    let speed_open = labels.iter().any(|s| s.eq_ignore_ascii_case("You are in a dialog -- Playback Speed."));
    let identified = ((contents_open || speed_open) && named_document)
        || announces(&labels, title)
        || names(reader, page, &[83]).await?.iter().any(|n| n.trim().eq_ignore_ascii_case(title))
        || native_title(title).await;
    let buttons = names(reader, page, &[43]).await?;
    let clock = player_clock().await;
    let play = buttons.iter().filter(|n| n.trim().eq_ignore_ascii_case("play")).count();
    let pause = buttons.iter().filter(|n| n.trim().eq_ignore_ascii_case("pause")).count();
    let button_state = match (play, pause) {
        (1, 0) => Some(false),
        (0, 1) => Some(true),
        _ => None,
    };
    let end = reader.target().await?;
    if !identified || (clock.is_none() && button_state.is_none()) || start.address != end.address || start.page != end.page {
        return Ok(json!({"ok":true,"matched":false}));
    }
    let native_playing = clock.as_ref().is_some_and(|c| c["state"] == "Playing");
    let playing = button_state.unwrap_or(native_playing);
    let timing = book_clock(&labels)
        .or_else(|| clock.as_ref().map(|c| json!({"scope":"media","position_seconds":c["position_seconds"],"duration_seconds":c["duration_seconds"]})));
    let chapter = buttons.iter().find_map(|s| s.strip_suffix(" . TABLE OF CONTENTS").filter(|s| !s.is_empty() && s.len() <= 200));
    Ok(
        json!({"ok":true,"matched":true,"playing":playing,"native":clock.is_some(),"native_playing":native_playing,"visible_transport":button_state.is_some(),"contents_open":contents_open,"timing":timing,"chapter":chapter}),
    )
}

pub(super) async fn control(desk: &super::Desk, addresses: &[String], title: &str, cmd: BookCommand) -> io::Result<Value> {
    if let [address] = addresses
        && let Some(setup) = crate::integrations::SavedBooks::for_address(address)
    {
        return super::saved_player::control(desk, address, title, &setup, cmd).await;
    }
    let state = report(&desk.reader, addresses, title).await?;
    if state["matched"] != true {
        return Ok(json!({"ok":true,"matched":false}));
    }
    let wanted = matches!(cmd, BookCommand::Play);
    let label = if wanted { "Play" } else { "Pause" };
    if state["playing"] != wanted {
        if state["visible_transport"] == true {
            if !try_act_button(&desk.reader, addresses, label).await.unwrap_or(false) {
                let Ok(point) = button_point(desk, addresses, title, label).await else {
                    return Ok(json!({"ok":true,"matched":true,"pending":true}));
                };
                desk.screen.click(point)?;
            }
        } else {
            media(if wanted { "play" } else { "pause" }).await?;
        }
    }
    Ok(json!({"ok":true,"matched":true}))
}

/// Attempts direct AT-SPI activation on the uniquely named transport button (~15 ms), avoiding
/// the coordinate settle wait and synthetic mouse click whenever the player supports DoAction.
async fn try_act_button(reader: &Reader, addresses: &[String], label: &str) -> io::Result<bool> {
    let start = reader.target().await?;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    if !addresses.iter().any(|a| Some(a.as_str()) == start.address.split('#').next()) || !reader.own_tab().await? {
        return Ok(false);
    }
    let mut found = None;
    for node in nodes(reader, page, &[43]).await? {
        if reader.name(&node).await?.trim().eq_ignore_ascii_case(label) && found.replace(node).is_some() {
            return Ok(false);
        }
    }
    let Some(button) = found else { return Ok(false) };
    let now = reader.target().await?;
    if now.address != start.address || now.page != start.page {
        return Ok(false);
    }
    reader.act(&button).await
}

pub(super) async fn button_point(desk: &super::Desk, addresses: &[String], title: &str, label: &str) -> io::Result<(i32, i32)> {
    let reader = &desk.reader;
    let start = reader.target().await?;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    if !addresses.iter().any(|a| Some(a.as_str()) == start.address.split('#').next()) {
        return Err(invalid());
    }
    let mut play = None;
    for node in nodes(reader, page, &[43]).await? {
        if reader.name(&node).await?.trim().eq_ignore_ascii_case(label) && play.replace(node).is_some() {
            return Err(invalid());
        }
    }
    let button = play.ok_or_else(invalid)?;
    let area = reader.area(&button).await?;
    let (x, y) = area.centre();
    if area.w <= 0 || area.h <= 0 || area.within(desk.screen.size()) != Some(area) {
        return Err(invalid());
    }
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let state = report(reader, addresses, title).await?;
    let ready = match label {
        "Play" | "Pause" => state["playing"] == (label == "Pause") && state["visible_transport"] == true,
        _ => label.strip_suffix(" . TABLE OF CONTENTS").is_some_and(|chapter| state["chapter"] == chapter && state["contents_open"] == false),
    };
    if state["matched"] != true || !ready {
        return Err(invalid());
    }
    let hit: Obj = reader.ask(page, "org.a11y.atspi.Component", "GetAccessibleAtPoint", &(x, y, 0u32)).await?;
    if !contains(reader, &button, hit).await? {
        return Err(invalid());
    }
    let end = reader.target().await?;
    if start.address != end.address || start.page != end.page || reader.area(&button).await? != area || !reader.name(&button).await?.eq_ignore_ascii_case(label)
    {
        return Err(invalid());
    }
    Ok((x, y))
}

pub(super) async fn contains(reader: &Reader, button: &Obj, mut hit: Obj) -> io::Result<bool> {
    for _ in 0..24 {
        if hit == *button {
            return Ok(true);
        }
        if hit.0.is_empty() || hit.1.as_str().ends_with("/null") {
            break;
        }
        hit = reader.parent(&hit).await?;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::book_clock;
    #[test]
    fn elapsed_and_remaining_must_describe_one_timeline() {
        let mut labels = vec!["3 hours 58 minutes 27 seconds elapsed".to_owned(), "52 minutes 37 seconds remaining".to_owned()];
        let clock = book_clock(&labels).unwrap();
        assert_eq!(clock["position_seconds"], 14307);
        assert_eq!(clock["duration_seconds"], 17464);
        labels.push("2 minutes elapsed".into());
        assert!(book_clock(&labels).is_none());
    }
}
