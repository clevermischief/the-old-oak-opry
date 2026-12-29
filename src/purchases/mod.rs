//! Temporary originals from a purchased edition's official Files menu.
#[cfg(unix)]
mod acquire;
mod holds;
#[cfg(unix)]
mod probe;
mod progress;

#[cfg(unix)]
use crate::integrations::{self, SavedBooks};
#[cfg(unix)]
pub(crate) use acquire::initialize;
#[cfg(unix)]
use holds::Directory;
pub(crate) use holds::{Holds, Purchase};
#[cfg(unix)]
use progress::Arrived;
pub(crate) use progress::Standing;
use serde::{Deserialize, Serialize};

#[cfg(unix)]
pub(crate) const POLICY: &str = "/run/opry-file-policy/transfer.json";
#[cfg(unix)]
const STORAGE: &str = "/run/opry-files";

pub(crate) fn enabled() -> bool {
    cfg!(unix) && std::env::var("OPRY_PURCHASED_FILES").as_deref() == Ok("1") && std::env::var("OPRY_BROWSER_DRIVER").is_ok_and(|s| s == "desk")
}

/// Only identifiers recorded by the signed-in inventory cross the private socket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub source: String,
    pub item: String,
    pub page: u16,
}

impl Selection {
    #[cfg(unix)]
    pub(crate) fn setup(&self) -> Option<SavedBooks> {
        let built = integrations::find(&self.source)?;
        let setup = built.books()?;
        setup.paged.as_ref()?.downloads.as_ref()?;
        setup.address(&self.item)?;
        (built.files() && (1..=100).contains(&self.page)).then_some(setup)
    }

    #[cfg(unix)]
    pub(crate) fn library(&self, setup: &SavedBooks) -> String {
        setup.library_page(self.page)
    }
}

/// Parse the actual visible file link. No caller sends a URL to the browser.
#[cfg(unix)]
pub(crate) fn filename(setup: &SavedBooks, item: &str, href: &str) -> Option<String> {
    let labels = setup.paged.as_ref()?.downloads.as_ref()?;
    setup.address(item)?;
    let base = format!("{}{}?", setup.origin(), labels.path.replace("{item}", item));
    if !href.starts_with(&base) || href.len() > 4096 || href.contains('#') {
        return None;
    }
    let url = reqwest::Url::parse(href).ok()?;
    let mut name = None;
    let mut kind = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "file" if name.is_none() => name = Some(value.into_owned()),
            k if k == labels.format_parameter && kind.is_none() => kind = Some(value.into_owned()),
            _ => return None,
        }
    }
    let name = name?;
    let extension = kind?;
    let valid = extension == "m4b"
        && name.to_ascii_lowercase().ends_with(".m4b")
        && name.len() <= 240
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':', '*', '?', '%'])
        && !name.chars().any(char::is_control);
    valid.then_some(name)
}

#[cfg(unix)]
fn file_matches(encoded: &str, expected: &str) -> bool {
    let direct = percent_encoding::percent_decode_str(encoded).decode_utf8().is_ok_and(|name| name == expected);
    direct || (encoded.contains('+') && percent_encoding::percent_decode_str(&encoded.replace('+', " ")).decode_utf8().is_ok_and(|name| name == expected))
}

#[cfg(unix)]
pub(crate) fn delivery_mismatch(origin: &str, item: &str, file: &str, href: &str) -> Option<&'static str> {
    if href.contains('#') || href.len() > 16 * 1024 {
        return Some("fragment_or_length");
    }
    let Some(rest) = href.strip_prefix(origin).and_then(|s| s.strip_prefix('/')) else {
        return Some("origin_mismatch");
    };
    let path = rest.split('?').next().unwrap_or_default();
    let Some((dirs, last)) = path.rsplit_once('/') else {
        return Some("folder_invalid");
    };
    let segments: Vec<&str> = dirs.split('/').collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty() || *s == "." || *s == ".." || s.contains(['%', '\\', '#'])) {
        return Some("folder_invalid");
    }
    if !segments.contains(&item) {
        return Some("edition_mismatch");
    }
    if !file_matches(last, file) {
        return Some("filename_mismatch");
    }
    None
}

#[cfg(unix)]
pub(crate) fn receipt_mismatch(setup: &SavedBooks, item: &str, file: &str, href: &str) -> Option<&'static str> {
    if filename(setup, item, href).as_deref() == Some(file) {
        return None;
    }
    let origin = setup.paged.as_ref().and_then(|p| p.downloads.as_ref()).map(|d| d.delivery_origin.as_str()).unwrap_or_default();
    delivery_mismatch(origin, item, file, href)
}

#[cfg(all(unix, test))]
fn delivered(origin: &str, item: &str, file: &str, href: &str) -> bool {
    delivery_mismatch(origin, item, file, href).is_none()
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;
    #[test]
    fn only_the_offered_m4b_and_its_edition_delivery_match() {
        let id = "9780000000001";
        let selected = Selection { source: "librofm".into(), item: id.into(), page: 1 };
        let setup = selected.setup().unwrap();
        let base = format!("{}{}", setup.origin(), "/user/library/9780000000001/download");
        let link = format!("{base}?file=One+%26+Two.m4b&file_type=m4b");
        assert_eq!(filename(&setup, id, &link).as_deref(), Some("One & Two.m4b"));
        for bad in
            [link.replace(id, "9780000000002"), link.replace("One+%26+Two", "%2e%2e%2FOne"), format!("{link}&file=extra.m4b"), link.replace("m4b", "zip")]
        {
            assert!(filename(&setup, id, &bad).is_none());
        }
        let origin = "https://assets.libro.fm";
        let receipt = format!("{origin}/{id}/audio/One%20%26%20Two.m4b?sig=temporary");
        assert!(delivered(origin, id, "One & Two.m4b", &receipt));
        assert!(delivered(origin, id, "The Goose Girl.m4b", &format!("{origin}/{id}/The%20Goose%20Girl.m4b?sig=temporary")));
        assert!(delivered(origin, id, "The Goose Girl.m4b", &format!("{origin}/audiobooks/{id}/audio/The+Goose+Girl.m4b?sig=temporary")));
        assert_eq!(receipt_mismatch(&setup, id, "One & Two.m4b", &link), None);
        for (bad, want) in [
            (receipt.replace(id, "9780000000002"), "edition_mismatch"),
            (receipt.replace(id, &format!("x{id}")), "edition_mismatch"),
            (receipt.replace("assets.", "assets2."), "origin_mismatch"),
            (format!("{receipt}#fragment"), "fragment_or_length"),
            (receipt.replace("audio/", "../audio/"), "folder_invalid"),
            (receipt.replace("One%20%26%20Two.m4b", "Other.m4b"), "filename_mismatch"),
        ] {
            assert_eq!(delivery_mismatch(origin, id, "One & Two.m4b", &bad), Some(want), "{bad}");
            assert!(!delivered(origin, id, "One & Two.m4b", &bad));
        }
    }
}
