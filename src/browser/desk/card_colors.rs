//! A styled member card can share its background colors without keeping its face or lettering.
use super::{
    Desk,
    catalog::{names, nodes},
    reader::Obj,
    screen::Rect,
};
use std::{collections::BTreeMap, io};

pub(super) async fn read(desk: &Desk, page: &Obj, library: &str, view: Rect) -> io::Result<Vec<String>> {
    if library.is_empty() {
        return Ok(vec![]);
    }
    let suffix = format!(" at {library}");
    for label in nodes(&desk.reader, page, &[43, 116]).await? {
        let name = desk.reader.name(&label).await?;
        if name.starts_with("Library Card:")
            && name.ends_with(&suffix)
            && let Some(colors) = card(desk, label, view).await?
        {
            return Ok(colors);
        }
    }
    Ok(vec![])
}

async fn card(desk: &Desk, mut node: Obj, view: Rect) -> io::Result<Option<Vec<String>>> {
    for _ in 0..5 {
        node = desk.reader.parent(&node).await?;
        let area = desk.reader.area(&node).await?;
        if !(180..=520).contains(&area.w) || !(100..=320).contains(&area.h) || !(135..=190).contains(&(100 * area.w / area.h)) {
            continue;
        }
        if area.x < view.x
            || area.y < view.y
            || area.x + area.w > view.x + view.w
            || area.y + area.h > view.y + view.h
            || area.within(desk.screen.size()) != Some(area)
        {
            continue;
        }
        let labels = names(&desk.reader, &node, &[43, 116]).await?;
        if labels.iter().filter(|s| s.starts_with("Library Card:")).collect::<std::collections::BTreeSet<_>>().len() != 1
            || !labels.iter().any(|s| s.to_ascii_lowercase().contains(" loans"))
        {
            continue;
        }
        let strip = Rect { x: area.x + area.w / 20, y: area.y + area.h / 6, w: area.w * 9 / 10, h: 3 };
        return Ok(Some(palette(&desk.screen.pixels(strip)?)));
    }
    Ok(None)
}

fn palette(pixels: &[u8]) -> Vec<String> {
    let mut bins = BTreeMap::new();
    for [b, g, r, _] in pixels.as_chunks::<4>().0 {
        let rgb = (*r & 0xf8, *g & 0xf8, *b & 0xf8);
        *bins.entry(rgb).or_insert(0usize) += 1;
    }
    let mut bins: Vec<_> = bins.into_iter().filter(|(_, n)| *n >= pixels.len() / 4 / 16).collect();
    bins.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    bins.into_iter().take(2).map(|((r, g, b), _)| format!("#{r:02x}{g:02x}{b:02x}")).collect()
}
