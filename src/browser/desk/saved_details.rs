//! Bibliographic credits, cover and chapter rows belonging to one saved audiobook.
use super::{
    Desk,
    catalog::{names, nodes},
    details,
    reader::{Obj, Reader, Target},
    saved_player::{book_header, named},
    screen::Rect,
};
use crate::{
    browser::cdp::invalid,
    integrations::SavedBooks,
    store::{BookDetails, ChapterEntry},
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::{sleep, timeout};

pub(super) fn duration(label: &str) -> Option<u32> {
    let mut words = label.split_whitespace();
    let (mut total, mut last) = (0u32, u32::MAX);
    while let Some(token) = words.next() {
        let count = token.parse::<u32>().ok()?;
        let unit = match words.next()? {
            "hr" | "hrs" | "hour" | "hours" => 3600,
            "min" | "mins" | "minute" | "minutes" => 60,
            "sec" | "secs" | "second" | "seconds" => 1,
            _ => return None,
        };
        if unit >= last {
            return None;
        }
        total = total.checked_add(count.checked_mul(unit)?)?;
        last = unit;
    }
    (total > 0).then_some(total)
}

fn credit(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

async fn authors(reader: &Reader, header: &Obj, setup: &SavedBooks) -> io::Result<Vec<String>> {
    let prefix = format!("{}{}", setup.origin(), setup.author_path);
    let mut people = Vec::new();
    for link in nodes(reader, header, &[88]).await? {
        let uri: String = reader.ask(&link, "org.a11y.atspi.Hyperlink", "GetURI", &(0i32,)).await?;
        if !uri.strip_prefix(&prefix).is_some_and(|p| !p.is_empty() && !p.contains('/')) {
            continue;
        }
        let name = reader.name(&link).await?.trim().to_owned();
        if credit(&name) && !people.contains(&name) {
            people.push(name);
        }
    }
    Ok(people)
}

async fn narrators(reader: &Reader, section: &Obj, setup: &SavedBooks) -> io::Result<Vec<String>> {
    let mut people: Vec<String> = Vec::new();
    for block in reader.children(section).await? {
        if reader.role(&block).await? != 73 {
            continue;
        }
        let line = names(reader, &block, &[116]).await?.join(" ");
        if let Some(credited) = line.strip_prefix(&setup.narrator_prefix) {
            for name in credited.split(", ").map(str::trim).filter(|s| credit(s)) {
                if matches!(name, "Jr." | "Sr." | "Jr" | "Sr" | "II" | "III" | "IV")
                    && let Some(previous) = people.last_mut()
                {
                    previous.push_str(", ");
                    previous.push_str(name);
                } else if !people.iter().any(|s| s == name) {
                    people.push(name.into());
                }
            }
        }
    }
    Ok(people)
}

/// A labelled cover button may round its picture's corners. Crop only the visible artwork inside it.
async fn button_cover(desk: &Desk, image: &Obj, view: Rect) -> Option<String> {
    let reader = &desk.reader;
    if let Some(full) = details::thumbnail(reader, &desk.screen, image, view, true).await {
        return Some(full);
    }
    let rect = reader.area(image).await.ok()?;
    if !reader.children(image).await.ok()?.is_empty() {
        return None;
    }
    for scale in [16, 10] {
        let pad = (rect.w.min(rect.h) / scale).clamp(2, 24);
        let crop = Rect { x: rect.x + pad, y: rect.y + pad, w: rect.w - pad * 2, h: rect.h - pad * 2 };
        if details::valid_thumbnail(crop, view, desk.screen.size()) && details::uncovered(reader, image, crop).await.ok()?.iter().all(|hit| hit.0) {
            let cover = details::encode_crop(&desk.screen, crop, true).await?;
            return (reader.area(image).await.ok()? == rect).then_some(cover);
        }
    }
    None
}

async fn cover(desk: &Desk, header: &Obj, target: &Target, setup: &SavedBooks) -> Option<String> {
    let button = named(&desk.reader, header, 43, &setup.cover_label).await.ok()??;
    let images = desk.reader.matching(&button, &[], &[27], 2).await.ok()?;
    let [image] = images.as_slice() else { return None };
    button_cover(desk, image, target.area).await
}

async fn list(reader: &Reader, section: &Obj) -> io::Result<Obj> {
    let mut list = None;
    for block in reader.children(section).await? {
        if reader.role(&block).await? == 31 && list.replace(block).is_some() {
            return Err(invalid());
        }
    }
    list.ok_or_else(invalid)
}

async fn rows(reader: &Reader, list: &Obj) -> io::Result<Vec<Obj>> {
    let rows = reader.matching(list, &[], &[39], 513).await?;
    if !(1..=512).contains(&rows.len()) {
        return Err(invalid());
    }
    Ok(rows)
}

async fn more(reader: &Reader, list: &Obj, label: &str) -> io::Result<Option<Obj>> {
    let mut more = None;
    for node in reader.children(list).await? {
        if matches!(reader.role(&node).await?, 7 | 43) && reader.name(&node).await? == label && more.replace(node).is_some() {
            return Err(invalid());
        }
    }
    Ok(more)
}

async fn expanded(reader: &Reader, list: &Obj, setup: &SavedBooks) -> io::Result<Vec<Obj>> {
    let mut loaded = rows(reader, list).await?;
    loop {
        let Some(button) = more(reader, list, &setup.more_chapters).await? else { return Ok(loaded) };
        let previous = reader.name(loaded.last().ok_or_else(invalid)?).await?;
        if !reader.ask::<_, bool>(&button, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
            return Err(invalid());
        }
        let count = loaded.len();
        for _ in 0..15 {
            sleep(Duration::from_millis(120)).await;
            loaded = rows(reader, list).await?;
            if loaded.len() > count {
                break;
            }
        }
        if loaded.len() <= count || reader.name(&loaded[count - 1]).await? != previous {
            return Err(invalid());
        }
    }
}

async fn entry(reader: &Reader, node: &Obj, setup: &SavedBooks) -> io::Result<ChapterEntry> {
    let label = reader.name(node).await?;
    if !credit(&label) || named(reader, node, 43, &format!("{}{label}", setup.options_prefix)).await?.is_none() {
        return Err(invalid());
    }
    let words = names(reader, node, &[116]).await?;
    let finished = words.iter().any(|line| line.trim() == "Finished");
    let mut times = words.iter().filter_map(|s| duration(s));
    let duration_seconds = times.next();
    if times.next().is_some() {
        return Err(invalid());
    }
    Ok(ChapterEntry { label, duration_seconds, finished })
}

async fn contents(reader: &Reader, section: &Obj, setup: &SavedBooks) -> io::Result<Vec<ChapterEntry>> {
    let list = list(reader, section).await?;
    let loaded = expanded(reader, &list, setup).await?;
    let mut entries = Vec::with_capacity(loaded.len());
    for node in &loaded {
        entries.push(entry(reader, node, setup).await?);
    }
    if loaded != rows(reader, &list).await? {
        return Err(invalid());
    }
    Ok(entries)
}

async fn book_length(reader: &Reader, section: &Obj, header: &Obj, menu: &str) -> io::Result<Option<u32>> {
    let mut times = names(reader, header, &[116]).await?;
    for block in reader.children(section).await? {
        if reader.role(&block).await? == 31 {
            break;
        }
        if block != *header && named(reader, &block, 43, menu).await?.is_some() {
            times.extend(names(reader, &block, &[116]).await?);
            break;
        }
    }
    let mut times = times.iter().filter_map(|s| duration(s));
    Ok(times.next().filter(|_| times.next().is_none()))
}

pub(super) async fn read(desk: &Desk, start: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    let reader = &desk.reader;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    let (section, header) = book_header(reader, page, title).await?;
    if named(reader, &header, 116, &setup.book_label).await?.is_none() || !reader.own_tab().await? {
        return Err(invalid());
    }
    let mut details = BookDetails {
        authors: authors(reader, &header, setup).await?,
        narrators: narrators(reader, &section, setup).await?,
        cover: cover(desk, &header, start, setup).await,
        description: super::saved_synopsis::read(reader, &section, setup).await.unwrap_or(None),
        ..Default::default()
    };
    details.cover_source = details.cover.as_ref().map(|_| crate::store::CoverSource::Page);
    details.description_complete = details.description.is_some();
    details.seconds = book_length(reader, &section, &header, &format!("{}{title}", setup.options_prefix)).await?;
    details.approximate = details.seconds.is_some();
    if let Ok(Ok(entries)) = timeout(Duration::from_secs(14), contents(reader, &section, setup)).await {
        details.chapter_list = entries;
    }
    let end = reader.target().await?;
    if details == BookDetails::default() || end.page != start.page || end.address != start.address || !reader.own_tab().await? {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"details":details}))
}

