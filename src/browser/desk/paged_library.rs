//! Read a paginated shelf of purchased recordings through its accessible links.
use super::{
    Desk, at_rest,
    catalog::{names, nodes},
    details,
    music::{attrs, uri},
    reader::{Obj, Reader, Target},
    saved_player::named,
    shop_shelf,
};
use crate::{
    browser::cdp::invalid,
    integrations::{PagedLibrary, SavedBooks},
    stamp::Stamp,
    store::{BookDetails, CoverSource},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

async fn book_row(reader: &Reader, link: &Obj, page: &Obj) -> io::Result<(Obj, String)> {
    let mut parent = reader.parent(link).await?;
    for _ in 0..5 {
        if &parent == page {
            break;
        }
        let headings = names(reader, &parent, &[83]).await?;
        match headings.as_slice() {
            [title] => return Ok((parent, title.clone())),
            [] => parent = reader.parent(&parent).await?,
            _ => break,
        }
    }
    Err(invalid())
}

/// The moment this row says its book joined the shelf. The page shows words such as "2 hours ago" and keeps the time beside them.
async fn added(reader: &Reader, row: &Obj) -> Option<Stamp> {
    let mut found = None;
    for node in reader.matching(row, &[], &[116], 64).await.ok()? {
        let Ok(about) = attrs(reader, &node).await else { continue };
        if let Some(when) = about.get("datetime").and_then(|when| Stamp::parse_iso(when))
            && found.replace(when).is_some()
        {
            return None;
        }
    }
    found
}

/// Which page of the shelf an address shows. Nothing: it is not the shelf.
pub(super) fn page_number(setup: &SavedBooks, address: &str) -> Option<u16> {
    let paged = setup.paged.as_ref()?;
    let rest = address.split('#').next()?.strip_prefix(setup.origin())?.strip_prefix(&paged.library)?;
    if rest.is_empty() || rest.strip_prefix('?').is_some_and(|query| paged.region.as_deref() == Some(query)) {
        return Some(1);
    }
    rest.strip_prefix('?')?.split('&').find_map(|part| part.strip_prefix("page="))?.parse().ok().filter(|number| *number > 0)
}

/// The shelf's own page, when it is the one in front. Otherwise what to tell the trunk.
async fn shown(desk: &Desk, setup: &SavedBooks, number: u16) -> io::Result<Result<Target, Value>> {
    let target = desk.reader.target().await?;
    let at = page_number(setup, &target.address);
    if at == Some(number) && target.page.is_some() && desk.reader.own_tab().await? {
        return Ok(Ok(target));
    }
    // A site that wants a sign-in sends the browser to another page of its own.
    Ok(Err(json!({"ok":true,"ready":false,"elsewhere":target.page.is_some() && at.is_none()})))
}

async fn unmoved(desk: &Desk, start: &Target) -> io::Result<bool> {
    let end = desk.reader.target().await?;
    Ok(end.page == start.page && end.address.split('#').next() == start.address.split('#').next() && desk.reader.own_tab().await?)
}

/// The title, the date and the edition each row of one page names. Covers and file menus take far
/// longer, so `fill` reads those afterwards, a few rows at a time.
pub(super) async fn rows(desk: &Desk, setup: &SavedBooks, labels: &PagedLibrary, number: u16) -> io::Result<Value> {
    let target = match shown(desk, setup, number).await? {
        Ok(target) => target,
        Err(reply) => return Ok(reply),
    };
    let reader = &desk.reader;
    let doc = target.page.as_ref().ok_or_else(invalid)?;
    if setup.shop().is_some() {
        return shop_rows(desk, (&target, doc), setup, number).await;
    }
    let (mut books, mut unread, mut next, mut export) = (BTreeMap::new(), 0usize, None, false);
    let mut offered = BTreeSet::new();
    for link in nodes(reader, doc, &[88]).await? {
        let (Ok(name), Ok(href)) = (reader.name(&link).await, uri(reader, &link).await) else { continue };
        let path = href.strip_prefix(setup.origin()).unwrap_or("");
        export |= path == labels.export_path;
        if let Some(rest) = path.strip_prefix(&labels.detail_path) {
            offered.insert(rest.split(['-', '?', '#', '/']).next().unwrap_or(rest).to_owned());
        }
        if name == labels.next_page {
            next = page_number(setup, &href).filter(|to| *to > number);
        } else if name.trim().ends_with(&labels.play_link) {
            match row(reader, (setup, &href), &link, doc).await {
                Some((id, book)) => drop(books.insert(id, book)),
                None => unread += 1,
            }
        }
    }
    if !unmoved(desk, &target).await? {
        return Ok(json!({"ok":true,"ready":false}));
    }
    // The shelf's own address with books to play on it is the shelf. An empty one shows only its export link, and the
    // some storefronts omit that link from the full view, so neither is requested alone.
    let ready = export || !books.is_empty();
    // A page that is still being drawn can name a book whose row is not there yet.
    let whole = ready && unread == 0 && offered.iter().all(|id| books.contains_key(id));
    Ok(json!({"ok":true,"ready":ready,"books":books.into_values().collect::<Vec<_>>(),"next":next,"unread":unread,"whole":whole}))
}

async fn shop_rows(desk: &Desk, (target, doc): (&Target, &Obj), setup: &SavedBooks, number: u16) -> io::Result<Value> {
    let shelf = shop_shelf::read(&desk.reader, setup, doc, (number, None)).await?;
    let mut books = Vec::new();
    for (item, (container, title)) in &shelf.rows {
        let (authors, narrators) = shop_shelf::bylines(&desk.reader, container, setup).await.unwrap_or_default();
        books.push(json!({"item":item,"title":title,"address":setup.address(item),"authors":authors,"narrators":narrators,"added_at":null}));
    }
    if !unmoved(desk, target).await? {
        return Ok(json!({"ok":true,"ready":false}));
    }
    let ready = !books.is_empty() || shelf.unavailable > 0;
    Ok(json!({"ok":true,"ready":ready,"books":books,"next":shelf.next,"unread":shelf.unread,"whole":ready && shelf.unread == 0}))
}

async fn row(reader: &Reader, (setup, href): (&SavedBooks, &str), link: &Obj, doc: &Obj) -> Option<(String, Value)> {
    let id = href.strip_prefix(setup.origin())?.strip_prefix(&setup.book_path)?;
    let address = setup.address(id).filter(|address| address == href)?;
    let (container, title) = book_row(reader, link, doc).await.ok()?;
    // One title that cannot be kept must not stop the rest of its page.
    if title.trim().is_empty() || title.len() > 512 || title.chars().any(char::is_control) {
        return None;
    }
    let book = json!({"item":id,"title":title,"address":address,"added_at":added(reader, &container).await});
    Some((id.to_owned(), book))
}

/// The cover in a row: the one picture inside the link to this very edition's own page.
async fn cover(desk: &Desk, page: &Target, container: &Obj, (setup, id): (&SavedBooks, &str), settled: bool) -> io::Result<Option<String>> {
    let reader = &desk.reader;
    let mut owned = None;
    for link in nodes(reader, container, &[88]).await? {
        let Ok(href) = uri(reader, &link).await else { continue };
        if setup.detail_item(&href) != Some(id) {
            continue;
        }
        // The title can be a link to the same page.
        for picture in nodes(reader, &link, &[27]).await? {
            if owned.replace(picture).is_some() {
                return Ok(None);
            }
        }
    }
    let Some(picture) = owned else { return Ok(None) };
    Ok(at_rest::picture(reader, &desk.screen, &picture, (page.area, settled)).await)
}

/// The rows of these editions on the page in front, each with its heading.
async fn owned_rows(desk: &Desk, target: &Target, setup: &SavedBooks, items: &[&str]) -> io::Result<BTreeMap<String, Obj>> {
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let doc = target.page.as_ref().ok_or_else(invalid)?;
    if setup.shop().is_some() {
        let shelf = shop_shelf::read(&desk.reader, setup, doc, (1, Some(items))).await?;
        return Ok(shelf.rows.into_iter().map(|(item, (container, _))| (item, container)).collect());
    }
    let mut found = BTreeMap::new();
    for link in nodes(&desk.reader, doc, &[88]).await? {
        let Ok(href) = uri(&desk.reader, &link).await else { continue };
        let Some(id) = items.iter().find(|id| setup.address(id).as_deref() == Some(&href)) else { continue };
        if !desk.reader.name(&link).await?.trim().ends_with(&labels.play_link) {
            continue;
        }
        let Ok((container, _)) = book_row(&desk.reader, &link, doc).await else { continue };
        if found.insert((*id).to_owned(), container).is_some() {
            return Err(invalid());
        }
    }
    Ok(found)
}

/// A reopened page can draw just the first few rows before the rest arrive. Use one fresh
/// snapshot for the whole batch, never handles from an earlier version of the page.
async fn loaded_rows<T>(wanted: &[&str], mut read: impl AsyncFnMut() -> io::Result<BTreeMap<String, T>>) -> io::Result<BTreeMap<String, T>> {
    use std::time::Duration;
    use tokio::time::{Instant, sleep_until};

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let rows = read().await?;
        if wanted.iter().all(|id| rows.contains_key(*id)) || Instant::now() >= deadline {
            return Ok(rows);
        }
        sleep_until(deadline.min(Instant::now() + Duration::from_millis(150))).await;
    }
}

