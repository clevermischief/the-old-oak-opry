//! The end of an audiobook. A library's own player may go on to something else after the last
//! minute of a book. Opry ends the stream there and sets the book back to its beginning. Albums and
//! playlists are the service's own order and play on as they are.
use super::seeking::{clock, same_chapter_label};
use crate::store::ChapterEntry;
use serde_json::Value;
use std::time::{Duration, Instant};

/// A player that stands still with this much left has reached the end: its clock is in whole seconds.
const AT_END: u64 = 2;
/// Once this close, a player that shows something else or is back at the start has gone past the end.
const NEAR_END: u64 = 5;
/// A player that says it plays on with nothing left is given this long to stop by itself.
const STILL_FOR: Duration = Duration::from_secs(3);

/// Where a book is in its own time, and how much of it is left. A clock that counts one chapter
/// only tells the end of the book in its last chapter.
fn place(report: &Value, last: Option<&str>) -> Option<(u64, u64)> {
    if let Some((at, total)) = clock(report) {
        return Some((at.into(), u64::from(total - at)));
    }
    if !report["chapter"].as_str().is_some_and(|shown| last.is_some_and(|label| same_chapter_label(shown, label))) {
        return None;
    }
    let at = report["timing"]["position_seconds"].as_u64()?;
    Some((at, report["timing"]["duration_seconds"].as_u64()?.checked_sub(at)?))
}

/// Reports whether a player stands at the end of its book.
pub(super) fn stands_at_end(report: &Value, last: Option<&str>) -> bool {
    report["matched"] == true && report["playing"] == false && place(report, last).is_some_and(|(at, left)| at > AT_END && left <= AT_END)
}

/// The label of a book's last chapter, when no other chapter has the same one.
pub(super) fn last_label(chapters: &[ChapterEntry]) -> Option<&str> {
    let (last, before) = chapters.split_last()?;
    before.iter().all(|chapter| !same_chapter_label(&chapter.label, &last.label)).then_some(last.label.as_str())
}

/// Follows one title's player, reading by reading, to notice the end of the book.
#[derive(Default)]
pub(super) struct Ending {
    token: Option<u64>,
    near: bool,
    still: Option<Instant>,
}

impl Ending {
    /// Takes the next reading. `None`, or a reading that is not this book's, is a player that shows something else.
    pub(super) fn over(&mut self, token: u64, report: Option<&Value>, last: Option<&str>, now: Instant) -> bool {
        if self.token != Some(token) {
            *self = Self { token: Some(token), ..Self::default() };
        }
        let Some(report) = report.filter(|report| report["matched"] == true) else { return self.near };
        let place = place(report, last);
        let was_near = std::mem::replace(&mut self.near, place.is_some_and(|(_, left)| left <= NEAR_END));
        if report["playing"] == true {
            if place.is_none_or(|(_, left)| left > 0) {
                self.still = None;
                return false;
            }
            return now.saturating_duration_since(*self.still.get_or_insert(now)) >= STILL_FOR;
        }
        self.still = None;
        stands_at_end(report, last) || (was_near && place.is_none_or(|(at, _)| at <= AT_END))
    }
}

#[cfg(unix)]
pub(super) use rewind::rewind;

#[cfg(unix)]
mod rewind {
    use super::super::{BookCommand, Gesture, SeekTarget, forward, link, playback::transport, seeking};
    use crate::integrations::SavedBooks;
    use serde_json::json;
    use std::time::Duration;

