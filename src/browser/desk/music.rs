//! Read the ordered track rows of the selected album or playlist.
use super::{
    Desk,
    catalog::nodes,
    reader::{Obj, Reader, Target, has},
    saved_player::named,
};
use crate::{
    browser::cdp::invalid,
    integrations::{MusicLabels, SavedBooks, source_id},
    store::{Music, Track},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, collections::HashMap, io, time::Duration};
use tokio::time::sleep;

const MAX_TRACKS: usize = 10_000;

pub(super) async fn attrs(reader: &Reader, node: &Obj) -> io::Result<HashMap<String, String>> {
    reader.ask(node, "org.a11y.atspi.Accessible", "GetAttributes", &()).await
}

pub(super) async fn main(reader: &Reader, target: &Target, title: &str) -> io::Result<Obj> {
    let page = target.page.as_ref().ok_or_else(invalid)?;
    for main in nodes(reader, page, &[110]).await? {
        if attrs(reader, &main).await?.get("xml-roles").is_some_and(|role| role == "main") && named(reader, &main, 83, title).await?.is_some() {
            return Ok(main);
        }
    }
    Err(invalid())
}

pub(super) async fn grid(reader: &Reader, main: &Obj, title: &str) -> io::Result<Obj> {
    let mut grid = None;
    for node in nodes(reader, main, &[55, 65, 66]).await? {
        if reader.name(&node).await?.trim() == title.trim() && grid.replace(node).is_some() {
            return Err(invalid());
        }
    }
    grid.ok_or_else(invalid)
}

pub(super) fn identifier<'a>(uri: &'a str, origin: &str, path: &str) -> Option<&'a str> {
    let id = uri.split(['?', '#']).next()?.strip_prefix(origin)?.strip_prefix(path)?;
    source_id(id).then_some(id)
}

pub(super) async fn uri(reader: &Reader, link: &Obj) -> io::Result<String> {
    reader.ask(link, "org.a11y.atspi.Hyperlink", "GetURI", &(0i32,)).await
}

fn duration(text: &str) -> Option<u32> {
    let text = text.trim();
    let (minutes, seconds) = text.split_once(':')?;
    let seconds: u32 = seconds.parse().ok()?;
    (seconds < 60).then_some(minutes.parse::<u32>().ok()?.checked_mul(60)?.checked_add(seconds)?)
}

