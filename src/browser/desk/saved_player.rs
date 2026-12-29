//! Identify a saved book's full player separately from its sample and from the global transport.
use super::{
    Desk, book_player,
    catalog::nodes,
    reader::{Obj, Reader, Target},
};
use crate::{
    browser::{BookCommand, agent::media, cdp::invalid},
    integrations::SavedBooks,
};
use serde_json::{Value, json};
use std::{collections::HashMap, io, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

pub(super) async fn output(program: &str, args: &[&str]) -> Option<String> {
    let run = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output();
    let out = timeout(Duration::from_secs(2), run).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8(out.stdout).ok()).flatten()
}

async fn sound_server(kind: &str) -> Option<Vec<Value>> {
    let data = output("pactl", &["--format=json", "list", kind]).await?;
    serde_json::from_str(&data).ok()
}

pub(super) async fn local_output() -> bool {
    {
        // With lanes, a tab plays here when the tab strip says it is audible.
        let mut stage = crate::browser::stage::stage();
        if stage.routed {
            let lane = stage.active.clone();
            return lane.is_some_and(|lane| stage.of_lane(&lane).is_some_and(|tab| tab.audible));
        }
    }
    let (Some(sinks), Some(inputs)) = tokio::join!(sound_server("sinks"), sound_server("sink-inputs")) else { return false };
    let Some(sink) = sinks.iter().find(|s| s["name"] == "opry").and_then(|s| s["index"].as_u64()) else { return false };
    inputs.iter().any(|input| {
        input["sink"].as_u64() == Some(sink)
            && input["corked"] == false
            && input["mute"] == false
            && matches!(input["properties"]["application.process.binary"].as_str(), Some("chrome" | "chromium"))
    })
}

async fn attrs(reader: &Reader, obj: &Obj) -> io::Result<HashMap<String, String>> {
    reader.ask(obj, "org.a11y.atspi.Accessible", "GetAttributes", &()).await
}

pub(super) async fn named(reader: &Reader, scope: &Obj, role: u32, name: &str) -> io::Result<Option<Obj>> {
    let mut found = None;
    for node in nodes(reader, scope, &[role]).await? {
        if reader.name(&node).await? == name && found.replace(node).is_some() {
            return Ok(None);
        }
    }
    Ok(found)
}

/// Find the header that names this book, and the section that owns that header.
pub(super) async fn book_header(reader: &Reader, page: &Obj, title: &str) -> io::Result<(Obj, Obj)> {
    for landmark in nodes(reader, page, &[110]).await? {
        if attrs(reader, &landmark).await?.get("xml-roles").is_none_or(|s| s != "main") {
            continue;
        }
        let Some(mut header) = named(reader, &landmark, 83, title).await? else { continue };
        for _ in 0..6 {
            let parent = reader.parent(&header).await?;
            if parent == landmark {
                break;
            }
            if attrs(reader, &parent).await?.get("tag").is_some_and(|s| s == "section") {
                return Ok((parent, header));
            }
            header = parent;
        }
    }
    Err(invalid())
}

/// The full transport shares the title's own options group, between its header and its access notice.
/// The sample, chapter rows and recommendations have separate controls below that notice.
async fn full_button(reader: &Reader, section: &Obj, header: &Obj, setup: &SavedBooks, title: &str) -> io::Result<Obj> {
    if named(reader, header, 116, &setup.book_label).await?.is_none() {
        return Err(invalid());
    }
    let menu = format!("{}{title}", setup.options_prefix);
    let blocks = reader.children(section).await?;
    let start = blocks.iter().position(|b| b == header).ok_or_else(invalid)?;
    let mut transport = None;
    for block in blocks.iter().skip(start + 1).take(16) {
        if reader.role(block).await? == 73 && named(reader, block, 116, &setup.full_access).await?.is_some() {
            return transport.ok_or_else(invalid);
        }
        if named(reader, block, 43, &menu).await?.is_some() {
            for button in nodes(reader, block, &[43]).await? {
                if matches!(reader.name(&button).await?.as_str(), "Play" | "Pause") && transport.replace(button).is_some() {
                    return Err(invalid());
                }
            }
        }
    }
    Err(invalid())
}

async fn chapter_in_bar(reader: &Reader, bar: &Obj, address: &str, setup: &SavedBooks) -> io::Result<Option<String>> {
    let mut book = false;
    let mut chapter = None;
    let prefix = format!("{}{}", setup.origin(), setup.chapter_path);
    for link in nodes(reader, bar, &[88]).await? {
        let uri: String = reader.ask(&link, "org.a11y.atspi.Hyperlink", "GetURI", &(0i32,)).await?;
        let uri = uri.split(['?', '#']).next().unwrap_or_default();
        if uri == address {
            book = true;
        } else if uri.strip_prefix(&prefix).is_some_and(|id| setup.address(id).is_some()) && chapter.replace(reader.name(&link).await?).is_some() {
            return Ok(None);
        }
    }
    Ok(chapter.filter(|s| book && !s.is_empty() && s.len() <= 512))
}

