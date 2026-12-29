//! Resolve a chapter offset against the identified edition, then use its verified book seek.
use super::{Gesture, forward};
use crate::{
    store::Chapter,
    trunk::{Error, Trunk},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const RESTART_AFTER_SECONDS: u32 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SeekTarget {
    Relative(i32),
    Book(u32),
    Chapter { number: u32, seconds: u32 },
    PreviousChapter,
    NextChapter,
}

impl SeekTarget {
    pub(crate) fn track(file: &str) -> Option<Self> {
        fn seconds(s: &str) -> Option<u32> {
            if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse().ok()
        }
        let name = file.strip_suffix(".mp3")?;
        match name {
            "back-30" => return Some(Self::Relative(-30)),
            "forward-30" => return Some(Self::Relative(30)),
            "previous-chapter" => return Some(Self::PreviousChapter),
            "next-chapter" => return Some(Self::NextChapter),
            _ => {}
        }
        if let Some(s) = name.strip_prefix("seek-book-") {
            return Some(Self::Book(seconds(s)?));
        }
        let (number, offset) = name.strip_prefix("seek-chapter-")?.split_once('-')?;
        let number = seconds(number)?;
        (number > 0).then_some(Self::Chapter { number, seconds: seconds(offset)? })
    }
}

/// How long the whole book is, when the open player's clock is counting in book time.
pub(super) fn book_length(state: &Value) -> Option<u32> {
    (state["matched"] == true).then(|| clock(state)).flatten().map(|(_, total)| total).filter(|total| *total > 0)
}

pub(super) fn clock(state: &Value) -> Option<(u32, u32)> {
    let t = &state["timing"];
    if t["scope"] != "book" {
        return None;
    }
    let at = u32::try_from(t["position_seconds"].as_u64()?).ok()?;
    let total = u32::try_from(t["duration_seconds"].as_u64()?).ok()?;
    (at <= total).then_some((at, total))
}

fn duration(chapters: &[Chapter], index: usize, total: u32) -> Option<u32> {
    let end = chapters.get(index + 1).map_or(total, |next| next.start_seconds);
    let length = end.checked_sub(chapters.get(index)?.start_seconds)?;
    (length > 0 && end <= total).then_some(length)
}

/// The contents can use a nonbreaking space where the player shows an ordinary one.
/// Keep word boundaries and numbers significant when verifying a chapter.
pub(crate) fn same_chapter_label(a: &str, b: &str) -> bool {
    let mut words = b.split_whitespace();
    a.split_whitespace().all(|word| words.next().is_some_and(|other| word.eq_ignore_ascii_case(other))) && words.next().is_none()
}

fn chapter_index(chapters: &[Chapter], at: u32, visible_name: Option<&str>) -> Option<usize> {
    let index = chapters.partition_point(|c| c.start_seconds <= at).checked_sub(1)?;
    visible_name.is_none_or(|name| same_chapter_label(name, &chapters[index].label)).then_some(index)
}

fn previous_index(chapters: &[Chapter], current: usize, at: u32) -> Option<usize> {
    if at - chapters[current].start_seconds > RESTART_AFTER_SECONDS { Some(current) } else { current.checked_sub(1) }
}

/// A source file inside an audiobook can also have a media clock. Only treat it as a
/// standalone track when its seekable range covers the identified recording's full clock.
fn standalone_track(state: &Value, chapters: &[Chapter], total: u32) -> bool {
    let seek = &state["seek"];
    chapters.is_empty()
        && state["matched"] == true
        && state["chapter"].is_null()
        && state["contents_open"] == false
        && seek["scope"] == "media"
        && seek["first"] == 0
        && seek["last"].as_u64().is_some_and(|last| last.abs_diff(u64::from(total)) <= 1)
}

enum ChapterMove {
    To { index: usize, seconds: u32 },
    Boundary(&'static str),
}

fn chapter_move(target: SeekTarget, chapters: &[Chapter], state: &Value, at: u32) -> Result<ChapterMove, Error> {
    if let SeekTarget::Chapter { number, seconds } = target {
        let index = number.checked_sub(1).ok_or_else(|| Error::Invalid("Chapter numbers begin at one.".into()))? as usize;
        return Ok(ChapterMove::To { index, seconds });
    }
    let index = state["chapter"]
        .as_str()
        .and_then(|label| chapter_index(chapters, at, Some(label)))
        .ok_or_else(|| Error::Cannot("The current chapter could not be matched to this recording’s contents.".into()))?;
    match target {
        SeekTarget::PreviousChapter => {
            Ok(previous_index(chapters, index, at).map_or(ChapterMove::Boundary("first"), |index| ChapterMove::To { index, seconds: 0 }))
        }
        SeekTarget::NextChapter if index + 1 == chapters.len() => Ok(ChapterMove::Boundary("last")),
        SeekTarget::NextChapter => Ok(ChapterMove::To { index: index + 1, seconds: 0 }),
        _ => Err(Error::Invalid("Choose a chapter control.".into())),
    }
}

pub(super) fn describe(state: &mut Value, chapters: &[Chapter]) {
    let Some((at, total)) = clock(state) else { return };
    if standalone_track(state, chapters, total) {
        state["previous_start_seconds"] = json!((at > RESTART_AFTER_SECONDS).then_some(0));
        return;
    }
    let Some(i) = chapter_index(chapters, at, state["chapter"].as_str()) else { return };
    let chapter = &chapters[i];
    let Some(length) = duration(chapters, i, total) else { return };
    if state["chapter"].is_string() {
        state["previous_start_seconds"] = json!(previous_index(chapters, i, at).map(|index| chapters[index].start_seconds));
    }
    state["chapter"] = json!(chapter.label);
    state["chapter_number"] = json!(i + 1);
    state["chapter_start_seconds"] = json!(chapter.start_seconds);
    state["chapter_position_seconds"] = json!(at - chapter.start_seconds);
    state["chapter_duration_seconds"] = json!(length);
}

pub(super) async fn read_contents(socket: &str, addresses: Vec<String>, title: String) -> Result<Vec<Chapter>, Error> {
    let mut result = forward(socket, &Gesture::ReadContents { addresses, title })
        .await
        .map_err(|_| Error::Cannot("Could not read the contents. Check the open book in View browser.".into()))?;
    serde_json::from_value(result["chapters"].take()).map_err(|_| Error::Cannot("Open this book in the household player and try again.".into()))
}

pub(super) async fn send(socket: &str, addresses: &[String], title: &str, target: SeekTarget) -> Result<Value, Error> {
    let request = Gesture::SeekBook { addresses: addresses.to_vec(), title: title.into(), target };
    let result = forward(socket, &request).await.map_err(|_| Error::Cannot("The book or its seek controls changed. Check its current position.".into()))?;
    if result["outside"] == true {
        return Err(Error::Cannot("That time is outside this player's available range.".into()));
    }
    if result["restored"] == true {
        return Err(Error::Cannot("The jump failed. Your previous book position was restored.".into()));
    }
    if result["confirmed"] != true {
        return Err(Error::Cannot("The player did not confirm the requested book position.".into()));
    }
    Ok(result)
}

pub(super) async fn perform(
    socket: &str,
    catalog: (&Trunk, &str),
    player: (&str, &[String]),
    target: SeekTarget,
    before_seek: impl FnOnce() -> Result<(), Error>,
) -> Result<Value, Error> {
    let (trunk, id) = catalog;
    let (title, addresses) = player;
    if matches!(target, SeekTarget::Relative(_) | SeekTarget::Book(_)) {
        before_seek()?;
        let mut result = send(socket, addresses, title, target).await?;
        describe(&mut result, &trunk.chapters(id)?);
        return Ok(result);
    }
    // Use the clock at the command, before opening and reading the contents dialog.
    let state = forward(socket, &Gesture::InspectBook { addresses: addresses.to_vec(), title: title.into() })
        .await
        .map_err(|_| Error::Cannot("The book clock is unavailable.".into()))?;
    let (before, total) =
        clock(&state).filter(|_| state["matched"] == true).ok_or_else(|| Error::Cannot("Close Contents in the player to use the book clock.".into()))?;
    if target == SeekTarget::PreviousChapter && standalone_track(&state, &trunk.chapters(id)?, total) {
        before_seek()?;
        if before > RESTART_AFTER_SECONDS {
            return send(socket, addresses, title, SeekTarget::Book(0)).await;
        }
        return Ok(json!({"ok":true,"confirmed":true,"boundary":"first","timing":state["timing"]}));
    }
    let chapters = read_contents(socket, addresses.to_vec(), title.into()).await?;
    let (index, seconds) = match chapter_move(target, &chapters, &state, before)? {
        ChapterMove::To { index, seconds } => (index, seconds),
        ChapterMove::Boundary(edge) => {
            let mut result = json!({"ok":true,"confirmed":true,"boundary":edge,"timing":state["timing"],"chapter":state["chapter"]});
            describe(&mut result, &chapters);
            trunk.save_chapters(id, chapters)?;
            before_seek()?;
            return Ok(result);
        }
    };
    let length = duration(&chapters, index, total).ok_or_else(|| Error::Invalid("That chapter is unavailable in this edition.".into()))?;
    if seconds >= length {
        return Err(Error::Invalid("Choose a time before the end of the chapter.".into()));
    }
    trunk.save_chapters(id, chapters.clone())?;
    let dest = chapters[index].start_seconds + seconds;
    before_seek()?;
    let mut result = send(socket, addresses, title, SeekTarget::Book(dest)).await?;
    let visible_chapter = result["chapter"].as_str().is_some_and(|name| same_chapter_label(name, &chapters[index].label));
    describe(&mut result, &chapters);
    if visible_chapter && result["chapter_number"] == index + 1 {
        return Ok(result);
    }
    send(socket, addresses, title, SeekTarget::Book(before)).await?;
    Err(Error::Cannot("The player showed a different chapter. Your previous book position was restored.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapter_spacing_preserves_the_clock_and_navigation_but_not_a_different_number() {
        let chapters = [
            Chapter { label: "Opening".into(), start_seconds: 0 },
            Chapter { label: "Chapter\u{a0}19".into(), start_seconds: 29307 },
            Chapter { label: "Chapter 20".into(), start_seconds: 30615 },
        ];
        let mut state = json!({"chapter":"Chapter 19", "timing":{"scope":"book","position_seconds":29482,"duration_seconds":36972}});
        for (target, expected) in [(SeekTarget::PreviousChapter, 1), (SeekTarget::NextChapter, 2)] {
            let movement = chapter_move(target, &chapters, &state, 29482).unwrap();
            assert!(matches!(movement, ChapterMove::To {index, seconds: 0} if index == expected));
        }
        describe(&mut state, &chapters);
        assert_eq!(state["chapter_position_seconds"], 175);
        assert_eq!(state["chapter_duration_seconds"], 1308);
        assert_eq!(chapter_index(&chapters, 29482, Some("Chapter 1 9")), None);
        assert_eq!(chapter_index(&chapters, 29482, Some("Chapter 20")), None);
    }

    #[test]
    fn a_books_length_is_read_only_from_a_matched_player_counting_in_book_time() {
        let state = |scope: &str, matched: bool| json!({"matched":matched,"timing":{"scope":scope,"position_seconds":14_311,"duration_seconds":17_464}});
        assert_eq!(book_length(&state("book", true)), Some(17_464));
        assert_eq!(book_length(&state("media", true)), None, "a media segment's length is not the book's");
        assert_eq!(book_length(&state("book", false)), None, "another title's player says nothing about this one");
        assert_eq!(book_length(&json!({"matched":true})), None);
        assert_eq!(book_length(&json!({"matched":true,"timing":{"scope":"book","position_seconds":0,"duration_seconds":0}})), None);
    }
}
