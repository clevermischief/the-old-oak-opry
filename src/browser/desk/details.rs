//! Extract only labeled bibliographic fields and isolated, fully visible artwork.
use super::{
    Desk,
    catalog::{names, nodes},
    origin,
    reader::{Obj, Reader},
    screen::{Rect, Screen},
};
use crate::{browser::cdp::invalid, store::BookDetails};
use serde_json::{Value, json};
use std::io;

fn inside(a: Rect, b: Rect) -> bool {
    a.x >= b.x
        && a.y >= b.y
        && i64::from(a.x) + i64::from(a.w) <= i64::from(b.x) + i64::from(b.w)
        && i64::from(a.y) + i64::from(a.h) <= i64::from(b.y) + i64::from(b.h)
}

/// A picture of what the page shows at this thing. `drawn` refuses one the page has not painted
/// yet: a thing is named and placed before its picture arrives.
pub(super) async fn thumbnail(reader: &Reader, screen: &Screen, node: &Obj, view: Rect, drawn: bool) -> Option<String> {
    let area = reader.area(node).await.ok()?;
    if !valid_thumbnail(area, view, screen.size()) {
        return None;
    }
    if !isolated(reader, node, area).await.ok()? {
        return None;
    }
    let encoded = encode_crop(screen, area, drawn).await?;
    (reader.area(node).await.ok()? == area).then_some(encoded)
}

pub(super) async fn encode_crop(screen: &Screen, area: Rect, drawn: bool) -> Option<String> {
    let pixels = screen.pixels(area).ok()?;
    if drawn && !painted(&pixels, area.w as usize) {
        return None;
    }
    // Kept artwork is encoded finely. A picture too large that way is kept at the lighter setting.
    let mut encoded = None;
    for quality in [super::picture::KEPT_QUALITY, super::picture::VIEW_QUALITY] {
        let jpeg = super::picture::encode(&pixels, area.w as usize, area.h as usize, quality).await.ok()?;
        if jpeg.len() <= 80_000 {
            encoded = Some(jpeg);
            break;
        }
    }
    encoded
}

pub(super) fn valid_thumbnail(area: Rect, view: Rect, screen: (i32, i32)) -> bool {
    (24..=640).contains(&area.w) && (24..=640).contains(&area.h) && inside(area, view) && area.within(screen) == Some(area)
}

async fn isolated(reader: &Reader, node: &Obj, area: Rect) -> io::Result<bool> {
    if !reader.children(node).await?.is_empty() {
        return Ok(false);
    }
    Ok(mostly_uncovered(&uncovered(reader, node, area).await?))
}

/// A site may lay a small decoration over one corner of a cover. The picture still counts when its
/// middle and at least three of its four corners are its own; anything more is something in front of it.
fn mostly_uncovered(places: &[(bool, u32)]) -> bool {
    let [corners @ .., middle] = places else { return false };
    middle.0 && corners.len() == 4 && corners.iter().filter(|(alone, _)| *alone).count() >= 3
}

/// What the page has at a picture's four corners and its middle: whether it is the picture itself,
/// and otherwise the role of what lies over it there.
pub(super) async fn uncovered(reader: &Reader, node: &Obj, area: Rect) -> io::Result<Vec<(bool, u32)>> {
    let target = reader.target().await?;
    let page = target.page.ok_or_else(invalid)?;
    let visible = inside(area, target.area);
    // Stay inside rounded corners (within five percent on ordinary covers).
    let inset = (area.w.min(area.h) / 20).clamp(2, 8);
    let (right, bottom) = (area.w - inset - 1, area.h - inset - 1);
    let corners = [(inset, inset), (right, inset), (inset, bottom), (right, bottom), (area.w / 2, area.h / 2)];
    let mut found = Vec::new();
    for (dx, dy) in corners {
        found.push(super::at_rest::hit(reader, (&page, node), (area, (area.x + dx, area.y + dy)), visible).await?);
    }
    Ok(found)
}

// Ignore the outer edge of the image. A loading tile can already have a border.
fn painted(pixels: &[u8], width: usize) -> bool {
    let rows = pixels.chunks_exact(width * 4);
    let height = rows.len();
    let (dx, dy) = ((width / 12).max(1), (height / 12).max(1));
    let mut interior = rows.skip(dy).take(height - 2 * dy).flat_map(|row| row[dx * 4..(width - dx) * 4].as_chunks::<4>().0);
    let Some(first) = interior.next() else { return false };
    interior.filter(|p| (0..3).any(|i| first[i].abs_diff(p[i]) >= 8)).take(8).count() == 8
}