    /// Sets a book nobody hears back to its beginning and leaves it paused there. `first` is the
    /// label of its first chapter, for a player that moves by the chapter. Whatever the tab plays is
    /// paused first. If the player has left the book, its page is opened again.
    pub(in crate::browser) async fn rewind(socket: &str, address: &str, title: &str, first: Option<&str>) -> bool {
        let _ = link::request(socket, &json!({"media":"pause"})).await;
        let addresses = vec![address.to_owned()];
        let mut opened = false;
        for _ in 0..24 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let look = Gesture::InspectBook { addresses: addresses.clone(), title: title.into() };
            let Ok(state) = forward(socket, &look).await else { continue };
            if state["matched"] != true {
                opened = opened || forward(socket, &Gesture::CatalogOpen { address: address.into() }).await.is_ok();
            } else if state["playing"] == true {
                let _ = transport(socket, address, title, BookCommand::Pause).await;
            } else if SavedBooks::for_address(address).is_none() {
                return seeking::send(socket, &addresses, title, SeekTarget::Book(0)).await.is_ok();
            } else {
                let Some(label) = first else { return false };
                let choose = Gesture::ChooseChapter { address: address.into(), title: title.into(), number: 1, label: label.into() };
                return forward(socket, &choose).await.is_ok_and(|reply| reply["confirmed"] == true);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn book(at: u64, playing: bool) -> Value {
        json!({"matched":true,"playing":playing,"chapter":"Finale","timing":{"scope":"book","position_seconds":at,"duration_seconds":300}})
    }
    fn chapter(label: &str, at: u64, playing: bool) -> Value {
        json!({"matched":true,"playing":playing,"chapter":label,"timing":{"scope":"media","position_seconds":at,"duration_seconds":60}})
    }

    #[test]
    fn a_book_ends_when_its_player_stops_with_nothing_left() {
        let (mut ending, now) = (Ending::default(), Instant::now());
        assert!(!ending.over(1, Some(&book(290, true)), None, now));
        assert!(!ending.over(1, Some(&book(299, true)), None, now), "the last second is still to be heard");
        assert!(ending.over(1, Some(&book(299, false)), None, now));
    }

    #[test]
    fn a_player_that_goes_on_from_the_end_has_ended_the_book() {
        let now = Instant::now();
        for next in [None, Some(json!({"matched":false})), Some(book(0, false))] {
            let mut ending = Ending::default();
            assert!(!ending.over(1, Some(&book(297, true)), None, now));
            assert!(ending.over(1, next.as_ref(), None, now), "{next:?}");
        }
    }

    #[test]
    fn a_pause_a_lost_page_or_a_jump_elsewhere_in_the_book_is_not_its_end() {
        let (mut ending, now) = (Ending::default(), Instant::now());
        assert!(!ending.over(1, Some(&book(200, false)), None, now));
        assert!(!ending.over(1, None, None, now));
        assert!(!ending.over(1, Some(&book(0, false)), None, now));
        assert!(!ending.over(1, Some(&book(297, true)), None, now));
        assert!(!ending.over(1, Some(&book(267, false)), None, now), "someone jumped back and paused");
        assert!(!ending.over(1, None, None, now));
        assert!(!ending.over(1, Some(&book(297, true)), None, now));
        assert!(!ending.over(2, None, None, now), "another title's player");
    }

    #[test]
    fn a_player_that_never_stops_at_the_end_is_given_a_moment() {
        let (mut ending, now) = (Ending::default(), Instant::now());
        assert!(!ending.over(1, Some(&book(300, true)), None, now));
        assert!(!ending.over(1, Some(&book(300, true)), None, now + Duration::from_secs(1)));
        assert!(ending.over(1, Some(&book(300, true)), None, now + STILL_FOR));
    }

    #[test]
    fn a_clock_of_one_chapter_ends_the_book_only_in_the_last_chapter() {
        let (mut ending, now) = (Ending::default(), Instant::now());
        assert!(!ending.over(1, Some(&chapter("One", 60, false)), Some("Two"), now));
        assert!(!ending.over(1, Some(&chapter("Two", 60, false)), None, now), "the last chapter is not known");
        assert!(ending.over(1, Some(&chapter("Two", 60, false)), Some("Two"), now));
        let list = |labels: &[&str]| -> Vec<_> {
            labels.iter().map(|label| ChapterEntry { label: (*label).into(), duration_seconds: None, finished: false }).collect()
        };
        assert_eq!(last_label(&list(&["One", "Two"])), Some("Two"));
        assert_eq!(last_label(&list(&["Track", "Two", "Track"])), None, "the same label twice");
    }
}
