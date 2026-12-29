//! Start the selected collection, then follow the household browser's verified music session.
use super::{
    catalog::nodes,
    music, music_now,
    reader::{Obj, Reader, Target},
    saved_player::{local_output, named, output},
};
use crate::{
    browser::{BookCommand, MusicControl, agent::media, cdp::invalid},
    integrations::{MusicLabels, SavedBooks},
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::sleep;

#[derive(Default)]
pub(super) struct Session {
    document: Option<(String, Obj)>,
    confirmed: bool,
}

async fn target(reader: &Reader, address: &str) -> io::Result<Target> {
    let target = reader.target().await?;
    if target.address != address || !reader.own_tab().await? {
        return Err(invalid());
    }
    Ok(target)
}

async fn bar(reader: &Reader, target: &Target, setup: &SavedBooks) -> io::Result<Obj> {
    named(reader, target.page.as_ref().ok_or_else(invalid)?, 110, &setup.player_bar).await?.ok_or_else(invalid)
}

async fn collection_button(reader: &Reader, main: &Obj, title: &str, setup: &SavedBooks, label: &str) -> io::Result<Option<Obj>> {
    if let Some(button) = named(reader, main, 43, &format!("{label} {title}")).await? {
        return Ok(Some(button));
    }
    let Some(mut scope) = named(reader, main, 43, &format!("{}{title}", setup.options_prefix)).await? else {
        return Ok(None);
    };
    for _ in 0..5 {
        scope = reader.parent(&scope).await?;
        if scope == *main {
            break;
        }
        if let Some(button) = named(reader, &scope, 43, label).await? {
            return Ok(Some(button));
        }
    }
    Ok(None)
}

async fn playing_item(reader: &Reader, main: &Obj, (title, song): (&str, &str), setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Option<String>> {
    let grid = music::grid(reader, main, title).await?;
    let mut item = None;
    for row in nodes(reader, &grid, &[90]).await? {
        if !reader.name(&row).await?.contains(song) {
            continue;
        }
        if let Some(track) = music::track(reader, &row, setup, labels).await?
            && track.title == song
            && !track.item.is_empty()
            && named(reader, &row, 43, &format!("Pause {} by {}", track.title, track.artists.join(", "))).await?.is_some()
        {
            if item.as_ref().is_some_and(|id| id != &track.item) {
                return Ok(None);
            }
            item = Some(track.item);
        }
    }
    Ok(item)
}

async fn native(title: &str) -> Option<(bool, Value)> {
    if !crate::browser::native::reaches_active().await {
        return None;
    }
    let format = "{{status}}\u{1f}{{position}}\u{1f}{{mpris:length}}\u{1f}{{xesam:title}}";
    let data = output("playerctl", &["--all-players", "metadata", "--format", format]).await?;
    let [status, at, total, name]: [&str; 4] = data.trim_end().split('\u{1f}').collect::<Vec<_>>().try_into().ok()?;
    let (at, total) = (at.parse::<u64>().ok()?, total.parse::<u64>().ok()?);
    if data.lines().count() != 1 || name != title || total == 0 || at > total || !matches!(status, "Playing" | "Paused") {
        return None;
    }
    Some((status == "Playing", json!({"scope":"media","position_seconds":at / 1_000_000,"duration_seconds":total / 1_000_000})))
}

async fn press(reader: &Reader, button: &Obj) -> io::Result<()> {
    if !reader.ask::<_, bool>(button, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
        return Err(invalid());
    }
    Ok(())
}

async fn mode(reader: &Reader, bar: &Obj, labels: &std::collections::BTreeMap<String, String>) -> io::Result<Option<(Obj, String)>> {
    let mut found = None;
    for node in nodes(reader, bar, &[7, 43, 62]).await? {
        let name = reader.name(&node).await?;
        let state = name.split_once(" for ").map_or(name.as_str(), |(state, _)| state);
        if let Some((_, value)) = labels.iter().find(|(label, _)| state.eq_ignore_ascii_case(label))
            && found.replace((node, value.clone())).is_some()
        {
            return Err(invalid());
        }
    }
    Ok(found)
}

async fn controls(reader: &Reader, bar: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Value> {
    let (shuffle, repeat) = tokio::join!(mode(reader, bar, &labels.shuffle), mode(reader, bar, &labels.repeat));
    Ok(json!({"shuffle":shuffle?.map(|(_,value)| value), "repeat":repeat?.map(|(_,value)| value),
        "previous":named(reader,bar,43,&setup.previous).await?.is_some(), "next":named(reader,bar,43,&setup.next).await?.is_some()}))
}

impl Session {
    pub(super) async fn report(&mut self, reader: &Reader, address: &str, title: &str) -> io::Result<Value> {
        let (setup, labels) = SavedBooks::music_at(address).ok_or_else(invalid)?;
        let Ok(start) = target(reader, address).await else {
            return Ok(json!({"ok":true,"matched":false}));
        };
        let page = start.page.as_ref().ok_or_else(invalid)?;
        let established = self.document.as_ref().is_some_and(|(addr, doc)| addr == address && doc == page);
        if !established {
            return Ok(json!({"ok":true,"prepared":music::main(reader,&start,title).await.is_ok()}));
        }
        let bar = bar(reader, &start, &setup).await?;
        let Some(mut song) = music_now::read(reader, &bar, &setup, &labels).await? else {
            return Ok(json!({"ok":true,"matched":self.confirmed,"prepared":true,"music":true}));
        };
        let visible_paused = named(reader, &bar, 43, "Play").await?.is_some();
        let clock = native(&song.title).await;
        let playing = clock.as_ref().is_some_and(|(playing, _)| *playing) && !visible_paused && local_output().await;
        if playing
            && (!self.confirmed || song.item.is_none())
            && let Ok(main) = music::main(reader, &start, title).await
        {
            self.confirmed |= collection_button(reader, &main, title, &setup, "Pause").await?.is_some();
            if self.confirmed && song.item.is_none() {
                song.item = playing_item(reader, &main, (title, &song.title), &setup, &labels).await.unwrap_or(None);
            }
        }
        if target(reader, address).await?.page != start.page {
            return Err(invalid());
        }
        let controls = if self.confirmed && playing { controls(reader, &bar, &setup, &labels).await.unwrap_or_default() } else { Value::Null };
        Ok(json!({"ok":true,"matched":self.confirmed,"prepared":true,"music":true,"track":song.title,"item":song.item,"controls":controls,
            "playing":playing,"native_playing":playing,"local_output":playing,"native":clock.is_some() && (playing || visible_paused),
            "timing":clock.map(|(_, time)| time)}))
    }

    pub(super) async fn operate(&mut self, reader: &Reader, address: &str, title: &str, command: MusicControl) -> io::Result<Value> {
        let (setup, labels) = SavedBooks::music_at(address).ok_or_else(invalid)?;
        let start = target(reader, address).await?;
        let before = self.report(reader, address, title).await?;
        if before["playing"] != true || before["matched"] != true {
            return Err(invalid());
        }
        let menu = bar(reader, &start, &setup).await?;
        let (field, button) = command_button(reader, &menu, &setup, &labels, command).await?;
        if target(reader, address).await?.page != start.page {
            return Err(invalid());
        }
        press(reader, &button).await?;
        for _ in 0..12 {
            sleep(Duration::from_millis(150)).await;
            let after = self.report(reader, address, title).await?;
            if after["playing"] == true && after["matched"] == true && changed(command, field, &before, &after) {
                return Ok(after);
            }
        }
        Err(invalid())
    }

    pub(super) async fn control(&mut self, reader: &Reader, address: &str, title: &str, cmd: BookCommand) -> io::Result<Value> {
        let (setup, _) = SavedBooks::music_at(address).ok_or_else(invalid)?;
        let start = target(reader, address).await?;
        let state = self.report(reader, address, title).await?;
        if state["matched"] == true {
            match cmd {
                BookCommand::Play if state["native"] == true && state["playing"] == false => {
                    media("play").await?;
                }
                BookCommand::Pause if state["playing"] == true => {
                    media("pause").await?;
                }
                _ => {}
            }
            return Ok(json!({"ok":true,"matched":true}));
        }
        if matches!(cmd, BookCommand::Pause) {
            return Ok(json!({"ok":true,"matched":false}));
        }
        let main = music::main(reader, &start, title).await?;
        let play = collection_button(reader, &main, title, &setup, "Play").await?.ok_or_else(invalid)?;
        if target(reader, address).await?.page != start.page {
            return Err(invalid());
        }
        press(reader, &play).await?;
        self.document = Some((address.into(), start.page.ok_or_else(invalid)?));
        self.confirmed = false;
        Ok(json!({"ok":true,"matched":true}))
    }

    pub(super) async fn choose(&mut self, reader: &Reader, (address, title): (&str, &str), number: usize, item: &str) -> io::Result<Value> {
        let (setup, labels) = SavedBooks::music_at(address).ok_or_else(invalid)?;
        let start = target(reader, address).await?;
        if self.report(reader, address, title).await?["playing"] != true {
            return Err(invalid());
        }
        let main = music::main(reader, &start, title).await?;
        let grid = music::grid(reader, &main, title).await?;
        let button = track_button(reader, &grid, (&setup, &labels), number, item).await?;
        if target(reader, address).await?.page != start.page {
            return Err(invalid());
        }
        press(reader, &button).await?;
        for _ in 0..12 {
            sleep(Duration::from_millis(160)).await;
            let state = self.report(reader, address, title).await?;
            if state["playing"] == true && state["item"] == item {
                return Ok(json!({"ok":true,"confirmed":true}));
            }
        }
        Err(invalid())
    }
}

async fn command_button(reader: &Reader, bar: &Obj, setup: &SavedBooks, labels: &MusicLabels, command: MusicControl) -> io::Result<(&'static str, Obj)> {
    let (field, button) = match command {
        MusicControl::Next => ("next", named(reader, bar, 43, &setup.next).await?),
        MusicControl::Previous => ("previous", named(reader, bar, 43, &setup.previous).await?),
        MusicControl::Shuffle => ("shuffle", mode(reader, bar, &labels.shuffle).await?.map(|(node, _)| node)),
        MusicControl::Repeat => ("repeat", mode(reader, bar, &labels.repeat).await?.map(|(node, _)| node)),
    };
    Ok((field, button.ok_or_else(invalid)?))
}

fn changed(command: MusicControl, field: &str, before: &Value, after: &Value) -> bool {
    match command {
        MusicControl::Shuffle | MusicControl::Repeat => after["controls"][field].is_string() && after["controls"][field] != before["controls"][field],
        MusicControl::Next | MusicControl::Previous => {
            before["item"] != after["item"]
                || before["track"] != after["track"]
                || (before["timing"]["position_seconds"].as_u64().is_some_and(|n| n > 2)
                    && after["timing"]["position_seconds"].as_u64().is_some_and(|n| n <= 2))
        }
    }
}

async fn track_button(reader: &Reader, grid: &Obj, (setup, labels): (&SavedBooks, &MusicLabels), number: usize, item: &str) -> io::Result<Obj> {
    for _ in 0..20 {
        let rows = music::visible(reader, grid, setup, labels).await?;
        if let Some((_, row, track)) = rows.iter().find(|(n, _, _)| *n == number) {
            if track.item != item || !track.playable {
                return Err(invalid());
            }
            let label = format!("Play {} by {}", track.title, track.artists.join(", "));
            return named(reader, row, 43, &label).await?.ok_or_else(invalid);
        }
        let first = rows.first().ok_or_else(invalid)?;
        let anchor = if first.0 > number { first } else { rows.iter().rev().nth(3).unwrap_or(first) };
        music::scroll(reader, &anchor.1).await?;
    }
    Err(invalid())
}
