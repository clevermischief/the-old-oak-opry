//! Read the current recording from the verified player bar.
use super::{
    catalog::nodes,
    music::{attrs, identifier, uri},
    reader::{Obj, Reader},
};
use crate::{
    browser::cdp::invalid,
    integrations::{MusicLabels, SavedBooks},
};
use std::io;

pub(super) struct Playing {
    pub item: Option<String>,
    pub title: String,
}

async fn recording(reader: &Reader, scope: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Option<Playing>> {
    let mut result = None;
    for link in nodes(reader, scope, &[88]).await? {
        let address = uri(reader, &link).await?;
        let id = identifier(&address, setup.origin(), &labels.track_path).or_else(|| identifier(&address, setup.origin(), &setup.chapter_path));
        if let Some(id) = id
            && result.replace(Playing { item: Some(id.into()), title: reader.name(&link).await? }).is_some()
        {
            return Err(invalid());
        }
    }
    Ok(result)
}

async fn announced_title(reader: &Reader, scope: &Obj, setup: &SavedBooks, announcement: &str) -> io::Result<Option<Playing>> {
    let mut result = None;
    for child in reader.children(scope).await? {
        if reader.role(&child).await? != 88 || identifier(&uri(reader, &child).await?, setup.origin(), "/album/").is_none() {
            continue;
        }
        let title = reader.name(&child).await?;
        if !title.is_empty()
            && announcement.strip_prefix(&title).is_some_and(|rest| rest.is_empty() || rest.starts_with(" by "))
            && result.replace(Playing { item: None, title }).is_some()
        {
            return Err(invalid());
        }
    }
    Ok(result)
}

pub(super) async fn read(reader: &Reader, bar: &Obj, setup: &SavedBooks, labels: &MusicLabels) -> io::Result<Option<Playing>> {
    let mut result = None;
    for scope in nodes(reader, bar, &[110]).await? {
        let name = reader.name(&scope).await?;
        let Some(announcement) = name.strip_prefix(&labels.now_playing_prefix) else { continue };
        if attrs(reader, &scope).await?.get("xml-roles").is_some_and(|role| role == "region")
            && let Some(playing) = announced_title(reader, &scope, setup, announcement).await?
            && result.replace(playing).is_some()
        {
            return Err(invalid());
        }
    }
    if result.is_some() {
        return Ok(result);
    }
    recording(reader, bar, setup, labels).await
}
