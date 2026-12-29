//! Read the official file choices shown by a purchased edition's library menu.
use super::{
    Desk,
    catalog::nodes,
    music::uri,
    reader::{Obj, Target},
};
use crate::{browser::cdp::invalid, integrations::SavedBooks};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

const MENU_ITEM: u32 = 35;
const BUTTON: u32 = 43;
const STATIC_TEXT: u32 = 116;

/// What the menus offer for each edition, and which editions had a menu that was read.
#[derive(Default)]
pub(super) struct Offers(BTreeMap<String, Option<File>>, BTreeSet<String>);

/// An edition's file: its link, and about how large the site says it is.
pub(super) struct File {
    pub link: String,
    pub size: Option<u64>,
}

impl Offers {
    pub(super) fn take(&mut self, item: &str) -> Option<File> {
        self.0.remove(item).flatten()
    }

    /// Whether the edition has a single file to copy. Nothing: its menu was not read.
    pub(super) fn verdict(&self, item: &str) -> Option<bool> {
        self.1.contains(item).then(|| self.0.get(item).is_some_and(Option::is_some))
    }

    /// The official path identifies the edition even when the accessible menu has no row parent.
    /// A ZIP establishes that the menu opened. Only a single M4B is eligible for copying.
    fn observe(&mut self, setup: &SavedBooks, href: &str, label: &str) -> bool {
        let Some(labels) = setup.paged.as_ref().and_then(|p| p.downloads.as_ref()) else { return false };
        let Some((before, after)) = labels.path.split_once("{item}") else { return false };
        let Some((path, _)) = href.split_once('?') else { return false };
        let Some(id) = path.strip_prefix(setup.origin()).and_then(|s| s.strip_prefix(before)).and_then(|s| s.strip_suffix(after)) else { return false };
        if setup.address(id).is_none() {
            return false;
        }
        self.1.insert(id.to_owned());
        if crate::purchases::filename(setup, id, href).is_some() {
            self.0
                .entry(id.to_owned())
                .and_modify(|saved| {
                    if saved.as_ref().is_none_or(|file| file.link != href) {
                        *saved = None;
                    }
                })
                .or_insert_with(|| Some(File { link: href.to_owned(), size: stated_size(label) }));
        }
        true
    }
}

/// The size in words such as "M4B (356 MB)" or "356 MB, 2 mins left". It is rounded, so it is good for showing how far a file has come.
fn stated_size(label: &str) -> Option<u64> {
    let words: Vec<&str> = label.split_whitespace().collect();
    words.windows(2).find_map(|pair| {
        let unit = match pair[1].trim_end_matches([')', ',']).to_ascii_uppercase().as_str() {
            "KB" => 1024.0,
            "MB" => 1024.0 * 1024.0,
            "GB" => 1024.0 * 1024.0 * 1024.0,
            _ => return None,
        };
        let count: f64 = pair[0].trim_start_matches('(').parse().ok()?;
        (count > 0.0 && count < 10_000.0).then_some((count * unit).round() as u64)
    })
}

/// The site has called this menu "Files" and "Download files".
fn names_menu(name: &str, label: &str) -> bool {
    name.split_whitespace().last().is_some_and(|word| word.eq_ignore_ascii_case(label))
}

async fn expand(desk: &Desk, doc: &Obj, setup: &SavedBooks, menu: &Obj, offers: &mut Offers) -> io::Result<()> {
    let before = nodes(&desk.reader, doc, &[88]).await?;
    if !desk.reader.act(menu).await? {
        return Ok(());
    }
    for _ in 0..10 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let mut opened = false;
        for link in nodes(&desk.reader, doc, &[88]).await?.iter().filter(|link| !before.contains(link)) {
            if let Ok(href) = uri(&desk.reader, link).await {
                opened |= offers.observe(setup, &href, &desk.reader.name(link).await?);
            }
        }
        if opened {
            break;
        }
    }
    desk.reader.act(menu).await?;
    Ok(())
}

