//! Kept covers, each at an address of its own. The address changes with the picture, so a phone may keep it.

use super::Trunk;
use crate::lock;
use serde_json::Value;
use std::hash::{DefaultHasher, Hash, Hasher};

fn mark(cover: &str) -> String {
    let mut hasher = DefaultHasher::new();
    cover.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Takes the pictures out of a title's editions and answers where the first one is.
pub(super) fn link(id: &str, editions: &mut [Value]) -> Option<String> {
    let mut covers = editions.iter_mut().map(|edition| edition["details"]["cover"].take());
    let first = covers.next();
    covers.for_each(drop);
    Some(format!("/api/collection/{id}/cover?v={}", mark(first?.as_str()?)))
}

/// Reads standard base64, as kept covers are written.
pub(super) fn decode(data: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() / 4 * 3);
    let (mut bits, mut held) = (0u32, 0u32);
    for byte in data.bytes().filter(|byte| *byte != b'=') {
        let six = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(six);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push(u8::try_from(bits >> held).ok()?);
            bits &= (1 << held) - 1;
        }
    }
    Some(out)
}

impl Trunk {
    /// The picture the collection shows for a title, as JPEG.
    pub(crate) fn cover_image(&self, id: &str) -> Option<Vec<u8>> {
        let state = lock(&self.inner.state);
        let branch = &state.branches.get(id)?.def;
        let edition = branch.book.as_ref()?.editions.first()?;
        let checked = edition.details.cover_source.is_some() || state.saved_book_source_for(&branch.root_id, &edition.site).is_none();
        decode(edition.details.cover.as_deref().filter(|_| checked)?)
    }
}

#[cfg(test)]
mod tests {
    use super::link;
    use serde_json::{Value, json};

    #[test]
    fn a_cover_moves_to_an_address_that_changes_with_the_picture() {
        let title = |cover: Value| vec![json!({"details":{"cover":cover}}), json!({"details":{"cover":"/9j/other"}})];
        let mut first = title(json!("/9j/one"));
        let address = link("t1", &mut first).unwrap();
        assert!(address.starts_with("/api/collection/t1/cover?v=") && first.iter().all(|edition| edition["details"]["cover"].is_null()));
        assert_ne!(link("t1", &mut title(json!("/9j/two"))).unwrap(), address);
        assert_eq!(link("t1", &mut title(Value::Null)), None);
    }
}
