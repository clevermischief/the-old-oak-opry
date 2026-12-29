//! Read the visible saved books and their source IDs from the accessibility tree.
use super::{
    Desk,
    reader::{Obj, Reader, Target},
    screen::Rect,
};
use crate::{browser::cdp::invalid, integrations::SavedBooks};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
};
use tokio::time::{Duration, sleep};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ROW: u32 = 90;
const BUTTON: u32 = 43;
const PARAGRAPH: u32 = 73;
const LIMIT: i32 = 450;
const CARD_GRID: u32 = 66;
const CARD_SUBTITLE: u32 = 56;

type Inventory = (Vec<Value>, Vec<Value>, bool);

#[cfg(test)]
fn item<'a>(setup: &SavedBooks, id: &'a str) -> Option<(&'a str, String)> {
    let item = id.strip_prefix(&setup.subtitle_prefix)?.strip_prefix(&setup.book_uri_prefix)?;
    Some((item, setup.address(item)?))
}

#[cfg(test)]
fn named_book<'a>(setup: &SavedBooks, label: &'a str) -> Option<&'a str> {
    named_item(&setup.book_label, label)
}

fn named_item<'a>(kind: &str, label: &'a str) -> Option<&'a str> {
    let marker = format!(" {kind} •");
    let title = label.rsplit_once(&marker)?.0.trim();
    (!title.is_empty() && title.len() <= 512 && !title.chars().any(char::is_control)).then_some(title)
}

async fn row_title(reader: &Reader, labels: &[&str], node: &Obj, grid: &Obj) -> io::Result<Option<(String, Obj)>> {
    let mut parent = reader.parent(node).await?;
    for _ in 0..9 {
        if &parent == grid {
            break;
        }
        if reader.role(&parent).await? == ROW {
            let row_name = reader.name(&parent).await?;
            let mut titles = Vec::new();
            for button in reader.matching(&parent, &[], &[BUTTON], 10).await? {
                let label = reader.name(&button).await?;
                if let Some(title) = labels.iter().find_map(|kind| named_item(kind, &label))
                    && (row_name.is_empty() || title == row_name.trim() || label.trim() == row_name.trim())
                {
                    titles.push(title.to_owned());
                }
            }
            if titles.len() == 1 {
                return Ok(titles.pop().map(|title| (title, parent)));
            }
        }
        parent = reader.parent(&parent).await?;
    }
    Ok(None)
}

pub(super) async fn read(desk: &Desk, id: &str, scan: bool) -> io::Result<Value> {
    let reader = &desk.reader;
    let setup = crate::integrations::find(id).and_then(|built| built.books()).ok_or_else(invalid)?;
    if let Some(labels) = &setup.paged {
        let mut reply = super::paged_library::rows(desk, &setup, labels, 1).await?;
        reply["music"] = json!([]);
        return Ok(reply);
    }
    let start = reader.target().await?;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    if !start.address.strip_prefix(setup.origin()).is_some_and(|rest| rest.starts_with('/')) {
        return if scan { Ok(json!({"ok":true,"ready":false})) } else { Err(invalid()) };
    }
    let grid = if scan { full_grid(reader, page, &setup.grid).await? } else { library_grid(reader, page, &setup.grid).await? };
    let Some(grid) = grid else {
        return if scan { Ok(json!({"ok":true,"ready":false})) } else { Err(invalid()) };
    };
    let (books, music, limited) = if scan { scan_all(desk, &start, &grid, &setup).await? } else { read_grid(reader, &setup, &grid, None).await? };
    let end = reader.target().await?;
    if start.address != end.address || start.page != end.page {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"books":books,"music":music,"limited":limited}))
}

/// One page of a library that is shown in pages: its rows, or the covers and files of a few of them.
pub(super) async fn page(desk: &Desk, id: &str, number: u16, fill: Option<(&[String], &[String])>) -> io::Result<Value> {
    let setup = crate::integrations::find(id).and_then(|built| built.books()).ok_or_else(invalid)?;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    match fill {
        None => super::paged_library::rows(desk, &setup, labels, number).await,
        Some(wanted) => super::paged_library::fill(desk, &setup, number, wanted).await,
    }
}

