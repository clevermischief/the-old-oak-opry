//! Where a book goes when a speaker arrives at one of its chapter addresses.
use super::STEP_BACK;

/// Where the book goes when a speaker arrives at chapter `number`'s address (counted from
/// one), or `None` when it carries on as it is. Outside the chapter, it goes to the chapter's
/// start. Inside it the book carries on, a little way back for a speaker that moved here. A
/// chapter the book does not have changes nothing.
pub(super) fn arrival(number: u32, position: f64, chapters: &[(String, f64)], moving: bool) -> Option<f64> {
    let wanted = usize::try_from(number).ok()?.checked_sub(1)?;
    let start = chapters.get(wanted)?.1;
    let inside = chapters.partition_point(|(_, start)| *start <= position).checked_sub(1) == Some(wanted);
    match (inside, moving) {
        (false, _) => Some(start),
        (true, true) => Some((position - STEP_BACK).max(0.0)),
        (true, false) => None,
    }
}
#[cfg(test)]
mod tests {
    use super::arrival;
    use crate::direct::session::STEP_BACK;

    #[test]
    fn a_chapter_starts_at_its_start_unless_the_listener_is_inside_it() {
        let chapters = [("One".to_owned(), 0.0), ("Two".to_owned(), 40.0), ("Three".to_owned(), 90.0)];
        let still = |number, position| arrival(number, position, &chapters, false);
        assert_eq!(still(2, 5.0), Some(40.0), "from an earlier chapter");
        assert_eq!(still(2, 95.0), Some(40.0), "from a later chapter");
        assert_eq!(still(2, 40.0), None, "at its start");
        assert_eq!(still(2, 89.9), None, "just before its end");
        assert_eq!(still(3, 1000.0), None, "the last chapter runs to the end");
        assert_eq!(still(1, 0.0), None);
        assert_eq!((still(0, 5.0), still(4, 5.0)), (None, None), "no such chapter: carry on");
        assert_eq!(arrival(1, 5.0, &[], false), None);
    }

    #[test]
    fn a_speaker_that_moved_to_the_chapter_already_playing_hears_the_last_moments_again() {
        let chapters = [("One".to_owned(), 0.0), ("Two".to_owned(), 40.0)];
        let moved = |number, position| arrival(number, position, &chapters, true);
        assert_eq!(moved(2, 50.0), Some(50.0 - STEP_BACK));
        // Just past the chapter's start the step reaches back into the chapter before, so its last words are not cut.
        assert_eq!(moved(2, 40.5), Some(40.5 - STEP_BACK));
        assert_eq!(moved(1, 0.5), Some(0.0), "never before the beginning");
        assert_eq!(moved(2, 5.0), Some(40.0), "a move to another chapter starts it, with no step back");
        assert_eq!(moved(3, 50.0), None, "no such chapter: carry on");
    }
}
