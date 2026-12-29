//! Read the visible card scope and pair each due link with its own row's recording.
use super::{
    Desk, details,
    reader::{Obj, Reader, Target},
};
use crate::{
    browser::{catalog::CardScope, cdp::invalid},
    store::{AudioLoan, CatalogRoutes},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Duration,
};
use tokio::time::{sleep, timeout};

const LINK: u32 = 88;
const HEADING: u32 = 83;
// Buttons, headings, labels, text, paragraphs, links, images and static text. Never read field values.
const LABELS: &[u32] = &[43, 83, 29, 61, 73, LINK, 27, 116];
const LIMIT: i32 = 384;

type Counts = BTreeMap<String, usize>;

#[derive(serde::Serialize)]
#[serde(untagged)]
enum Inventory {
    Cards(CardScope),
    Loans(Vec<AudioLoan>),
}

async fn observe<T>(cards: bool, mut attempt: impl AsyncFnMut() -> io::Result<T>) -> Option<T> {
    // A picker opened before the counts arrive keeps its incomplete labels until reopened.
    // Leave room for artwork and the final address check inside the 32-second view request.
    let budget = Duration::from_secs(if cards { 16 } else { 6 });
    timeout(budget, async {
        loop {
            if let Ok(observed) = attempt().await {
                return observed;
            }
            sleep(Duration::from_millis(350)).await;
        }
    })
    .await
    .ok()
}

pub(super) async fn read(desk: &Desk, origin: &str, routes: &CatalogRoutes, count: Option<usize>, libraries: &Counts) -> io::Result<Value> {
    let address = format!("{origin}{}", if count.is_some() { &routes.loans } else { &routes.cards });
    let result = observe(count.is_none(), async || attempt(desk, &address, routes, count, libraries).await).await;
    let Some((start, mut observed)) = result else {
        let current = desk.reader.target().await?;
        return if current.page.is_some() && current.address.split('#').next() == Some(&address) {
            Ok(json!({"ok":true,"unrecognized":true}))
        } else {
            Err(invalid())
        };
    };
    // Reading decoration has its own budget. A slow or missing cover cannot invalidate the inventory.
    let _ = timeout(Duration::from_secs(3), artwork(desk, &start, &mut observed)).await;
    let end = desk.reader.target().await?;
    if start.page != end.page || start.address != end.address {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"observation":observed}))
}

async fn attempt(desk: &Desk, address: &str, routes: &CatalogRoutes, count: Option<usize>, libraries: &Counts) -> io::Result<(Target, Inventory)> {
    let reader = &desk.reader;
    let start = reader.target().await?;
    if start.address.split('#').next() != Some(address) {
        return Err(invalid());
    }
    let page = start.page.as_ref().ok_or_else(invalid)?;
    let observed = match count {
        None => {
            let labels = names(reader, page, LABELS).await?;
            let scope = match card(&labels) {
                Ok(one) => one,
                Err(_) => match super::scopes::cards(reader, page, &labels).await {
                    Ok(every) => every,
                    Err(_) => super::switcher::cards(desk, page, &labels).await?,
                },
            };
            Inventory::Cards(scope)
        }
        Some(total) => Inventory::Loans(loans(reader, page, (&super::origin(address), routes), total, libraries).await?),
    };
    Ok((start, observed))
}

async fn artwork(desk: &Desk, start: &Target, observed: &mut Inventory) -> io::Result<()> {
    let reader = &desk.reader;
    let page = start.page.as_ref().ok_or_else(invalid)?;
    match observed {
        Inventory::Loans(books) => {
            sleep(Duration::from_millis(800)).await;
            for book in books {
                let title = book.title.rsplit_once(", by ").map_or(book.title.as_str(), |(t, _)| t);
                book.cover = details::cover(reader, &desk.screen, page, title, start.area).await.ok().flatten();
            }
        }
        Inventory::Cards(scope) => {
            sleep(Duration::from_millis(450)).await;
            scope.colors = super::card_colors::read(desk, page, &scope.library, start.area).await.unwrap_or_default();
            scope.art = details::badge(reader, &desk.screen, page, &scope.library, start.area).await.ok().flatten();
            for lib in &mut scope.libraries {
                lib.colors = super::card_colors::read(desk, page, &lib.name, start.area).await.unwrap_or_default();
                lib.art = details::badge(reader, &desk.screen, page, &lib.name, start.area).await.ok().flatten();
            }
        }
    }
    Ok(())
}