/// Read the covers of some rows, and whether others offer a single file. What cannot be read is left out.
pub(super) async fn fill(desk: &Desk, setup: &SavedBooks, number: u16, (covers, files): (&[String], &[String])) -> io::Result<Value> {
    let target = match shown(desk, setup, number).await? {
        Ok(target) => target,
        Err(reply) => return Ok(reply),
    };
    let wanted: Vec<&str> = covers.iter().chain(files).map(String::as_str).collect();
    let rows = loaded_rows(&wanted, || owned_rows(desk, &target, setup, &wanted)).await?;
    let mut seen: BTreeMap<&str, Value> = rows.keys().map(|id| (id.as_str(), json!({"item":id}))).collect();
    let mut settled = false;
    for id in covers {
        let (Some(container), Some(book)) = (rows.get(id), seen.get_mut(id.as_str())) else { continue };
        book["cover"] = json!(cover(desk, &target, container, (setup, id), settled).await.ok().flatten());
        settled = true;
    }
    for id in files {
        let (Some(container), Some(book)) = (rows.get(id), seen.get_mut(id.as_str())) else { continue };
        if let Ok(offers) = super::file_menu::read(desk, &target, setup, Some(container)).await {
            book["files"] = json!(offers.verdict(id));
        }
    }
    if !unmoved(desk, &target).await? {
        return Ok(json!({"ok":true,"ready":false}));
    }
    Ok(json!({"ok":true,"ready":true,"books":seen.into_values().collect::<Vec<_>>()}))
}