pub(super) async fn same_image(reader: &Reader, hit: &Obj, node: &Obj, area: Rect) -> io::Result<bool> {
    if hit == node {
        return Ok(true);
    }
    if hit.0 != node.0 || reader.area(hit).await? != area {
        return Ok(false);
    }
    // A picture with pointer events disabled returns its enclosing link or panel.
    // Accept only a wrapper the exact size of the picture with that picture as its only child.
    match reader.role(hit).await? {
        85 | 88 => Ok(reader.children(hit).await?.as_slice() == std::slice::from_ref(node)),
        27 => Ok(reader.name(hit).await? == reader.name(node).await? && reader.children(hit).await?.is_empty()),
        _ => Ok(false),
    }
}

/// A drawing, or an image.
const PICTURES: &[u32] = &[6, 27];
const LIST_ITEM: u32 = 32;
const PARAGRAPH: u32 = 73;
const HEADING: u32 = 83;
const TEXT: u32 = 116;
const LONGEST_DESCRIPTION: usize = 4000;
/// The description comes early on a page. What follows it, such as a list of other titles, need not be read.
const FIRST_WORDS: i32 = 600;

/// Whether a picture's name says it is this library's own logo. Sites put the name in quotation
/// marks of one kind or another, or in none.
fn names_logo(label: &str, library: &str) -> bool {
    let plain = |s: &str| {
        let bare: String = s.chars().filter(|c| !matches!(c, '“' | '”' | '‘' | '’' | '"' | '\'')).collect();
        bare.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    };
    let (label, library) = (plain(label), plain(library));
    !library.is_empty() && (label == format!("logo for {library}") || label == format!("{library} logo"))
}

/// Whether a heading names this title. A page and the loans list differ in their spacing and in
/// the kind of apostrophe they use, so only the letters and digits are compared.
fn names_title(heading: &str, title: &str) -> bool {
    let key = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let (heading, title) = (key(heading), key(title));
    !title.is_empty() && heading == title
}

/// The paragraphs as one text, a blank line between them. A lone bullet or an empty line is dropped.
pub(super) fn tidy(paragraphs: impl Iterator<Item = String>) -> Option<String> {
    let mut out = String::new();
    for paragraph in paragraphs {
        let words = paragraph.split_whitespace().collect::<Vec<_>>().join(" ");
        // A listed point arrives as its bullet and its words, sometimes with nothing between them.
        let words = match words.strip_prefix('•') {
            Some(point) if !point.is_empty() && !point.starts_with(' ') => format!("• {point}"),
            _ => words,
        };
        if words.chars().count() < 2 || words.chars().any(char::is_control) {
            continue;
        }
        if out.chars().count() + words.chars().count() > LONGEST_DESCRIPTION {
            break;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&words);
    }
    (!out.is_empty()).then_some(out)
}

/// What the page says about the book: the paragraphs and listed points between its title and the
/// next heading. A button's or a link's words there are not part of it.
async fn description(reader: &Reader, page: &Obj, title: &str) -> io::Result<Option<String>> {
    let mut within = false;
    let mut paragraphs: Vec<(Obj, String)> = Vec::new();
    for node in reader.matching(page, &[], &[HEADING, TEXT], FIRST_WORDS).await? {
        // A page can keep changing elsewhere, as a turning panel of facts does. A thing that has
        // gone by the time it is looked at is passed over; it does not spoil the rest.
        let Ok(role) = reader.role(&node).await else { continue };
        if role == HEADING {
            if within {
                break;
            }
            within = reader.name(&node).await.is_ok_and(|name| names_title(&name, title));
        } else if within && let Some((parent, words)) = run_of_words(reader, &node).await {
            match paragraphs.last_mut() {
                // One paragraph can arrive as several runs of text, where part of it is in italics.
                Some((last, text)) if *last == parent => text.push_str(&words),
                _ => paragraphs.push((parent, words)),
            }
        }
    }
    Ok(tidy(paragraphs.into_iter().map(|(_, text)| text)))
}