pub(super) async fn nodes(reader: &Reader, parent: &Obj, roles: &[u32]) -> io::Result<Vec<Obj>> {
    let found = reader.matching(parent, &[], roles, LIMIT + 1).await?;
    if found.len() > LIMIT as usize {
        return Err(invalid());
    }
    Ok(found)
}

pub(super) async fn names(reader: &Reader, page: &Obj, roles: &[u32]) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for node in nodes(reader, page, roles).await? {
        names.push(reader.name(&node).await?);
    }
    Ok(names)
}

fn card(labels: &[String]) -> io::Result<CardScope> {
    let single = "you have one card at this library, and no cards at other libraries";
    if !labels.iter().any(|name| name.trim().trim_end_matches('.').eq_ignore_ascii_case(single)) {
        return Err(invalid());
    }
    let mut libraries = BTreeSet::new();
    let mut counts = BTreeSet::new();
    for label in labels {
        if let Some((_, library)) = label.trim().strip_prefix("Library Card:").and_then(|name| name.rsplit_once(" at ")) {
            let library = library.trim();
            if !library.is_empty() && library.len() <= 180 && !library.chars().any(char::is_control) {
                libraries.insert(library);
            }
        }
        let words: Vec<_> = label.split(|c: char| !c.is_ascii_alphanumeric()).filter(|s| !s.is_empty()).collect();
        for parts in words.windows(4) {
            if let [used, "of", limit, unit] = parts
                && unit.eq_ignore_ascii_case("loans")
                && let (Ok(used), Ok(limit)) = (used.parse::<usize>(), limit.parse::<usize>())
                && used <= limit
                && used <= 128
            {
                counts.insert(used);
            }
        }
    }
    if libraries.len() != 1 || counts.len() != 1 {
        return Err(invalid());
    }
    Ok(CardScope {
        library: libraries.pop_first().ok_or_else(invalid)?.into(),
        total: counts.pop_first().ok_or_else(invalid)?,
        art: None,
        colors: vec![],
        libraries: Vec::new(),
    })
}

async fn uri(reader: &Reader, node: &Obj) -> io::Result<String> {
    reader.ask(node, "org.a11y.atspi.Hyperlink", "GetURI", &(0i32,)).await
}

fn item_path<'a>(address: &'a str, origin: &str) -> Option<&'a str> {
    address.strip_prefix(origin)?.strip_prefix('/').map(|p| p.split(['?', '#']).next().unwrap_or_default())
}

fn numeric(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_digit())
}

async fn journey(reader: &Reader, due: &Obj, prefix: &str) -> io::Result<String> {
    let mut ids = Vec::new();
    for node in nodes(reader, &reader.parent(due).await?, &[LINK]).await? {
        let target = uri(reader, &node).await?;
        if let Some(id) = target.strip_prefix(prefix).filter(|id| numeric(id)) {
            ids.push(id.to_owned());
        }
    }
    if ids.len() != 1 {
        return Err(invalid());
    }
    ids.pop().ok_or_else(invalid)
}

fn format_label(name: &str) -> Option<(bool, String)> {
    let name = name.trim().trim_end_matches('.');
    if name.len() > 1024 || name.is_empty() || name.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return None;
    }
    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let wrapped = name.strip_suffix(')').and_then(|s| s.rsplit_once('('));
    let suffix = wrapped.or_else(|| name.rsplit_once([',', '·', '|', '—', '\n']));
    if let Some((title, label)) = suffix
        && let Some(audio) = medium(label)
        && !title.trim().is_empty()
    {
        return Some((audio, clean(title)));
    }
    if let Some((label, title)) = name.split_once([':', ',', '·', '|', '—', '\n'])
        && let Some(audio) = medium(label)
        && !title.trim().is_empty()
    {
        return Some((audio, clean(title)));
    }
    None
}

fn medium(label: &str) -> Option<bool> {
    match label.trim().to_ascii_lowercase().as_str() {
        "audiobook" => Some(true),
        "book" | "ebook" => Some(false),
        _ => None,
    }
}

struct Row {
    checkout: String,
    recording: String,
    due: String,
    library: String,
}