fn clock(data: &str, title: &str, chapter: &str) -> Option<(bool, Value)> {
    let [status, pos, len, album, track]: [&str; 5] = data.trim_end().split('\u{1f}').collect::<Vec<_>>().try_into().ok()?;
    let (p, d) = (pos.parse::<u64>().ok()?, len.parse::<u64>().ok()?);
    if album != title || track != chapter || data.trim_end().lines().count() != 1 || !matches!(status, "Playing" | "Paused") || d == 0 || p > d {
        return None;
    }
    Some((status == "Playing", json!({"scope":"media","position_seconds":p/1_000_000,"duration_seconds":d/1_000_000})))
}

async fn identified(reader: &Reader, bar: &Obj, title: &str, chapter: &str) -> io::Result<Option<Value>> {
    if !crate::browser::native::reaches_active().await {
        return Ok(None);
    }
    let format = "{{status}}\u{1f}{{position}}\u{1f}{{mpris:length}}\u{1f}{{xesam:album}}\u{1f}{{xesam:title}}";
    let Some((playing, timing)) = output("playerctl", &["--all-players", "metadata", "--format", format]).await.and_then(|s| clock(&s, title, chapter)) else {
        return Ok(None);
    };
    if named(reader, bar, 43, if playing { "Pause" } else { "Play" }).await?.is_none() || (playing && !local_output().await) {
        return Ok(None);
    }
    Ok(Some(json!({"ok":true,"matched":true,"native":true,"native_playing":playing,"playing":playing,"chapter":chapter,"timing":timing})))
}

async fn inspect(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<(Option<Obj>, Value)> {
    let page = target.page.as_ref().ok_or_else(invalid)?;
    let (section, header) = book_header(reader, page, title).await?;
    let Ok(button) = full_button(reader, &section, &header, setup, title).await else {
        return Ok((None, json!({"ok":true,"matched":false,"access_unconfirmed":true})));
    };
    let bar = named(reader, page, 110, &setup.player_bar).await?.ok_or_else(invalid)?;
    let mut state = None;
    if let Some(chapter) = chapter_in_bar(reader, &bar, &target.address, setup).await?
        && super::saved_details::has_chapter(reader, &section, &chapter, setup).await?
    {
        state = identified(reader, &bar, title, &chapter).await?;
    }
    let end = reader.target().await?;
    if end.address != target.address || end.page != target.page || !reader.own_tab().await? {
        return Err(invalid());
    }
    Ok((Some(button), state.unwrap_or_else(|| json!({"ok":true,"prepared":true,"matched":false}))))
}

pub(super) async fn report(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    if setup.paged.is_some() {
        return super::track_player::report(reader, target, title, setup).await;
    }
    Ok(inspect(reader, target, title, setup).await.map_or_else(|_| json!({"ok":true,"matched":false}), |(_, state)| state))
}

pub(super) async fn report_fast(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    if setup.paged.is_some() {
        return super::track_player::report_fast(reader, target, title, setup).await;
    }
    Ok(inspect(reader, target, title, setup).await.map_or_else(|_| json!({"ok":true,"matched":false}), |(_, state)| state))
}

pub(super) async fn control(desk: &Desk, address: &str, title: &str, setup: &SavedBooks, cmd: BookCommand) -> io::Result<Value> {
    if setup.paged.is_some() {
        return super::track_player::control(desk, address, title, setup, cmd).await;
    }
    let reader = &desk.reader;
    let target = reader.target().await?;
    let refused = json!({"ok":true,"matched":false});
    if target.address != address {
        return Ok(refused);
    }
    let Ok((Some(button), state)) = inspect(reader, &target, title, setup).await else { return Ok(refused) };
    let play = matches!(cmd, BookCommand::Play);
    if state["matched"] == true {
        if state["playing"] != play {
            media(if play { "play" } else { "pause" }).await?;
        }
    } else if play && reader.name(&button).await? == "Play" {
        let page = target.page.as_ref().ok_or_else(invalid)?;
        let area = reader.area(&button).await?;
        let (x, y) = area.centre();
        if area.w <= 0 || area.h <= 0 || area.within(desk.screen.size()) != Some(area) {
            return Ok(refused);
        }
        let hit: Obj = reader.ask(page, "org.a11y.atspi.Component", "GetAccessibleAtPoint", &(x, y, 0u32)).await?;
        if !book_player::contains(reader, &button, hit).await? {
            return Ok(refused);
        }
        desk.screen.click((x, y))?;
    } else {
        return Ok(refused);
    }
    Ok(json!({"ok":true,"matched":true}))
}