/// A run of text that belongs to a paragraph or a listed point, with the thing it sits inside.
async fn run_of_words(reader: &Reader, node: &Obj) -> Option<(Obj, String)> {
    let parent = reader.parent(node).await.ok()?;
    matches!(reader.role(&parent).await.ok()?, PARAGRAPH | LIST_ITEM).then_some(())?;
    Some((parent, reader.name(node).await.ok()?))
}

/// A picture for a library: its own logo where the page draws one, and otherwise its card's decoration.
pub(super) async fn badge(reader: &Reader, screen: &Screen, page: &Obj, library: &str, view: Rect) -> io::Result<Option<String>> {
    if library.is_empty() {
        return Ok(None);
    }
    match logo(reader, screen, page, library, view).await? {
        Some(art) => Ok(Some(art)),
        None => card_art(reader, screen, page, library, view).await,
    }
}

/// The logo of whichever of these libraries the page showing is about. The page must be the one
/// the integration names for that, or a page under it.
pub(super) async fn library_art(desk: &Desk, origin: &str, path: &str, libraries: &[String]) -> io::Result<Value> {
    let reader = &desk.reader;
    let start = reader.target().await?;
    let (wanted, here) = (format!("{origin}{path}"), start.address.split(['?', '#']).next().unwrap_or_default());
    if here != wanted && !here.strip_prefix(&wanted).is_some_and(|rest| rest.starts_with('/')) {
        return Err(invalid());
    }
    let page = start.page.as_ref().ok_or_else(invalid)?;
    let mut found = json!({"ok":true});
    for library in libraries.iter().take(16) {
        if let Some(art) = logo(reader, &desk.screen, page, library, start.area).await? {
            found = json!({"ok":true,"library":library,"art":art});
            break;
        }
    }
    let end = reader.target().await?;
    if start.page != end.page || start.address != end.address {
        return Err(invalid());
    }
    Ok(found)
}

async fn logo(reader: &Reader, screen: &Screen, page: &Obj, library: &str, view: Rect) -> io::Result<Option<String>> {
    for picture in nodes(reader, page, PICTURES).await? {
        if names_logo(&reader.name(&picture).await?, library)
            && let Some(art) = thumbnail(reader, screen, &picture, view, true).await
        {
            return Ok(Some(art));
        }
    }
    Ok(None)
}

async fn card_art(reader: &Reader, screen: &Screen, page: &Obj, library: &str, view: Rect) -> io::Result<Option<String>> {
    let lib = library.to_lowercase();
    let artwork = [format!("{lib} card artwork"), format!("card artwork for {lib}"), format!("decorative card artwork for {lib}")];
    for image in nodes(reader, page, &[27]).await? {
        if artwork.contains(&reader.name(&image).await?.to_lowercase())
            && let Some(art) = thumbnail(reader, screen, &image, view, false).await
        {
            return Ok(Some(art));
        }
    }
    for heading in nodes(reader, page, &[83]).await? {
        if !reader.name(&heading).await?.eq_ignore_ascii_case(library)
            && !names(reader, &heading, &[116]).await?.iter().any(|s| s.eq_ignore_ascii_case(library))
        {
            continue;
        }
        for image in nodes(reader, &heading, &[27]).await? {
            let label = reader.name(&image).await?.to_lowercase();
            if !lib.is_empty()
                && (label == lib || label == format!("{lib} logo") || label == format!("logo for {lib}") || label == format!("{lib} card artwork"))
            {
                return Ok(thumbnail(reader, screen, &image, view, false).await);
            }
        }
    }
    Ok(None)
}

pub(super) async fn cover(reader: &Reader, screen: &Screen, page: &Obj, title: &str, view: Rect) -> io::Result<Option<String>> {
    let title = title.to_lowercase();
    let labels = [
        format!("cover of {title}"),
        format!("cover of '{title}'"),
        format!("cover for {title}"),
        format!("audiobook: '{title}'. cover image."),
        format!("audiobook: '{title}'. cover art."),
    ];
    let mut candidates = Vec::new();
    for image in nodes(reader, page, &[27]).await? {
        if labels.contains(&reader.name(&image).await?.trim().to_lowercase())
            && let Ok(area) = reader.area(&image).await
        {
            candidates.push((std::cmp::Reverse(i64::from(area.w) * i64::from(area.h)), image));
        }
    }
    candidates.sort_by_key(|(size, _)| *size);
    // A page can show the same cover again as a small picture elsewhere, such as beside what is
    // playing now. That one never stands in for the cover itself.
    let largest = candidates.first().map_or(0, |(size, _)| size.0);
    for (size, node) in candidates {
        if size.0 * 2 < largest {
            break;
        }
        if let Some(image) = thumbnail(reader, screen, &node, view, true).await {
            return Ok(Some(image));
        }
    }
    Ok(None)
}