pub(super) async fn has_chapter(reader: &Reader, section: &Obj, label: &str, setup: &SavedBooks) -> io::Result<bool> {
    let Ok(list) = list(reader, section).await else { return Ok(false) };
    let found = reader.matching(&list, &[], &[39], 513).await?;
    for row in found {
        if reader.name(&row).await? == label {
            return Ok(true);
        }
    }
    if more(reader, &list, &setup.more_chapters).await?.is_some() {
        for row in expanded(reader, &list, setup).await? {
            if reader.name(&row).await? == label {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) async fn choose(desk: &Desk, address: &str, title: &str, number: usize, label: &str) -> io::Result<Value> {
    let setup = SavedBooks::for_address(address).ok_or_else(invalid)?;
    let reader = &desk.reader;
    let start = reader.target().await?;
    if start.address != address {
        return Err(invalid());
    }
    if setup.paged.is_some() {
        return super::track_menu::choose(desk, &start, title, &setup, (number, label)).await;
    }
    let page = start.page.as_ref().ok_or_else(invalid)?;
    let (section, _) = book_header(reader, page, title).await?;
    let list = list(reader, &section).await?;
    let loaded = expanded(reader, &list, &setup).await?;
    let row = number.checked_sub(1).and_then(|n| loaded.get(n)).ok_or_else(invalid)?;
    if entry(reader, row, &setup).await?.label != label {
        return Err(invalid());
    }
    let state = super::saved_player::report(reader, &start, title, &setup).await?;
    if state["matched"] != true || state["playing"] != true {
        return Err(invalid());
    }
    if state["chapter"] == label {
        return Ok(json!({"ok":true,"confirmed":true}));
    }
    let play = named(reader, row, 43, &format!("Play {label} by {title}")).await?.ok_or_else(invalid)?;
    if rows(reader, &list).await?.get(number - 1) != Some(row) || !reader.ask::<_, bool>(&play, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
        return Err(invalid());
    }
    for _ in 0..12 {
        sleep(Duration::from_millis(180)).await;
        let now = reader.target().await?;
        if now.address != address || now.page != start.page {
            return Err(invalid());
        }
        let state = super::saved_player::report(reader, &now, title, &setup).await?;
        if state["matched"] == true && state["playing"] == true && state["chapter"] == label {
            return Ok(json!({"ok":true,"confirmed":true}));
        }
    }
    Err(invalid())
}

pub(super) async fn read_page(
    desk: &Desk,
    start: &Target,
    (path, item, title): (&str, &str, &str),
    setup: &crate::integrations::SavedBooks,
) -> io::Result<Value> {
    if setup.paged.is_some() {
        return super::paged_library::metadata(desk, start, title, item, setup).await;
    }
    if setup.saved_address(item).as_deref() != Some(path) {
        return Err(invalid());
    }
    if crate::integrations::SavedBooks::music_at(path).is_some() {
        let overlay = setup.library_cards.as_ref().map(|cards| cards.empty_overlay.as_str());
        return super::saved_art::read_music(desk, start, title, overlay).await;
    }
    read(desk, start, title, setup).await
}