async fn library_grid(reader: &Reader, page: &Obj, label: &str) -> io::Result<Option<Obj>> {
    for role in [CARD_GRID, 55, 65] {
        if let Some(grid) = super::saved_player::named(reader, page, role, label).await? {
            return Ok(Some(grid));
        }
    }
    Ok(None)
}

async fn action(reader: &Reader, scope: &Obj, role: u32, label: &str) -> io::Result<bool> {
    let Some(node) = super::saved_player::named(reader, scope, role, label).await? else { return Ok(false) };
    if !reader.ask::<_, bool>(&node, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
        return Err(invalid());
    }
    sleep(Duration::from_millis(450)).await;
    Ok(true)
}

async fn full_grid(reader: &Reader, page: &Obj, label: &str) -> io::Result<Option<Obj>> {
    if let Some(grid) = super::saved_player::named(reader, page, CARD_GRID, label).await? {
        return Ok(Some(grid));
    }
    action(reader, page, BUTTON, &format!("Open {label}")).await?;
    if action(reader, page, BUTTON, &format!("Expand {label}")).await? {
        return super::saved_player::named(reader, page, CARD_GRID, label).await;
    }
    library_grid(reader, page, label).await
}

async fn scan_all(desk: &Desk, start: &Target, grid: &Obj, setup: &SavedBooks) -> io::Result<Inventory> {
    let reader = &desk.reader;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    let panel = super::saved_player::named(reader, page, 98, "Filter options").await?;
    let mut photographed = HashSet::new();
    let (Some(mut panel), Some(cards)) = (panel, setup.library_cards.as_ref()) else {
        return scan_library(desk, start, grid, setup, &mut photographed).await;
    };
    let mut book_index = BTreeMap::new();
    let mut music_index = BTreeMap::new();
    let mut limited = false;
    for category in std::iter::once(None).chain(cards.filters.iter().map(Some)) {
        if action(reader, &panel, 32, "Clear filters").await? {
            panel = super::saved_player::named(reader, page, 98, "Filter options").await?.ok_or_else(invalid)?;
        }
        if let Some(category) = category {
            if !action(reader, &panel, 32, category).await? {
                continue;
            }
            panel = super::saved_player::named(reader, page, 98, "Filter options").await?.ok_or_else(invalid)?;
        }
        let Some(grid) = library_grid(reader, page, &setup.grid).await? else {
            if category.is_none() {
                return Err(invalid());
            }
            continue;
        };
        let (books, music, partial) = match scan_library(desk, start, &grid, setup, &mut photographed).await {
            Ok(result) => result,
            Err(_) if category.is_some() => continue,
            Err(error) => return Err(error),
        };
        remember(&mut book_index, books);
        remember(&mut music_index, music);
        // Supplemental filters can recover delayed artwork or items. The unfiltered
        // gallery is the one that establishes whether the inventory reached the end.
        limited |= partial && category.is_none();
    }
    action(reader, &panel, 32, "Clear filters").await?;
    Ok((book_index.into_values().collect(), music_index.into_values().collect(), limited))
}

async fn wheel(desk: &Desk, start: &Target, grid: &Obj, delta: i32) -> io::Result<()> {
    let reader = &desk.reader;
    let grid_area = reader.area(grid).await?;
    let viewport = reader.area(&reader.parent(grid).await?).await?;
    let x = grid_area.x + grid_area.w / 2 - 16;
    let top = grid_area.y.max(start.area.y).max(viewport.y);
    let bottom = (grid_area.y + grid_area.h).min(start.area.y + start.area.h).min(viewport.y + viewport.h);
    let y = (top + bottom) / 2;
    if top >= bottom || x < viewport.x || x >= viewport.x + viewport.w || reader.target().await?.page != start.page {
        return Err(invalid());
    }
    let hit = reader.ask(grid, "org.a11y.atspi.Component", "GetAccessibleAtPoint", &(x, y, 0u32)).await?;
    if !super::book_player::contains(reader, grid, hit).await? {
        return Err(invalid());
    }
    desk.screen.wheel((x, y), delta)?;
    sleep(Duration::from_millis(200)).await;
    park_pointer(desk, start)?;
    sleep(Duration::from_millis(80)).await;
    Ok(())
}