pub(super) async fn read(desk: &Desk, site: &str, item: &str, title: &str) -> io::Result<Value> {
    let reader = &desk.reader;
    let start = reader.target().await?;
    let path = start.address.split(['?', '#']).next().ok_or_else(invalid)?;
    if origin(path) != site {
        return Err(invalid());
    }
    let page = start.page.as_ref().ok_or_else(invalid)?;
    if let Some(setup) = crate::integrations::SavedBooks::for_site(site) {
        return super::saved_details::read_page(desk, &start, (path, item, title), &setup).await;
    }
    if path.rsplit('/').next() != Some(item) {
        return Err(invalid());
    }
    let mut details = table(reader, page).await?;
    if details.is_none() && !names(reader, page, &[83]).await?.iter().any(|name| name.trim().eq_ignore_ascii_case(title)) {
        return Err(invalid());
    }
    if details.is_some()
        && !primary_cover(reader, page, title).await?
        && !names(reader, page, &[83]).await?.iter().any(|s| s.trim().eq_ignore_ascii_case(title))
    {
        return Err(invalid());
    }
    let mut details = match details.take() {
        Some(d) => d,
        None => {
            let mut d = BookDetails::default();
            for label in names(reader, page, &[116]).await? {
                if let Some((key, value)) = label.split_once(':') {
                    assign(&mut d, key, value);
                }
            }
            d
        }
    };
    details.cover = cover(reader, &desk.screen, page, title, start.area).await?;
    // A page laid out in some other way has no description to give. The rest of what was read still counts.
    details.description = description(reader, page, title).await.unwrap_or(None);
    let end = reader.target().await?;
    if details == BookDetails::default() || start.page != end.page || start.address != end.address {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"details":details}))
}