pub(super) async fn track(reader: &Reader, row: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Option<Track>> {
    let origin = setup.origin();
    let mut song = None;
    let mut artists = Vec::new();
    for link in nodes(reader, row, &[88]).await? {
        let uri = uri(reader, &link).await?;
        if let Some(id) = identifier(&uri, origin, &labels.track_path) {
            if song.replace((id.to_owned(), reader.name(&link).await?)).is_some() {
                return Err(invalid());
            }
        } else if identifier(&uri, origin, &labels.artist_path).is_some() {
            artists.push(reader.name(&link).await?);
        }
    }
    let words = super::catalog::names(reader, row, &[116]).await?;
    let Some((item, title)) = song.or_else(|| words.get(1).filter(|s| !s.is_empty()).map(|title| (String::new(), title.clone()))) else {
        return Ok(None);
    };
    let label = format!("{} by {}", title, artists.join(", "));
    let play = named(reader, row, 43, &format!("Play {label}")).await?;
    let pause = named(reader, row, 43, &format!("Pause {label}")).await?;
    let playable = !item.is_empty()
        && match play.or(pause) {
            Some(button) => has(&reader.state(&button).await?, 8),
            None => false,
        };
    let seconds = words.last().and_then(|label| duration(label));
    Ok(Some(Track { item, title, artists, seconds, playable, episode: false }))
}

pub(super) async fn visible(reader: &Reader, grid: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Vec<(usize, Obj, Track)>> {
    let mut visible = Vec::new();
    for row in nodes(reader, grid, &[90]).await? {
        let name = reader.name(&row).await?;
        if let Some(index) = name.split_whitespace().next().and_then(|n| n.parse::<usize>().ok())
            && let Some(track) = track(reader, &row, setup, labels).await?
        {
            visible.push((index, row, track));
        }
    }
    Ok(visible)
}

pub(super) async fn scroll(reader: &Reader, row: &Obj) -> io::Result<()> {
    if !reader.ask::<_, bool>(row, "org.a11y.atspi.Component", "ScrollTo", &(2u32,)).await? {
        return Err(invalid());
    }
    sleep(Duration::from_millis(220)).await;
    Ok(())
}

async fn collect(reader: &Reader, grid: &Obj, setup: &SavedBooks, labels: &MusicLabels, expected: usize) -> io::Result<Vec<Track>> {
    let mut tracks = BTreeMap::new();
    let mut next = 1;
    for _ in 0..(expected / 3 + 3).min(400) {
        let rows = visible(reader, grid, setup, labels).await?;
        for (number, _, track) in &rows {
            if !(1..=expected).contains(number) {
                return Err(invalid());
            }
            merge_track(tracks.entry(*number).or_insert_with(|| track.clone()), track)?;
        }
        while tracks.contains_key(&next) {
            next += 1;
        }
        if next > expected {
            return Ok(tracks.into_values().collect());
        }
        let anchor = rows.iter().rev().find(|(n, _, _)| n + 2 < next).or_else(|| rows.first()).ok_or_else(invalid)?;
        scroll(reader, &anchor.1).await?;
    }
    Err(invalid())
}

pub(super) fn merge_track(previous: &mut Track, track: &Track) -> io::Result<()> {
    if previous.item != track.item || previous.title != track.title || previous.episode != track.episode {
        return Err(invalid());
    }
    previous.seconds = track.seconds.or(previous.seconds);
    previous.artists.clone_from(&track.artists);
    previous.playable = track.playable;
    Ok(())
}

#[derive(Default)]
pub(super) struct Summary {
    pub count: Option<usize>,
    pub seconds: Option<u32>,
}

fn displayed_count(label: &str) -> Option<usize> {
    let (number, kind) = label.trim().rsplit_once(' ')?;
    if !matches!(kind, "song" | "songs" | "track" | "tracks" | "episode" | "episodes") {
        return None;
    }
    number.replace(',', "").parse::<usize>().ok().filter(|count| *count <= MAX_TRACKS)
}

fn summary_words(labels: Vec<String>) -> Summary {
    for (index, label) in labels.iter().enumerate() {
        let (count, inline) = label.split_once(", ").unwrap_or((label, ""));
        if let Some(count) = displayed_count(count) {
            let seconds = std::iter::once(inline).chain(labels.iter().skip(index + 1).take(3).map(String::as_str)).find_map(|label| {
                let words = label.trim().trim_start_matches(',').trim();
                super::saved_details::duration(words.strip_prefix("about ").unwrap_or(words))
            });
            return Summary { count: Some(count), seconds };
        }
    }
    Summary::default()
}

pub(super) async fn summary(reader: &Reader, main: &Obj, title: &str) -> io::Result<Summary> {
    let mut header = named(reader, main, 83, title).await?.ok_or_else(invalid)?;
    for _ in 0..2 {
        header = reader.parent(&header).await?;
        if header == *main {
            break;
        }
        let mut words = super::catalog::names(reader, &header, &[116]).await?;
        words.retain(|word| word.trim() != title.trim());
        let summary = summary_words(words);
        if summary.count.is_some() {
            return Ok(summary);
        }
    }
    Ok(Summary::default())
}

async fn count(reader: &Reader, grid: &Obj, header: &Summary) -> io::Result<usize> {
    if let Some(declared) = attrs(reader, grid).await?.get("rowcount").and_then(|n| n.parse::<usize>().ok()) {
        return declared.checked_sub(1).filter(|n| *n <= MAX_TRACKS).ok_or_else(invalid);
    }
    // Chrome can omit the ARIA count when all declared rows are mounted.
    header.count.ok_or_else(invalid)
}

pub(super) async fn read(desk: &Desk, address: &str, title: &str) -> io::Result<Value> {
    let reader = &desk.reader;
    let (setup, labels) = SavedBooks::music_at(address).ok_or_else(invalid)?;
    let start = reader.target().await?;
    if start.address != address || !reader.own_tab().await? {
        return Err(invalid());
    }
    let main = main(reader, &start, title).await?;
    let grid = grid(reader, &main, title).await?;
    let header = summary(reader, &main, title).await?;
    let tracks = if reader.role(&grid).await? == 66 {
        tokio::time::timeout(Duration::from_secs(27), super::music_episodes::collect(desk, &start, &grid, &setup, &labels)).await??
    } else {
        let expected = count(reader, &grid, &header).await?;
        let tracks = tokio::time::timeout(Duration::from_secs(24), collect(reader, &grid, &setup, &labels, expected)).await??;
        if count(reader, &grid, &header).await? != expected {
            return Err(invalid());
        }
        tracks
    };
    let end = reader.target().await?;
    if end.page != start.page || end.address != address {
        return Err(invalid());
    }
    let inventory = Music { tracks, listed_count: header.count };
    Ok(json!({"ok":true,"music":inventory,"seconds":header.seconds}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_header_can_display_episode_count_and_duration_in_separate_labels() {
        let header = summary_words(["Public Playlist", "99 episodes", ", ", "about 20 hr"].map(str::to_owned).to_vec());
        assert_eq!((header.count, header.seconds), (Some(99), Some(72_000)));
        let header = summary_words(vec!["1,024 songs, about 30 hr 5 min".into()]);
        assert_eq!((header.count, header.seconds), (Some(1024), Some(108_300)));
    }
}