fn park_pointer(desk: &Desk, start: &Target) -> io::Result<()> {
    desk.screen.move_pointer((start.area.x + start.area.w - 4, start.area.y + 4))
}

async fn rows(reader: &Reader, grid: &Obj) -> io::Result<Vec<String>> {
    let mut rows = Vec::new();
    for node in reader.matching(grid, &[], &[ROW], LIMIT + 1).await? {
        let label = reader.name(&node).await?;
        if !label.is_empty() {
            rows.push(label);
        }
    }
    Ok(rows)
}

async fn rewind(desk: &Desk, start: &Target, grid: &Obj) -> io::Result<()> {
    let reader = &desk.reader;
    let viewport = reader.parent(grid).await?;
    for _ in 0..24 {
        if reader.area(grid).await?.y >= reader.area(&viewport).await?.y {
            return Ok(());
        }
        wheel(desk, start, grid, -1440).await?;
    }
    Err(invalid())
}

async fn scrollable_below(reader: &Reader, grid: &Obj, area: Rect) -> io::Result<bool> {
    let view = reader.area(&reader.parent(grid).await?).await?;
    Ok(area.y + area.h > view.y + view.h + 12)
}

async fn scan_library(desk: &Desk, start: &Target, grid: &Obj, setup: &SavedBooks, photographed: &mut HashSet<String>) -> io::Result<Inventory> {
    let reader = &desk.reader;
    // A fully mounted grid needs no scrolling. A virtual grid exposes an ARIA row count.
    let attrs = super::music::attrs(reader, grid).await?;
    park_pointer(desk, start)?;
    if !attrs.contains_key("rowcount") {
        return read_grid(reader, setup, grid, Some((desk, start, photographed))).await;
    }
    rewind(desk, start, grid).await?;
    let view_height = reader.area(&reader.parent(grid).await?).await?.h;
    let step = view_height.saturating_sub(96).clamp(120, 360) / 120 * 120;
    let mut books = BTreeMap::new();
    let mut music = BTreeMap::new();
    let mut previous = Vec::new();
    let mut previous_position = None;
    let mut still = 0;
    for _ in 0..110 {
        let current = rows(reader, grid).await?;
        let grid_area = reader.area(grid).await?;
        let position = grid_area.y;
        if current.is_empty() {
            return Err(invalid());
        }
        if current == previous && previous_position == Some(position) {
            still += 1;
            if still >= 4 {
                let more = scrollable_below(reader, grid, grid_area).await?;
                return Ok((books.into_values().collect(), music.into_values().collect(), more));
            }
            sleep(Duration::from_millis(350)).await;
            wheel(desk, start, grid, step).await?;
            continue;
        }
        still = 0;
        if !previous.is_empty() && !current.iter().any(|label| previous.contains(label)) {
            return Err(invalid());
        }
        let (book_rows, music_rows, _) = read_grid(reader, setup, grid, Some((desk, start, photographed))).await?;
        remember(&mut books, book_rows);
        remember(&mut music, music_rows);
        previous = current;
        previous_position = Some(position);
        wheel(desk, start, grid, step).await?;
    }
    Ok((books.into_values().collect(), music.into_values().collect(), true))
}

fn remember(target: &mut BTreeMap<String, Value>, rows: Vec<Value>) {
    for mut row in rows {
        let key = row["item"].to_string();
        if row["cover"].is_null()
            && let Some(old) = target.get(&key)
        {
            row["cover"] = old["cover"].clone();
        }
        target.insert(key, row);
    }
}

