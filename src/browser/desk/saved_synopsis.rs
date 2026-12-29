//! Read the prose between the selected book's narrator credit and its synopsis control.
use super::{
    catalog::names,
    details::tidy,
    reader::{Obj, Reader},
};
use crate::{browser::cdp::invalid, integrations::SavedBooks};
use std::{io, time::Duration};
use tokio::time::sleep;

enum Synopsis {
    Expand(Obj),
    Expanded(Vec<Obj>),
    Brief(Vec<Obj>),
}

async fn locate(reader: &Reader, section: &Obj, setup: &SavedBooks) -> io::Result<Option<Synopsis>> {
    let blocks = reader.children(section).await?;
    let mut after_narrator = None;
    for (index, node) in blocks.iter().enumerate() {
        match reader.role(node).await? {
            31 => break,
            73 if names(reader, node, &[116]).await?.join(" ").starts_with(&setup.narrator_prefix) => after_narrator = Some(index + 1),
            43 => {
                let label = reader.name(node).await?;
                if label == setup.description_more {
                    return Ok(Some(Synopsis::Expand(node.clone())));
                }
                if label == setup.description_less {
                    let start = after_narrator.unwrap_or(index.saturating_sub(1));
                    return Ok(Some(Synopsis::Expanded(blocks[start..index].to_vec())));
                }
            }
            _ => {}
        }
    }
    let Some(start) = after_narrator else { return Ok(None) };
    brief(reader, &blocks[start..]).await
}

async fn brief(reader: &Reader, blocks: &[Obj]) -> io::Result<Option<Synopsis>> {
    let mut prose = Vec::new();
    for node in blocks {
        if matches!(reader.role(node).await?, 31 | 43) {
            break;
        }
        if super::saved_player::named(reader, node, 43, "Play").await?.is_some() {
            return Ok(Some(Synopsis::Brief(prose)));
        }
        if paragraph(reader, node).await?.is_none() {
            break;
        }
        prose.push(node.clone());
    }
    Ok(None)
}

async fn paragraph(reader: &Reader, block: &Obj) -> io::Result<Option<String>> {
    if !matches!(reader.role(block).await?, 73 | 85) {
        return Ok(None);
    }
    let mut text = String::new();
    for child in reader.children(block).await? {
        match reader.role(&child).await? {
            116 => text.push_str(&reader.name(&child).await?),
            73 => {
                text.push('\n');
                text.push_str(&names(reader, &child, &[116]).await?.join(""));
                text.push('\n');
            }
            88 => text.push_str(&reader.name(&child).await?),
            _ => return Ok(None),
        }
    }
    Ok((!text.trim().is_empty()).then_some(text))
}

async fn prose(reader: &Reader, blocks: &[Obj]) -> io::Result<Option<String>> {
    let mut parts = Vec::new();
    for block in blocks {
        let Some(text) = paragraph(reader, block).await? else { return Ok(None) };
        parts.extend(text.lines().map(str::to_owned));
    }
    Ok(tidy(parts.into_iter()))
}

pub(super) async fn read(reader: &Reader, section: &Obj, setup: &SavedBooks) -> io::Result<Option<String>> {
    match locate(reader, section, setup).await? {
        None => return Ok(None),
        Some(Synopsis::Expanded(blocks) | Synopsis::Brief(blocks)) => return prose(reader, &blocks).await,
        Some(Synopsis::Expand(button)) => {
            if !reader.ask::<_, bool>(&button, "org.a11y.atspi.Action", "DoAction", &(0i32,)).await? {
                return Err(invalid());
            }
        }
    }
    for _ in 0..10 {
        sleep(Duration::from_millis(120)).await;
        if let Some(Synopsis::Expanded(blocks)) = locate(reader, section, setup).await? {
            return prose(reader, &blocks).await;
        }
    }
    Ok(None)
}
