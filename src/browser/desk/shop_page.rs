//! Read an edition's own page in a shop: its credits, length, summary and cover.
use super::{
    Desk, at_rest,
    catalog::{names, nodes},
    details,
    reader::{Obj, Reader, Target},
};
use crate::{
    browser::cdp::invalid,
    integrations::SavedBooks,
    store::{BookDetails, CoverSource},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io};

/// The shop's own offers follow the book, and need not be read.
const WORDS: i32 = 900;

/// Whether two titles are one book's. A shelf can show the subtitle that a page or a player leaves out.
pub(super) fn same_title(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let (a, b) = (plain(a), plain(b));
    let begins =
        |long: &str, short: &str| !short.is_empty() && long.strip_prefix(short).is_some_and(|rest| rest.trim_start().starts_with([':', '(', '-', '–', '—']));
    a == b || begins(&a, &b) || begins(&b, &a)
}

fn labelled(lines: &[String], label: &str) -> Option<usize> {
    lines.iter().position(|line| line.trim().trim_end_matches(':').eq_ignore_ascii_case(label))
}

/// Read a credit only inside its own term and definitions. Recommended books below
/// the summary also have bylines, and a price can repeat a link from the header.
async fn people(reader: &Reader, doc: &Obj, label: &str) -> io::Result<Vec<String>> {
    for term in nodes(reader, doc, &[122]).await? {
        if !reader.name(&term).await?.trim().trim_end_matches(':').eq_ignore_ascii_case(label) {
            continue;
        }
        let group = reader.parent(&term).await?;
        if nodes(reader, &group, &[122]).await? != [term] {
            continue;
        }
        let mut linked = BTreeSet::new();
        for definition in nodes(reader, &group, &[123]).await? {
            linked.extend(names(reader, &definition, &[88]).await?.into_iter().map(|name| name.trim().to_owned()));
        }
        return Ok(credits(&names(reader, &group, &[116]).await?, label, &linked));
    }
    Ok(Vec::new())
}

/// The people named after a label. Every one of them is a link, and what follows them is not.
fn credits(lines: &[String], label: &str, linked: &BTreeSet<String>) -> Vec<String> {
    let Some(at) = labelled(lines, label) else { return Vec::new() };
    let parts = lines[at + 1..].iter().map(|line| line.trim().trim_matches(',').trim());
    let people = parts.filter(|part| !matches!(*part, "" | ":" | "&" | "and"));
    let mut found: Vec<String> = Vec::new();
    for person in people.take_while(|part| linked.contains(*part)).take(32) {
        if !found.iter().any(|known| known == person) {
            found.push(person.to_owned());
        }
    }
    found
}

fn length(lines: &[String], label: &str) -> Option<u32> {
    let said = lines[labelled(lines, label)? + 1..].iter().map(|line| line.trim()).find(|line| !matches!(*line, "" | ":"))?;
    super::saved_details::duration(&said.replace(" and ", " ").replace(',', ""))
}

/// The summary ends at the recording's copyright line.
fn summary(lines: &[String], label: &str) -> Option<String> {
    let rest = &lines[labelled(lines, label)? + 1..];
    let end = rest.iter().position(|line| line.trim_start().starts_with(['©', '℗']))?;
    details::tidy(rest[..end].iter().cloned())
}

/// The book's own cover. The covers of other books on the page are named the same way, each for its own book.
async fn cover(desk: &Desk, (start, doc): (&Target, &Obj), title: &str, (credit, end): (&str, &str)) -> io::Result<Option<String>> {
    for image in nodes(&desk.reader, doc, &[27]).await? {
        let name = desk.reader.name(&image).await?;
        if name.strip_prefix(title).is_some_and(|rest| rest.starts_with(credit) && rest.ends_with(end)) {
            return Ok(at_rest::picture(&desk.reader, &desk.screen, &image, (start.area, false)).await);
        }
    }
    Ok(None)
}

pub(super) async fn metadata(desk: &Desk, start: &Target, (title, item): (&str, &str), setup: &SavedBooks) -> io::Result<Value> {
    let reader = &desk.reader;
    let (labels, shop) = (setup.paged.as_ref().ok_or_else(invalid)?, setup.shop().ok_or_else(invalid)?);
    let doc = start.page.as_ref().ok_or_else(invalid)?;
    if setup.detail_item(&start.address) != Some(item) || !reader.own_tab().await? {
        return Err(invalid());
    }
    let heading = names(reader, doc, &[83]).await?.into_iter().find(|heading| same_title(title, heading)).ok_or_else(invalid)?;
    let mut lines = Vec::new();
    for node in reader.matching(doc, &[], &[116], WORDS).await? {
        lines.push(reader.name(&node).await?);
    }
    let lines = lines.split_off(lines.iter().position(|line| line.trim() == heading.trim()).ok_or_else(invalid)?);
    let ends = (labels.artwork.as_str(), shop.artwork_end.as_str());
    let cover = cover(desk, (start, doc), heading.trim(), ends).await?;
    let (seconds, description) = (length(&lines, &shop.length), summary(&lines, &labels.summary));
    let details = BookDetails {
        authors: people(reader, doc, &shop.authors).await?,
        narrators: people(reader, doc, &shop.narrators).await?,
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
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('|').map(str::to_owned).collect()
    }

    #[test]
    fn a_title_with_its_subtitle_is_the_same_book_and_a_longer_name_is_not() {
        assert!(same_title("Amber: A Tale of the River", "Amber"));
        assert!(same_title("amber", " Amber "));
        assert!(same_title("Amber", "Amber (Unabridged)"));
        assert!(!same_title("The Keeper's Secret", "The Keeper"));
        assert!(!same_title("The Keeper Returns", "The Keeper"));
        assert!(!same_title("Amber", ""));
    }

    #[test]
    fn a_page_gives_its_credits_length_and_summary() {
        let credited = "Amber|A Tale|By|Author One|,|Author Two|Narrated by|Reader One, |Reader Two|103 ratings|Reader One";
        let told = "Summary|A journey upriver.|With friends.|©2008 Author One|Release date|02-08-12|Length|8 hrs and 27 mins";
        let page = lines(&format!("{credited}|{told}"));
        let linked = ["Author One", "Author Two", "Reader One", "Reader Two"].map(str::to_owned).into();
        assert_eq!(credits(&page, "By", &linked), ["Author One", "Author Two"]);
        assert_eq!(credits(&page, "Narrated by", &linked), ["Reader One", "Reader Two"]);
        assert_eq!(length(&page, "Length"), Some(30_420));
        let text = summary(&page, "Summary").unwrap();
        assert!(text.contains("A journey upriver.") && text.contains("With friends.") && !text.contains('©'), "{text}");
        assert!(credits(&page, "Read by", &linked).is_empty() && summary(&lines("Summary|No end"), "Summary").is_none());
    }
}
