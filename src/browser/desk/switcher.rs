//! A Cards page that shows one library at a time lists them all, with their loans, in its library switcher.
use super::{
    Desk,
    catalog::nodes,
    reader::{Obj, Reader},
    scopes::number,
};
use crate::{
    browser::{CardScope, cdp::invalid},
    store::CatalogLibrary,
};
use std::{collections::BTreeMap, io, time::Duration};
use tokio::time::{sleep, timeout};

const BUTTON: u32 = 43;
const HEADING: u32 = 83;
const IMAGE: u32 = 27;
const LIST_ITEM: u32 = 32;

/// How many cards the household has, from "You have one card at this library, and two cards at other libraries."
fn held(label: &str) -> Option<usize> {
    let label = label.trim().trim_end_matches('.').to_lowercase();
    let words: Vec<_> = label.split_whitespace().collect();
    match words.as_slice() {
        ["you", "have", here, "card" | "cards", "at", "this", "library,", "and", others, "card" | "cards", "at", "other", "libraries"] => {
            Some(number(here)? + number(others)?)
        }
        _ => None,
    }
}

/// A library, its cards and its loans, from "North County 1 card, 5 of 15 loans."
fn entry(label: &str) -> Option<(String, usize, usize)> {
    let words: Vec<_> = label.trim().trim_end_matches('.').split_whitespace().collect();
    let [name @ .., cards, "card," | "cards,", loans, "of", limit, "loan" | "loans"] = words.as_slice() else {
        return None;
    };
    let (name, loans) = (name.join(" "), loans.parse::<usize>().ok()?);
    let sound = !name.is_empty() && name.len() <= 180 && !name.chars().any(char::is_control) && loans <= 128 && loans <= limit.parse().ok()?;
    sound.then_some((name, number(cards)?, loans))
}

async fn listed(reader: &Reader, page: &Obj) -> io::Result<bool> {
    for heading in nodes(reader, page, &[HEADING]).await? {
        if reader.name(&heading).await?.trim().eq_ignore_ascii_case("Choose Library Card") {
            return Ok(true);
        }
    }
    Ok(false)
}

const SETTLE: Duration = Duration::from_millis(1800);