/// Re-open the exact owned row under the current sign-in before accepting a file request.
pub(super) async fn download_link(desk: &Desk, setup: &SavedBooks, item: &str, page: u16) -> io::Result<Option<super::file_menu::File>> {
    let target = shown(desk, setup, page).await?.map_err(|_| invalid())?;
    let Some(container) = owned_rows(desk, &target, setup, &[item]).await?.remove(item) else { return Ok(None) };
    let mut offers = super::file_menu::read(desk, &target, setup, Some(&container)).await?;
    if offers.verdict(item).is_none() {
        // This row's own menu could not be told from the others, so all of them are looked through.
        offers = super::file_menu::read(desk, &target, setup, None).await?;
    }
    Ok(offers.take(item))
}

fn value_after<'a>(lines: &'a [String], key: &str) -> Option<&'a str> {
    let index = lines.iter().position(|s| s == key)?;
    lines[index + 1..].iter().map(|s| s.trim()).find(|s| !s.is_empty() && *s != ":")
}
fn credits(lines: &[String], singular: &str, plural: &str) -> Vec<String> {
    let Some(index) = lines.iter().position(|s| s.trim_end_matches(':') == singular || s.trim_end_matches(':') == plural) else { return Vec::new() };
    let mut names = Vec::new();
    let mut next = true;
    for text in &lines[index + 1..] {
        let text = text.trim();
        if matches!(text, ":" | "") {
            continue;
        }
        if matches!(text, "," | ";" | "&" | "and" | ", and") {
            next = true;
            continue;
        }
        if !next || text.len() > 512 || names.len() >= 32 {
            break;
        }
        names.push(text.to_owned());
        next = false;
    }
    names
}
async fn summary(reader: &Reader, page: &Obj, label: &str) -> io::Result<Option<String>> {
    let Some(panel) = named(reader, page, 49, label).await? else { return Ok(None) };
    Ok(details::tidy(names(reader, &panel, &[116]).await?.into_iter()))
}
pub(super) async fn metadata(desk: &Desk, start: &Target, title: &str, item: &str, setup: &SavedBooks) -> io::Result<Value> {
    if setup.shop().is_some() {
        return super::shop_page::metadata(desk, start, (title, item), setup).await;
    }
    let reader = &desk.reader;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let prefix = setup.detail_address(item).ok_or_else(invalid)?;
    let doc = start.page.as_ref().ok_or_else(invalid)?;
    if !(start.address == prefix || start.address.strip_prefix(&prefix).is_some_and(|s| s.starts_with('-'))) || !reader.own_tab().await? {
        return Err(invalid());
    }
    let lines = names(reader, doc, &[116]).await?;
    if value_after(&lines, "ISBN") != Some(item) || !names(reader, doc, &[83]).await?.iter().any(|s| s == title) {
        return Err(invalid());
    }
    let mut cover = None;
    let label = format!("{}{title}", labels.artwork);
    for image in nodes(reader, doc, &[27]).await? {
        let name = reader.name(&image).await?;
        if name == label || name.strip_prefix(&label).is_some_and(|s| s.starts_with(" by ")) {
            cover = at_rest::picture(reader, &desk.screen, &image, (start.area, false)).await;
            break;
        }
    }
    let description = summary(reader, doc, &labels.summary).await?;
    let length = value_after(&lines, "LENGTH").or_else(|| value_after(&lines, "Length")).map(|s| s.replace(" and ", " ").replace(',', ""));
    let seconds = length.as_deref().and_then(super::saved_details::duration);
    let details = BookDetails {
        authors: credits(&lines, "Author", "Authors"),
        narrators: credits(&lines, "Narrator", "Narrators"),
        seconds,
        approximate: seconds.is_some(),
        description_complete: description.is_some(),
        description,
        cover_source: cover.as_ref().map(|_| CoverSource::Page),
        cover,
        ..Default::default()
    };
    let end = reader.target().await?;
    if end.address != start.address || end.page != start.page || !reader.own_tab().await? {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"details":details}))
}