/// Read the choices in one row's menu, or in every row's when no row is given.
pub(super) async fn read(desk: &Desk, page: &Target, setup: &SavedBooks, row: Option<&Obj>) -> io::Result<Offers> {
    let mut offers = Offers::default();
    let Some(labels) = setup.paged.as_ref().and_then(|p| p.downloads.as_ref()) else { return Ok(offers) };
    let doc = page.page.as_ref().ok_or_else(invalid)?;
    let mut menus = Vec::new();
    for link in nodes(&desk.reader, row.unwrap_or(doc), &[88]).await? {
        let Ok(href) = uri(&desk.reader, &link).await else { continue };
        if href.split('#').next() == Some(&page.address) && names_menu(&desk.reader.name(&link).await?, &labels.menu) {
            menus.push(link);
        } else {
            offers.observe(setup, &href, &desk.reader.name(&link).await?);
        }
    }
    for menu in menus {
        expand(desk, doc, setup, &menu, &mut offers).await?;
    }
    let end = desk.reader.target().await?;
    if end.page != page.page || end.address.split('#').next() != Some(&page.address) || !desk.reader.own_tab().await? {
        return Err(invalid());
    }
    Ok(offers)
}

/// Show Chrome's download list. A tab that has only just come to the front may not have the
/// keyboard yet, so the key is pressed again if need be.
async fn open_list(desk: &Desk) -> io::Result<()> {
    desk.screen.focus_window()?;
    desk.screen.key("Escape")?;
    for _ in 0..4 {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        desk.screen.shortcut(super::Shortcut::Downloads)?;
        for _ in 0..8 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            if desk.reader.target().await.is_ok_and(|page| is_list(&page)) {
                return Ok(());
            }
        }
    }
    tracing::debug!("purchase stage list did not open");
    Err(invalid())
}

fn is_list(page: &Target) -> bool {
    page.address.trim_end_matches('/') == "chrome://downloads"
}

/// Stop whatever is still arriving and empty the list. Only Opry's own transfers are ever in it:
/// the browser saves nothing at any other time. A file that is arriving can only be stopped from
/// its row's menu, so each row's menu is opened once to look.
pub(super) async fn clear_downloads(desk: &Desk) -> io::Result<()> {
    open_list(desk).await?;
    let (mut looked, mut quiet) = (Vec::new(), 0);
    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let Ok(page) = desk.reader.target().await else { continue };
        let (true, Some(doc)) = (is_list(&page), page.page) else { continue };
        // The list redraws after each press, so the rest are found again.
        quiet = if press_next(desk, &doc, &mut looked).await? { 0 } else { quiet + 1 };
        if quiet >= 8 {
            return Ok(());
        }
    }
    Err(invalid())
}

/// Press the next thing that empties the list. False: nothing is left to press.
async fn press_next(desk: &Desk, doc: &Obj, looked: &mut Vec<Obj>) -> io::Result<bool> {
    let mut menus = Vec::new();
    for control in nodes(&desk.reader, doc, &[MENU_ITEM, BUTTON]).await? {
        let name = desk.reader.name(&control).await?.to_lowercase();
        if name.starts_with("cancel") || name.starts_with("delete from history") {
            return desk.reader.act(&control).await;
        }
        if name.starts_with("more actions") && !looked.contains(&control) {
            menus.push(control);
        }
    }
    let Some(menu) = menus.into_iter().next() else { return Ok(false) };
    let pressed = desk.reader.act(&menu).await?;
    looked.push(menu);
    Ok(pressed)
}

/// How large the browser says the arriving file is. Its row in the list reads "3 MB/s - 12.1 MB of 356 MB, 2 mins left".
pub(super) async fn arriving_size(desk: &Desk) -> io::Result<Option<u64>> {
    open_list(desk).await?;
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let Ok(page) = desk.reader.target().await else { continue };
        let (true, Some(doc)) = (is_list(&page), page.page) else { continue };
        for text in nodes(&desk.reader, &doc, &[STATIC_TEXT]).await? {
            if let Some(size) = size_to_come(&desk.reader.name(&text).await?) {
                return Ok(Some(size));
            }
        }
    }
    Ok(None)
}

fn size_to_come(row: &str) -> Option<u64> {
    let (so_far, whole) = row.split_once(" of ")?;
    stated_size(so_far).and(stated_size(whole))
}

/// Scheme and host only, for safe diagnostics without paths, filenames, or tokens.
fn receipt_host(href: &str) -> String {
    reqwest::Url::parse(href).ok().and_then(|u| Some(format!("{}://{}", u.scheme(), u.host_str()?))).unwrap_or_else(|| "invalid".to_owned())
}

