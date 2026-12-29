//! The episode cards inside a saved playlist, in the order shown by its web player.
use super::{
    Desk,
    catalog::{names, nodes},
    music::{attrs, identifier, merge_track, uri},
    reader::{Obj, Reader, Target},
};
use crate::{
    browser::cdp::invalid,
    integrations::{MusicLabels, SavedBooks, source_id},
    store::Track,
};
use std::{io, time::Duration};
use tokio::time::sleep;

const LIMIT: usize = 10_000;

async fn card(reader: &Reader, row: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Option<Track>> {
    let mut identity = None;
    let mut seconds = None;
    let mut series = Vec::new();
    for node in nodes(reader, row, &[73]).await? {
        if let Some(item) = attrs(reader, &node).await?.get("id").and_then(|id| id.strip_prefix(&labels.episode_subtitle)).filter(|id| source_id(id)) {
            if identity.replace(item.to_owned()).is_some() {
                return Err(invalid());
            }
            for link in nodes(reader, &node, &[88]).await? {
                if identifier(&uri(reader, &link).await?, setup.origin(), &setup.book_path).is_some() {
                    series.push(reader.name(&link).await?);
                }
            }
        } else {
            seconds = names(reader, &node, &[116]).await?.iter().find_map(|line| super::saved_details::duration(line)).or(seconds);
        }
    }
    let Some(item) = identity else { return Ok(None) };
    let title = reader.name(row).await?;
    if title.trim().is_empty() {
        return Err(invalid());
    }
    // The episode ID identifies its card. Selecting it through the music transport needs its own
    // confirmation from the Now Playing bar.
    Ok(Some(Track { item, title, artists: series, seconds, playable: false, episode: true }))
}

async fn window(reader: &Reader, grid: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Vec<Track>> {
    let mut entries = Vec::new();
    for row in nodes(reader, grid, &[90]).await? {
        if let Some(track) = card(reader, &row, setup, labels).await? {
            entries.push(track);
        } else if let Some(mut track) = super::music::track(reader, &row, setup, labels).await?
            && !track.item.is_empty()
        {
            track.playable = false;
            entries.push(track);
        }
    }
    Ok(entries)
}

fn append(tracks: &mut Vec<Track>, entries: Vec<Track>) -> io::Result<bool> {
    if entries.is_empty() {
        return Err(invalid());
    }
    let before = tracks.len();
    let (overlap, offset) = if tracks.is_empty() {
        (0, 0)
    } else {
        // Reflow can bring an earlier window back into view. Match the ordered run rather than
        // relying on screen coordinates or discarding repeated episodes.
        (0..tracks.len())
            .map(|offset| (entries.len().min(tracks.len() - offset), offset))
            .filter(|&(overlap, offset)| tracks[offset..offset + overlap].iter().zip(&entries).all(|(old, new)| old.item == new.item && old.title == new.title))
            .max()
            .ok_or_else(invalid)?
    };
    for (previous, entry) in tracks[offset..offset + overlap].iter_mut().zip(&entries) {
        merge_track(previous, entry)?;
    }
    tracks.extend(entries.into_iter().skip(overlap));
    if tracks.len() > LIMIT {
        return Err(invalid());
    }
    Ok(tracks.len() != before)
}

async fn wheel(desk: &Desk, target: &Target, grid: &Obj, delta: i32) -> io::Result<()> {
    let area = desk.reader.area(grid).await?;
    let x = area.x + area.w / 2;
    let top = area.y.max(target.area.y);
    let bottom = (area.y + area.h).min(target.area.y + target.area.h);
    if top >= bottom || desk.reader.target().await?.page != target.page {
        return Err(invalid());
    }
    desk.screen.wheel((x, (top + bottom) / 2), delta)?;
    sleep(Duration::from_millis(390)).await;
    Ok(())
}

async fn rewind(desk: &Desk, start: &Target, grid: &Obj) -> io::Result<()> {
    for _ in 0..12 {
        if desk.reader.area(grid).await?.y >= start.area.y {
            return Ok(());
        }
        wheel(desk, start, grid, -2400).await?;
    }
    Err(invalid())
}

pub(super) async fn collect(desk: &Desk, start: &Target, grid: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Vec<Track>> {
    let reader = &desk.reader;
    rewind(desk, start, grid).await?;
    let mut tracks = Vec::new();
    let mut previous = None;
    let mut settled = 0;
    for _ in 0..128 {
        let advanced = append(&mut tracks, window(reader, grid, setup, labels).await?)?;
        let area = reader.area(grid).await?;
        if !advanced && previous == Some(area) {
            settled += 1;
            if settled >= 3 {
                return if area.y + area.h <= start.area.y + start.area.h + 12 { Ok(tracks) } else { Err(invalid()) };
            }
        } else {
            settled = 0;
        }
        previous = Some(area);
        wheel(desk, start, grid, 480).await?;
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks(items: &str) -> Vec<Track> {
        items
            .chars()
            .map(|item| Track { item: item.to_string(), title: item.to_string(), artists: Vec::new(), seconds: None, playable: false, episode: true })
            .collect()
    }

    #[test]
    fn a_reflowed_window_can_overlap_earlier_rows_without_losing_duplicate_episodes() {
        let mut read = tracks("ABCCD");
        assert!(!append(&mut read, tracks("BCC")).unwrap());
        assert!(append(&mut read, tracks("CCDE")).unwrap());
        assert_eq!(read, tracks("ABCCDE"));
        assert!(append(&mut read, tracks("GH")).is_err());
    }
}
