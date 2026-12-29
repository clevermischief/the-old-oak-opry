//! Which library lent each checkout, when the rows do not say: a checkout's reference begins with
//! its card, and each library's loans are counted. A library is named only when the counts leave one answer.
use crate::browser::cdp::invalid;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

const MOST: usize = 8;

fn card<'a>(checkout: &'a str, recording: &str) -> Option<&'a str> {
    checkout.strip_suffix(recording)?.strip_suffix('-').filter(|card| !card.is_empty())
}

/// Try every way the cards can make up the libraries' counts, keeping the libraries each card can belong to.
fn place(cards: &[usize], left: &mut [usize], chosen: &mut Vec<usize>, seen: &mut [BTreeSet<usize>]) {
    let Some(count) = cards.get(chosen.len()) else {
        if left.iter().all(|n| *n == 0) {
            for (seen, library) in seen.iter_mut().zip(chosen.iter()) {
                seen.insert(*library);
            }
        }
        return;
    };
    for library in 0..left.len() {
        if left[library] >= *count {
            left[library] -= count;
            chosen.push(library);
            place(cards, left, chosen, seen);
            chosen.pop();
            left[library] += count;
        }
    }
}

/// The library for each checkout, in order, empty where the counts allow more than one.
pub(super) fn libraries(rows: &[(&str, &str)], counts: &BTreeMap<String, usize>) -> io::Result<Vec<String>> {
    let cards: Vec<_> = rows.iter().map(|(checkout, recording)| card(checkout, recording).ok_or_else(invalid)).collect::<io::Result<_>>()?;
    let mut groups = BTreeMap::new();
    for card in &cards {
        *groups.entry(*card).or_insert(0usize) += 1;
    }
    let lenders: Vec<_> = counts.iter().filter(|(_, count)| **count > 0).collect();
    let mut left: Vec<_> = lenders.iter().map(|(_, count)| **count).collect();
    if left.iter().sum::<usize>() != rows.len() {
        return Err(invalid());
    }
    if groups.len() > MOST || lenders.len() > MOST {
        return Ok(vec![String::new(); rows.len()]);
    }
    let sizes: Vec<_> = groups.values().copied().collect();
    let mut seen = vec![BTreeSet::new(); sizes.len()];
    place(&sizes, &mut left, &mut Vec::new(), &mut seen);
    let mut names = BTreeMap::new();
    for (card, fits) in groups.keys().zip(&seen) {
        let name = match (fits.first(), fits.len()) {
            (None, _) => return Err(invalid()),
            (Some(only), 1) => lenders[*only].0.clone(),
            _ => String::new(),
        };
        names.insert(*card, name);
    }
    Ok(cards.iter().map(|card| names.get(card).cloned().unwrap_or_default()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lent(cards: &[&str], counts: &[(&str, usize)]) -> io::Result<Vec<String>> {
        let checkouts: Vec<_> = cards.iter().map(|card| format!("{card}-7")).collect();
        let rows: Vec<_> = checkouts.iter().map(|checkout| (checkout.as_str(), "7")).collect();
        libraries(&rows, &counts.iter().map(|(name, count)| ((*name).to_owned(), *count)).collect())
    }

    #[test]
    fn a_cards_loans_name_its_library_when_one_count_fits() {
        assert_eq!(lent(&["a", "b", "a"], &[("North", 1), ("South", 2)]).unwrap(), ["South", "North", "South"]);
        assert_eq!(lent(&["a", "b"], &[("North", 0), ("South", 2)]).unwrap(), ["South", "South"], "two cards at one library");
    }

    #[test]
    fn equal_counts_name_no_library() {
        assert_eq!(lent(&["a", "b"], &[("North", 1), ("South", 1)]).unwrap(), ["", ""]);
        assert_eq!(lent(&["a", "b", "c", "c"], &[("North", 2), ("South", 2)]).unwrap(), ["", "", "", ""], "two cards or one could make up either count");
    }

    #[test]
    fn counts_the_cards_cannot_make_up_are_refused() {
        assert!(lent(&["a", "a"], &[("North", 1), ("South", 1)]).is_err());
        assert!(lent(&["a"], &[("North", 1), ("South", 1)]).is_err());
        assert!(libraries(&[("a-8", "7")], &[("North".to_owned(), 1)].into()).is_err());
    }
}
