//! Read the identified edition's ordered contents from the official player's display.
use super::{
    Desk, book_player,
    reader::{Obj, Reader},
};
use crate::{browser::cdp::invalid, store::Chapter};
use serde_json::{Value, json};
use std::{collections::HashMap, io, time::Duration};
use tokio::time::sleep;

async fn list(reader: &Reader, page: &Obj) -> io::Result<Option<Obj>> {
    for heading in reader.matching(page, &[], &[83], 32).await? {
        if !reader.name(&heading).await?.eq_ignore_ascii_case("Contents") {
            continue;
        }
        let mut section = reader.parent(&heading).await?;
        for _ in 0..3 {
            let lists = reader.matching(&section, &[], &[31], 2).await?;
            if let [one] = lists.as_slice() {
                return Ok(Some(one.clone()));
            }
            if lists.len() > 1 || section == *page {
                return Err(invalid());
            }
            section = reader.parent(&section).await?;
        }
    }
    Ok(None)
}

async fn attributes(reader: &Reader, obj: &Obj) -> io::Result<HashMap<String, String>> {
    reader.ask(obj, "org.a11y.atspi.Accessible", "GetAttributes", &()).await
}

fn number(attrs: &HashMap<String, String>, key: &str) -> Option<usize> {
    attrs.get(key)?.parse().ok()
}

async fn chapter(reader: &Reader, row: &Obj, index: usize, size: usize) -> io::Result<Chapter> {
    let attrs = attributes(reader, row).await?;
    if reader.role(row).await? != 32 || number(&attrs, "posinset") != Some(index + 1) || number(&attrs, "setsize") != Some(size) {
        return Err(invalid());
    }
    let buttons = reader.matching(row, &[], &[43], 3).await?;
    let [name, time] = buttons.as_slice() else {
        return Err(invalid());
    };
    let label = reader.name(name).await?.trim().to_owned();
    if label.is_empty() || label.len() > 512 {
        return Err(invalid());
    }
    let seconds = book_player::duration(&reader.name(time).await?).ok_or_else(invalid)?;
    Ok(Chapter { label, start_seconds: u32::try_from(seconds).map_err(|_| invalid())? })
}

async fn entries(reader: &Reader, list: &Obj) -> io::Result<Vec<Chapter>> {
    let rows = reader.children(list).await?;
    if !(1..=512).contains(&rows.len()) || number(&attributes(reader, list).await?, "setsize") != Some(rows.len()) {
        return Err(invalid());
    }
    let mut chapters: Vec<Chapter> = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let next = chapter(reader, row, i, rows.len()).await?;
        if chapters.last().map_or(next.start_seconds != 0, |before| before.start_seconds >= next.start_seconds) {
            return Err(invalid());
        }
        chapters.push(next);
    }
    if reader.children(list).await? != rows {
        return Err(invalid());
    }
    Ok(chapters)
}

async fn open(desk: &Desk, page: &Obj, addresses: &[String], title: &str) -> io::Result<Option<Obj>> {
    for _ in 0..4 {
        if let Some(open_list) = list(&desk.reader, page).await? {
            return Ok(Some(open_list));
        }
        let state = book_player::report(&desk.reader, addresses, title).await?;
        if state["matched"] != true {
            return Err(invalid());
        }
        let current = state["chapter"].as_str().ok_or_else(invalid)?;
        let Ok(point) = book_player::button_point(desk, addresses, title, &format!("{current} . TABLE OF CONTENTS")).await else {
            sleep(Duration::from_millis(180)).await;
            continue;
        };
        desk.screen.click(point)?;
        for _ in 0..8 {
            sleep(Duration::from_millis(150)).await;
            if let Some(open_list) = list(&desk.reader, page).await? {
                return Ok(Some(open_list));
            }
        }
        break;
    }
    Ok(None)
}

pub(super) async fn read(desk: &Desk, addresses: &[String], title: &str) -> io::Result<Value> {
    let reader = &desk.reader;
    let start = reader.target().await?;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    if !addresses.iter().any(|a| Some(a.as_str()) == start.address.split('#').next()) || !reader.own_tab().await? {
        return Err(invalid());
    }
    if let Some(setup) = crate::integrations::SavedBooks::for_address(&start.address).filter(|s| s.paged.is_some()) {
        return super::track_menu::contents(desk, &start, title, &setup).await;
    }
    let already_open = list(reader, page).await?.is_some();
    let open_list = open(desk, page, addresses, title).await?;
    let named = |s: &str| s.rsplit_once(" - Open: ").is_some_and(|(_, name)| name.trim().eq_ignore_ascii_case(title));
    if !named(&reader.name(page).await?) {
        return Err(invalid());
    }
    let list = open_list.ok_or_else(invalid)?;
    let chapters = entries(reader, &list).await;
    let end = reader.target().await?;
    if start.address != end.address || start.page != end.page || !named(&reader.name(page).await?) || !reader.own_tab().await? {
        return Err(invalid());
    }
    if !already_open {
        dismiss(desk, page, addresses, title).await?;
    }
    Ok(json!({"ok":true,"chapters":chapters?}))
}

pub(super) async fn dismiss(desk: &Desk, page: &Obj, addresses: &[String], title: &str) -> io::Result<()> {
    let reader = &desk.reader;
    if book_player::named_page(reader, addresses, title).await? != *page {
        return Err(invalid());
    }
    if list(reader, page).await?.is_some() {
        desk.screen.key("Escape")?;
        for _ in 0..10 {
            sleep(Duration::from_millis(100)).await;
            if list(reader, page).await?.is_none() {
                return Ok(());
            }
        }
        return Err(invalid());
    }
    Ok(())
}

pub(super) async fn choose(desk: &Desk, addresses: &[String], title: &str, dest: u32) -> io::Result<Chapter> {
    let reader = &desk.reader;
    let page = book_player::named_page(reader, addresses, title).await?;
    let list = open(desk, &page, addresses, title).await?.ok_or_else(invalid)?;
    let chapters = entries(reader, &list).await?;
    let (i, chosen) = chapters.iter().enumerate().rev().find(|(_, c)| c.start_seconds <= dest).ok_or_else(invalid)?;
    let rows = reader.children(&list).await?;
    let row = rows.get(i).ok_or_else(invalid)?;
    if rows.len() != chapters.len() || chapter(reader, row, i, rows.len()).await? != *chosen {
        return Err(invalid());
    }
    let buttons = reader.matching(row, &[], &[43], 3).await?;
    let [button, _] = buttons.as_slice() else {
        return Err(invalid());
    };
    if reader.name(button).await? != chosen.label || book_player::named_page(reader, addresses, title).await? != page {
        return Err(invalid());
    }
    if !reader.ask::<_, bool>(button, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
        return Err(invalid());
    }
    Ok(chosen.clone())
}
