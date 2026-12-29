//! What a screen reader would be told about the page that is showing: each thing's role, its
//! name and its place, in reading order. It is for working out how a site labels its pages, so
//! that Opry looks for the right words. Nothing a person can type into is read.
use super::details::uncovered;
use super::reader::{EDITABLE, Obj, PASSWORD, Reader, has};
use super::screen::Rect;
use crate::browser::cdp::invalid;
use serde_json::{Value, json};
use std::io;

/// A page with more things than this is cut short, and says so.
const MOST: usize = 900;
const LONGEST: usize = 200;
/// A drawing, or an image.
const PICTURES: [u32; 2] = [6, 27];

fn clip(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name,
    }
}

/// One thing on the page, or nothing for a thing a person can type into or one that has gone away.
async fn seen(reader: &Reader, node: &Obj, page: Rect) -> Option<Value> {
    let (role, state, area) = (reader.role(node).await.ok()?, reader.state(node).await.ok()?, reader.area(node).await.ok()?);
    if role == PASSWORD || has(&state, EDITABLE) {
        return None;
    }
    let name = reader.name(node).await.unwrap_or_default();
    // What a thing sits inside often tells two alike things apart: a paragraph's words from a button's.
    let within = match reader.parent(node).await {
        Ok(parent) => reader.role(&parent).await.ok(),
        Err(_) => None,
    };
    let mut seen = json!({"role":role,"in":within,"name":clip(&name),"x":area.x - page.x,"y":area.y - page.y,"w":area.w,"h":area.h});
    if PICTURES.contains(&role) {
        // Opry takes a picture only as it stands: nothing inside it, and nothing over its corners or
        // its middle. Each of those five places gives the role of what lies there, or 0 for the picture.
        let over = uncovered(reader, node, area).await.ok();
        seen["over"] = json!(over.map(|places| places.into_iter().map(|(alone, role)| if alone { 0 } else { role }).collect::<Vec<_>>()));
        seen["holds"] = json!(reader.children(node).await.map(|inside| inside.len()).ok());
    }
    Some(seen)
}

pub(super) async fn read(reader: &Reader) -> io::Result<Value> {
    let target = reader.target().await?;
    let page = target.page.as_ref().ok_or_else(invalid)?;
    let found = reader.matching(page, &[], &[], i32::try_from(MOST + 1).unwrap_or(i32::MAX)).await?;
    let mut nodes = Vec::new();
    for node in found.iter().take(MOST) {
        nodes.extend(seen(reader, node, target.area).await);
    }
    let end = reader.target().await?;
    if end.page != target.page || end.address != target.address {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"address":target.address,"nodes":nodes,"more":found.len() > MOST}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_is_cut_and_its_spacing_tidied() {
        assert_eq!(clip("  Time \n Cat  "), "Time Cat");
        let long = "é".repeat(LONGEST + 5);
        let cut = clip(&long);
        assert_eq!(cut.chars().count(), LONGEST + 1);
        assert!(cut.ends_with('…'));
    }
}
