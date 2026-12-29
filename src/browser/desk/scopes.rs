//! A multi-library snapshot requires independently counted cards and attributable checkout rows.
use super::{
    catalog::{names, nodes},
    reader::{Obj, Reader},
};
use crate::{
    browser::{CardScope, cdp::invalid},
    store::CatalogLibrary,
};
use std::{collections::BTreeMap, io};

pub(super) fn number(s: &str) -> Option<usize> {
    match s {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        _ => s.parse().ok(),
    }
}

fn totals(label: &str) -> Option<(usize, usize)> {
    let label = label.trim().trim_end_matches('.').to_lowercase();
    let words: Vec<_> = label.split_whitespace().collect();
    match words.as_slice() {
        ["you", "have", cards, "cards", "at", libs, "libraries"] => Some((number(cards)?, number(libs)?)),
        _ => None,
    }
}

fn allowance(labels: &[String]) -> Option<usize> {
    let mut counts = labels.iter().filter_map(|s| {
        let words: Vec<_> = s.split_whitespace().collect();
        let [n, "of", limit, "loans"] = words.as_slice() else {
            return None;
        };
        let n = n.parse::<usize>().ok()?;
        (n <= 128 && n <= limit.parse().ok()?).then_some(n)
    });
    let n = counts.next()?;
    counts.all(|c| c == n).then_some(n)
}

pub(super) async fn cards(reader: &Reader, page: &Obj, labels: &[String]) -> io::Result<CardScope> {
    let (expected, distinct) = labels.iter().find_map(|l| totals(l)).ok_or_else(invalid)?;
    if !(2..=32).contains(&expected) {
        return Err(invalid());
    }
    let mut counts = BTreeMap::new();
    let mut cards = 0;
    for node in nodes(reader, page, &[43]).await? {
        let label = reader.name(&node).await?;
        let Some((_, lib)) = label.strip_prefix("Library Card:").and_then(|l| l.rsplit_once(" at ")) else {
            continue;
        };
        if lib.is_empty() || lib.len() > 180 || lib.chars().any(char::is_control) {
            return Err(invalid());
        }
        let group = reader.parent(&node).await?;
        let group_labels = names(reader, &group, &[43, 116]).await?;
        if group_labels.iter().filter(|l| l.starts_with("Library Card:")).collect::<std::collections::BTreeSet<_>>().len() != 1 {
            return Err(invalid());
        }
        let count = allowance(&group_labels).ok_or_else(invalid)?;
        *counts.entry(lib.to_owned()).or_insert(0usize) += count;
        cards += 1;
    }
    let total = counts.values().sum();
    if cards != expected || counts.len() != distinct || total > 128 {
        return Err(invalid());
    }
    Ok(CardScope {
        colors: vec![],
        library: String::new(),
        total,
        art: None,
        libraries: counts.into_iter().map(|(name, total)| CatalogLibrary { colors: vec![], name, total, art: None }).collect(),
    })
}

/// The library a checkout row names, or an empty name when it names none.
pub(super) async fn row(reader: &Reader, node: &Obj, counts: &BTreeMap<String, usize>) -> io::Result<String> {
    if counts.is_empty() {
        return Ok(String::new());
    }
    let parent = reader.parent(node).await?;
    let mut labels = names(reader, &parent, &[29, 116, 27]).await?;
    labels.push(reader.name(&parent).await?);
    let mut matches = counts.keys().filter(|lib| labels.iter().any(|s| s == *lib || s.strip_prefix("Library: ") == Some(lib.as_str())));
    let found = matches.next().cloned().unwrap_or_default();
    if matches.next().is_some() {
        return Err(invalid());
    }
    Ok(found)
}