fn saved_item<'a>(setup: &'a SavedBooks, raw: &str, prefix: &str) -> Option<(String, String, &'a str)> {
    let id = raw.strip_prefix(prefix)?;
    if let Some(item) = id.strip_prefix(&setup.book_uri_prefix) {
        return Some((item.into(), setup.address(item)?, &setup.book_label));
    }
    let (kind, _) = id.split_once(':')?;
    let music = setup.music.as_ref()?;
    let label = match kind {
        "album" => &music.album,
        "playlist" => &music.playlist,
        _ => return None,
    };
    Some((id.into(), setup.saved_address(id)?, label))
}

async fn window_nodes(reader: &Reader, grid: &Obj, role: u32, view: Option<Rect>) -> io::Result<Vec<Obj>> {
    let Some(view) = view else { return reader.matching(grid, &[], &[role], LIMIT + 1).await };
    let mut nodes = Vec::new();
    for row in reader.matching(grid, &[], &[ROW], LIMIT + 1).await? {
        if reader.area(&row).await?.overlaps(view) {
            nodes.extend(reader.matching(&row, &[], &[role], 12).await?);
        }
    }
    Ok(nodes)
}

fn item_labels<'a>(setup: &'a SavedBooks, item: &str, kind: &'a str) -> Vec<&'a str> {
    let mut labels = vec![kind];
    if item.starts_with("album:")
        && let Some(music) = &setup.music
    {
        labels.extend(music.album_labels.iter().map(String::as_str));
    }
    labels
}

async fn read_grid(reader: &Reader, setup: &SavedBooks, grid: &Obj, mut art: Option<(&Desk, &Target, &mut HashSet<String>)>) -> io::Result<Inventory> {
    let (role, prefix, view) = match (reader.role(grid).await?, &setup.library_cards) {
        (CARD_GRID, Some(cards)) => {
            let view = if art.is_some() { Some(reader.area(&reader.parent(grid).await?).await?) } else { None };
            (CARD_SUBTITLE, &cards.subtitle_prefix, view)
        }
        _ => (PARAGRAPH, &setup.subtitle_prefix, None),
    };
    let nodes = window_nodes(reader, grid, role, view).await?;
    let mut books = BTreeMap::new();
    let mut music = BTreeMap::new();
    for node in nodes.iter().take(LIMIT as usize) {
        let attrs: HashMap<String, String> = reader.ask(node, ACCESSIBLE, "GetAttributes", &()).await?;
        let Some((item, address, kind)) = attrs.get("id").and_then(|id| saved_item(setup, id, prefix)) else { continue };
        let Some((title, row)) = row_title(reader, &item_labels(setup, &item, kind), node, grid).await? else { continue };
        let mut cover = None;
        if let Some((desk, start, photographed)) = &mut art
            && !photographed.contains(&item)
        {
            let overlay = setup.library_cards.as_ref().map(|cards| cards.empty_overlay.as_str());
            cover = super::saved_art::card(desk, start, grid, &row, overlay).await;
            if cover.is_some() {
                if super::music::attrs(reader, node).await?.get("id") != attrs.get("id") {
                    return Err(invalid());
                }
                photographed.insert(item.clone());
            }
        }
        let target = if item.contains(':') { &mut music } else { &mut books };
        if target.insert(item.clone(), json!({"item":item,"title":title,"address":address,"kind":kind,"cover":cover})).is_some_and(|old| old["title"] != title)
        {
            return Err(invalid());
        }
    }
    Ok((books.into_values().collect(), music.into_values().collect(), nodes.len() > LIMIT as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotify_show_paths_need_the_same_rows_audiobook_label() {
        let setup = crate::integrations::find("spotify").unwrap().books().unwrap();
        let id = "0123456789ABCDEFGHIJKL";
        assert_eq!(item(&setup, &format!("listrow-subtitle-spotify:show:{id}")), Some((id, format!("https://open.spotify.com/show/{id}"))));
        assert!(item(&setup, &format!("listrow-subtitle-spotify:playlist:{id}")).is_none());
        assert_eq!(named_book(&setup, "An Audiobook • Story Audiobook • By A. Writer"), Some("An Audiobook • Story"));
        assert_eq!(named_book(&setup, "An Audiobook Podcast • By A. Writer"), None);
    }
}