/// Chrome's own download list identifies the delivered URL even when the file came
/// through a redirect. Read the newest row for this name while its file still exists.
pub(in crate::browser) async fn verify_receipt(desk: &Desk, selection: &crate::purchases::Selection, file: &str) -> io::Result<()> {
    open_list(desk).await?;
    let reader = &desk.reader;
    let mut links_seen = 0;
    let setup = selection.setup().ok_or_else(invalid)?;
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let Ok(page) = reader.target().await else { continue };
        if !is_list(&page) {
            continue;
        }
        let Some(doc) = page.page else { continue };
        let links = nodes(reader, &doc, &[88]).await?;
        links_seen = links.len();
        for link in links {
            let name = reader.name(&link).await?;
            if !name.contains(file) {
                continue;
            }
            let delivered = uri(reader, &link).await?;
            if let Some(reason) = crate::purchases::receipt_mismatch(&setup, &selection.item, file, &delivered) {
                tracing::warn!(reason, host = %receipt_host(&delivered), "purchase receipt rejected");
                return Err(invalid());
            }
            let removed = forget_download(reader, &doc, &link).await;
            if removed.is_err() {
                tracing::warn!("purchase receipt could not be removed from browser history");
            }
            return removed;
        }
    }
    tracing::warn!(links_seen, "purchase receipt missing from browser downloads list");
    Err(invalid())
}

async fn press_delete(reader: &super::Reader, scope: &Obj, doc: &Obj, link: &Obj) -> io::Result<bool> {
    for control in nodes(reader, scope, &[MENU_ITEM, BUTTON]).await? {
        if reader.name(&control).await?.eq_ignore_ascii_case("Delete from history") && reader.act(&control).await? {
            for _ in 0..15 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if !nodes(reader, doc, &[88]).await?.contains(link) {
                    return Ok(true);
                }
            }
            return Err(invalid());
        }
    }
    Ok(false)
}

/// Remove this transfer's entry from Chrome's own history. Only a group containing this
/// one filename link can supply its button (directly or via its More actions menu).
async fn forget_download(reader: &super::Reader, doc: &Obj, link: &Obj) -> io::Result<()> {
    let mut group = reader.parent(link).await?;
    for _ in 0..8 {
        if &group == doc {
            break;
        }
        let links = nodes(reader, &group, &[88]).await?;
        if links.len() > 1 {
            break;
        }
        if press_delete(reader, &group, doc, link).await? {
            return Ok(());
        }
        for button in nodes(reader, &group, &[BUTTON]).await? {
            if reader.name(&button).await?.to_lowercase().starts_with("more actions") && reader.act(&button).await? {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                if press_delete(reader, doc, doc, link).await? {
                    return Ok(());
                }
            }
        }
        group = reader.parent(&group).await?;
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::{names_menu, size_to_come, stated_size};

    #[test]
    fn a_file_s_size_is_read_from_its_label() {
        for (label, size) in [
            ("Audio m4b (1 MB)", Some(1 << 20)),
            ("M4B (2.5 GB)", Some(5 << 29)),
            ("M4B 937 MB", Some(937 << 20)),
            ("27.5 KB, 1 min left", Some(28_160)),
            ("M4B", None),
            ("Part 2 (MB)", None),
        ] {
            assert_eq!(stated_size(label), size, "{label}");
        }
    }

    #[test]
    fn the_browser_s_row_tells_how_much_is_to_come() {
        assert_eq!(size_to_come("0 B/s - 13.9 KB of 27.5 KB"), Some(28_160));
        assert_eq!(size_to_come("3.1 MB/s - 12.1 MB of 356 MB, 2 mins left"), Some(356 << 20));
        // A size it does not know yet, a finished file and a book's name say nothing.
        for row in ["3.1 MB/s - 12.1 MB", "Canceled", "The Lord of 5 MB"] {
            assert_eq!(size_to_come(row), None, "{row}");
        }
    }

    #[test]
    fn the_file_menu_is_known_by_either_of_its_names() {
        for name in ["Files", "Download files", " Amber Files "] {
            assert!(names_menu(name, "Files"), "{name}");
        }
        for name in ["", "Play now", "Filesystem", "Files help"] {
            assert!(!names_menu(name, "Files"), "{name}");
        }
    }
}