async fn primary_cover(reader: &Reader, page: &Obj, title: &str) -> io::Result<bool> {
    let label = format!("Audiobook: '{title}'. Cover image.");
    for obj in nodes(reader, page, &[27]).await? {
        if reader.name(&obj).await?.eq_ignore_ascii_case(&label) && reader.area(&obj).await?.w >= 120 {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn table(reader: &Reader, page: &Obj) -> io::Result<Option<BookDetails>> {
    let mut details = BookDetails::default();
    let mut audio = false;
    for header in nodes(reader, page, &[47]).await? {
        let key = names(reader, &header, &[116]).await?.join(" ").trim().to_ascii_lowercase();
        if !matches!(key.as_str(), "format" | "duration" | "edition" | "author" | "authors" | "narrator" | "narrators") {
            continue;
        }
        let parent = reader.parent(&header).await?;
        let pair = reader.children(&parent).await?;
        let [first, cell] = pair.as_slice() else {
            continue;
        };
        if *first != header || reader.role(cell).await? != 56 {
            continue;
        }
        let mut values = names(reader, cell, &[88]).await?;
        if values.is_empty() {
            values = names(reader, cell, &[116]).await?;
        }
        for v in values {
            audio |= key == "format" && v.trim().eq_ignore_ascii_case("audiobook");
            assign(&mut details, &key, &v);
        }
    }
    Ok(audio.then_some(details))
}

fn assign(details: &mut BookDetails, key: &str, value: &str) {
    let value = value.trim();
    if value.is_empty() || value.len() > 240 || value.chars().any(char::is_control) {
        return;
    }
    match key.trim().to_ascii_lowercase().as_str() {
        "author" | "authors" | "written by" => credit(&mut details.authors, value),
        "narrator" | "narrators" | "narrated by" | "read by" => credit(&mut details.narrators, value),
        "edition" => details.edition = Some(value.into()),
        "duration" | "length" | "audiobook length" => {
            let exact = value.strip_suffix(" (approx.)");
            if let Some(seconds) = duration(exact.unwrap_or(value)) {
                details.seconds = Some(seconds);
                details.approximate = exact.is_some();
            }
        }
        _ => {}
    }
}

fn credit(credits: &mut Vec<String>, s: &str) {
    for name in s.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if credits.len() < 32 && !credits.iter().any(|n| n == name) {
            credits.push(name.to_owned());
        }
    }
}

fn duration(s: &str) -> Option<u32> {
    let parts = s.split(':').map(str::parse::<u32>).collect::<Result<Vec<_>, _>>();
    let sec = match parts.as_deref() {
        Ok([h, m, s]) if *m < 60 && *s < 60 => h.checked_mul(3600)?.checked_add(m * 60 + s)?,
        Ok([m, s]) if *s < 60 => m.checked_mul(60)?.checked_add(*s)?,
        _ => units(s)?,
    };
    (sec > 0 && sec <= 864_000).then_some(sec)
}

fn units(s: &str) -> Option<u32> {
    let mut total = 0u32;
    let mut seen = false;
    let mut digits = String::new();
    let mut unit = String::new();
    for c in s.to_ascii_lowercase().chars().chain(['0']) {
        if c.is_ascii_digit() {
            if !unit.is_empty() {
                let scale = match unit.as_str() {
                    "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
                    "m" | "min" | "mins" | "minute" | "minutes" => 60,
                    "s" | "sec" | "seconds" => 1,
                    _ => return None,
                };
                total = total.checked_add(digits.parse::<u32>().ok()?.checked_mul(scale)?)?;
                seen = true;
                digits.clear();
                unit.clear();
            }
            digits.push(c);
        } else if c.is_ascii_alphabetic() {
            unit.push(c);
        } else if !c.is_whitespace() && c != ',' {
            return None;
        }
    }
    (seen && digits == "0").then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_with_one_decorated_corner_is_kept_and_a_covered_one_is_not() {
        let places = |own: [bool; 5]| own.map(|alone| (alone, if alone { 27 } else { 85 }));
        assert!(mostly_uncovered(&places([true; 5])));
        assert!(mostly_uncovered(&places([false, true, true, true, true])), "one decorated corner");
        assert!(!mostly_uncovered(&places([false, false, true, true, true])), "two corners covered");
        assert!(!mostly_uncovered(&places([true, true, true, true, false])), "the middle covered");
        assert!(!mostly_uncovered(&places([true; 5])[..4]), "a corner that could not be looked at");
    }

    #[test]
    fn a_heading_names_a_title_whatever_spacing_or_apostrophes_the_page_uses() {
        assert!(names_title("Don’t\u{a0}Let Him  In ", "Don't Let Him In"));
        assert!(names_title("TIME CAT", "Time Cat"));
        assert!(!names_title("Time Cat Returns", "Time Cat"));
        assert!(!names_title("Reviews", "Time Cat"));
        assert!(!names_title("…", "—"), "a title with no letters names nothing");
    }

    #[test]
    fn a_logo_is_known_by_its_librarys_name_whatever_marks_surround_it() {
        assert!(names_logo("Logo for “North County Library”", "North County Library"));
        assert!(names_logo("logo for 'north county library'", "North County Library"));
        assert!(names_logo("North County Library logo", "North  County Library"));
        assert!(!names_logo("Logo for “South County Library”", "North County Library"));
        assert!(!names_logo("North County Library card artwork", "North County Library"));
        assert!(!names_logo("Logo for", ""));
    }

    #[test]
    fn a_description_is_its_paragraphs_with_a_blank_line_between() {
        let said = ["  A cat\n can talk. ", "•", "", "•Nine lives", "• Fast", "He travels in time."].map(String::from);
        assert_eq!(tidy(said.into_iter()).as_deref(), Some("A cat can talk.\n\n• Nine lives\n\n• Fast\n\nHe travels in time."));
        assert_eq!(tidy(["•".to_owned()].into_iter()), None);
        let long = "word ".repeat(700);
        let kept = tidy([long.clone(), long].into_iter()).unwrap();
        assert!(kept.chars().count() <= LONGEST_DESCRIPTION && !kept.contains("\n\n"), "a description past the limit is cut at a paragraph");
    }
}