async fn dismiss(visible: impl AsyncFn() -> io::Result<bool>, escape: impl Fn() -> io::Result<()>) -> io::Result<()> {
    // The chooser can expose all its rows while its opening animation still ignores Escape.
    timeout(SETTLE, async {
        while visible().await? {
            escape()?;
            sleep(Duration::from_millis(300)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| invalid())?
}

async fn close(desk: &Desk, page: &Obj) -> io::Result<()> {
    dismiss(
        async || {
            if desk.reader.target().await?.page.as_ref() != Some(page) {
                return Err(invalid());
            }
            listed(&desk.reader, page).await
        },
        || desk.screen.key("Escape"),
    )
    .await
}

async fn open(desk: &Desk, page: &Obj) -> io::Result<()> {
    let view = desk.reader.target().await?;
    if view.page.as_ref() != Some(page) {
        return Err(invalid());
    }
    for image in nodes(&desk.reader, page, &[IMAGE]).await? {
        if !desk.reader.name(&image).await?.trim().trim_end_matches('.').eq_ignore_ascii_case("Choose another library") {
            continue;
        }
        let button = desk.reader.parent(&image).await?;
        let area = desk.reader.area(&button).await?;
        let (x, y) = area.centre();
        let shown = (view.area.x..view.area.x + view.area.w).contains(&x) && (view.area.y..view.area.y + view.area.h).contains(&y);
        if desk.reader.role(&button).await? != BUTTON || area.w <= 0 || area.h <= 0 || !shown {
            return Err(invalid());
        }
        desk.screen.click((x, y))?;
        return timeout(SETTLE, async {
            loop {
                sleep(Duration::from_millis(150)).await;
                if listed(&desk.reader, page).await? {
                    return Ok(());
                }
            }
        })
        .await
        .map_err(|_| invalid())?;
    }
    Err(invalid())
}

async fn entries(reader: &Reader, page: &Obj) -> io::Result<Vec<(String, usize, usize)>> {
    let mut found = Vec::new();
    for button in nodes(reader, page, &[BUTTON]).await? {
        if reader.role(&reader.parent(&button).await?).await? == LIST_ITEM {
            found.push(entry(&reader.name(&button).await?).ok_or_else(invalid)?);
        }
    }
    Ok(found)
}

fn scope(expected: usize, found: Vec<(String, usize, usize)>) -> io::Result<CardScope> {
    let cards: usize = found.iter().map(|(_, cards, _)| cards).sum();
    let count = found.len();
    let libraries: BTreeMap<_, _> = found.into_iter().map(|(name, _, loans)| (name, loans)).collect();
    let total = libraries.values().sum();
    if cards != expected || !(2..=32).contains(&count) || libraries.len() != count || total > 128 {
        return Err(invalid());
    }
    Ok(CardScope {
        colors: vec![],
        library: String::new(),
        total,
        art: None,
        libraries: libraries.into_iter().map(|(name, total)| CatalogLibrary { colors: vec![], name, total, art: None }).collect(),
    })
}

/// Open the switcher, read it and close it again. No library is chosen.
pub(super) async fn cards(desk: &Desk, page: &Obj, labels: &[String]) -> io::Result<CardScope> {
    let reader = &desk.reader;
    if listed(reader, page).await? {
        // Left open by a read that ran out of time. The page behind it is read on the next try.
        close(desk, page).await?;
        return Err(invalid());
    }
    let expected = labels.iter().find_map(|label| held(label)).ok_or_else(invalid)?;
    open(desk, page).await?;
    let found = entries(reader, page).await;
    close(desk, page).await?;
    scope(expected, found?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn a_switcher_can_show_its_counts_before_it_accepts_escape() {
        let opened = Instant::now();
        let showing = Cell::new(true);
        let result = dismiss(
            async || {
                sleep(Duration::from_millis(80)).await;
                Ok(showing.get())
            },
            || {
                assert!(showing.get());
                if opened.elapsed() >= Duration::from_millis(550) {
                    showing.set(false);
                }
                Ok(())
            },
        )
        .await;
        assert!(result.is_ok() && !showing.get());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_switcher_stops_even_when_reading_the_heading_is_slow() {
        let started = Instant::now();
        let visible = async || {
            sleep(Duration::from_millis(700)).await;
            Ok(true)
        };
        assert!(dismiss(visible, || Ok(())).await.is_err());
        assert_eq!(started.elapsed(), SETTLE);
    }

    #[test]
    fn the_cards_held_are_counted_across_this_library_and_the_others() {
        assert_eq!(held("You have one card at this library, and one card at other libraries."), Some(2));
        assert_eq!(held("You have two cards at this library, and 3 cards at other libraries."), Some(5));
        assert_eq!(held("You have one card at this library, and some cards at other libraries."), None);
        assert_eq!(held("You have two cards at this library."), None);
    }

    #[test]
    fn a_switcher_entry_gives_its_library_cards_and_loans() {
        assert_eq!(entry("North County 1 card, 5 of 15 loans."), Some(("North County".into(), 1, 5)));
        assert_eq!(entry("Card, County of 9 2 cards, 0 of 30 loans."), Some(("Card, County of 9".into(), 2, 0)));
        for wrong in ["1 card, 5 of 15 loans.", "North County 1 card, 16 of 15 loans.", "North County 1 card.", "Add Library"] {
            assert_eq!(entry(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_switcher_must_account_for_every_card() {
        let both = || vec![("South".to_owned(), 1, 1), ("North".to_owned(), 1, 5)];
        let read = scope(2, both()).unwrap();
        assert_eq!((read.total, read.library.as_str(), read.libraries.len()), (6, "", 2));
        assert!(scope(3, both()).is_err());
        assert!(scope(2, vec![("South".to_owned(), 1, 1), ("South".to_owned(), 1, 5)]).is_err(), "one name cannot stand for two libraries");
    }
}