async fn loans(reader: &Reader, page: &Obj, site: (&str, &CatalogRoutes), total: usize, libraries: &Counts) -> io::Result<Vec<AudioLoan>> {
    let (origin, paths) = site;
    let heading = names(reader, page, &[HEADING])
        .await?
        .into_iter()
        .any(|s| s.split(|c: char| !c.is_alphanumeric()).next().is_some_and(|w| w.eq_ignore_ascii_case("loans")));
    if !heading {
        return Err(invalid());
    }
    let prefix = format!("{}/", paths.loans.trim_start_matches('/'));
    let journey_prefix = format!("{origin}{}", paths.journey_path);
    let shelf = prefix.split('/').next().ok_or_else(invalid)?;
    let mut titles = BTreeMap::new();
    let mut rows = Vec::new();
    for node in nodes(reader, page, &[LINK]).await? {
        let address = uri(reader, &node).await?;
        let Some(path) = item_path(&address, origin) else {
            continue;
        };
        if let Some(checkout) = path.strip_prefix(&prefix).and_then(|s| s.strip_suffix("/return")) {
            let due = reader.name(&node).await?;
            if !valid_row(checkout, &due) {
                return Err(invalid());
            }
            let library = super::scopes::row(reader, &node, libraries).await?;
            rows.push(Row { library, checkout: checkout.into(), recording: journey(reader, &node, &journey_prefix).await?, due });
        } else if let [section, _, _, id] = path.split('/').collect::<Vec<_>>().as_slice()
            && *section == shelf
            && numeric(id)
            && let Some(item) = format_label(&reader.name(&node).await?)
        {
            let path = path.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b)).then(|| format!("/{path}"));
            let (audio, title) = item;
            let entry = titles.entry((*id).to_owned()).or_insert((audio, title.clone(), path));
            if entry.0 != audio || entry.1 != title {
                return Err(invalid());
            }
        }
    }
    if total == 0 && !names(reader, page, LABELS).await?.iter().any(|s| empty_label(s)) {
        return Err(invalid());
    }
    if paths.checkout_includes_recording && !libraries.is_empty() && rows.iter().all(|r| r.library.is_empty()) {
        let checkouts: Vec<_> = rows.iter().map(|r| (r.checkout.as_str(), r.recording.as_str())).collect();
        let lenders = super::holders::libraries(&checkouts, libraries)?;
        for (row, library) in rows.iter_mut().zip(lenders) {
            row.library = library;
        }
    } else if !named(&rows, libraries) {
        return Err(invalid());
    }
    reconcile(total, rows, titles)
}

/// Whether the libraries the rows name account for each library's count.
fn named(rows: &[Row], libraries: &Counts) -> bool {
    let mut counts = Counts::new();
    for r in rows {
        *counts.entry(r.library.clone()).or_default() += 1;
    }
    libraries.iter().all(|(l, c)| counts.get(l).copied().unwrap_or(0) == *c)
}

fn valid_row(checkout: &str, due: &str) -> bool {
    !checkout.is_empty()
        && checkout.len() <= 128
        && checkout.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        && due.split_whitespace().next().is_some_and(|s| s.eq_ignore_ascii_case("due"))
        && due.len() <= 160
        && !due.chars().any(char::is_control)
}

fn empty_label(s: &str) -> bool {
    matches!(
        s.trim().trim_end_matches('.').to_ascii_lowercase().as_str(),
        "no loans" | "you have no loans" | "you have no loans on this shelf" | "you have nothing on loan"
    )
}

fn reconcile(total: usize, rows: Vec<Row>, titles: BTreeMap<String, (bool, String, Option<String>)>) -> io::Result<Vec<AudioLoan>> {
    let recordings: BTreeSet<_> = rows.iter().map(|r| &r.recording).collect();
    if rows.len() != total || titles.len() != recordings.len() {
        return Err(invalid());
    }
    let mut checkouts = BTreeSet::new();
    let mut books = Vec::new();
    for Row { checkout, recording, due, library } in rows {
        if !checkouts.insert(checkout.clone()) {
            return Err(invalid());
        }
        let (audio, title, detail_path) = titles.get(&recording).cloned().ok_or_else(invalid)?;
        if audio {
            books.push(AudioLoan { checkout, recording, title, due, library, cover: None, detail_path });
        }
    }
    Ok(books)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn cards_can_need_another_look_after_the_loan_counts_arrive() {
        let start = Instant::now();
        let counts = observe(true, async || {
            // The picker shows only the number of cards until reopened after the data arrives.
            let ready = start.elapsed() >= Duration::from_millis(7400);
            sleep(Duration::from_millis(700)).await;
            ready.then_some([2, 5]).ok_or_else(invalid)
        })
        .await;
        assert_eq!(counts, Some([2, 5]));
    }
}
