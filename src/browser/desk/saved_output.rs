//! Observe the output the signed-in player announces. Device names leave only in the current view.
use super::{
    catalog::nodes,
    reader::{Obj, Reader},
    saved_player::named,
};
use crate::integrations::SavedBooks;
use std::io;

async fn device(reader: &Reader, bar: &Obj, prefix: &str) -> io::Result<Option<String>> {
    let mut found = None;
    for button in nodes(reader, bar, &[43]).await? {
        let label = reader.name(&button).await?;
        let Some(name) = label.strip_prefix(prefix).map(str::trim) else { continue };
        if !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) && found.replace(name.to_owned()).is_some() {
            return Ok(None);
        }
    }
    Ok(found)
}

pub(super) async fn playing_on(reader: &Reader, setup: &SavedBooks) -> io::Result<Option<String>> {
    if setup.paged.is_some() {
        return Ok(None);
    }
    let start = reader.target().await?;
    let Some(page) = start.page.as_ref() else { return Ok(None) };
    if !start.address.strip_prefix(setup.origin()).is_some_and(|path| path.starts_with('/')) || !reader.own_tab().await? {
        return Ok(None);
    }
    let Some(bar) = named(reader, page, 110, &setup.player_bar).await? else { return Ok(None) };
    let output = device(reader, &bar, &setup.device_playing_prefix).await?;
    if output.is_none() || named(reader, &bar, 43, "Pause").await?.is_none() {
        return Ok(None);
    }
    let end = reader.target().await?;
    if end.page != start.page || end.address != start.address || !reader.own_tab().await? {
        return Ok(None);
    }
    Ok(output)
}