#[cfg(test)]
mod tests {
    use super::{loaded_rows, page_number};
    use std::{collections::BTreeMap, time::Duration};
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn a_reopened_shelf_can_draw_its_rows_in_stages() {
        let start = Instant::now();
        let rows = loaded_rows(&["a", "b", "a"], || async {
            let mut rows = BTreeMap::from([("a".to_owned(), 1), ("other".to_owned(), 2)]);
            if start.elapsed() >= Duration::from_millis(650) {
                rows = BTreeMap::from([("a".to_owned(), 3), ("b".to_owned(), 4)]);
            }
            Ok(rows)
        })
        .await
        .unwrap();
        assert_eq!(rows, BTreeMap::from([("a".to_owned(), 3), ("b".to_owned(), 4)]));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_edition_does_not_discard_its_neighbours() {
        let start = Instant::now();
        let read = || async { Ok(BTreeMap::from([("a".to_owned(), 1)])) };
        assert_eq!(loaded_rows(&["a", "a"], read).await.unwrap()["a"], 1);
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(loaded_rows(&["a", "b"], read).await.unwrap()["a"], 1);
        assert_eq!(start.elapsed(), Duration::from_secs(2));
    }

    #[test]
    fn a_shelf_page_is_known_by_its_address_and_nothing_else_is_one() {
        let books = |id| crate::integrations::find(id).unwrap().books().unwrap();
        let (plain, shop) = (books("librofm"), books("audible"));
        let first = plain.library_address();
        for (address, number) in [
            ("", Some(1)),
            ("#menu", Some(1)),
            ("?page=3", Some(3)),
            ("?sort=title&page=12#menu", Some(12)),
            ("?page=0", None),
            ("?sort=title", None),
            ("/export.csv", None),
        ] {
            assert_eq!(page_number(&plain, &format!("{first}{address}")), number, "{address}");
        }
        assert_eq!(page_number(&plain, "https://libro.fm/login"), None);
        for number in [1, 2, 13] {
            assert_eq!(page_number(&shop, &shop.library_page(number)), Some(number));
        }
        // The shop's own links leave out what Opry adds, and put things of their own behind the number.
        assert_eq!(page_number(&shop, "https://www.audible.com/library/audiobooks?page=4&ref_pageloadid=x"), Some(4));
        assert_eq!(page_number(&shop, "https://www.audible.com/library/audiobooks?page=0"), None);
        assert_eq!(page_number(&shop, "https://www.audible.de/library/audiobooks"), None);
    }
}
