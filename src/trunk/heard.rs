//! What a title's own player in the household browser said last, while it plays. The
//! playback loop reads the player every few hundred milliseconds to keep the title going; that
//! reading is kept here, so the report of what is playing can say where the sound is in a
//! title the browser plays without reading the page again.
use serde_json::Value;

use super::Trunk;
use crate::browser::same_chapter_label;
use crate::direct::{LivePart, chapter_at};
use crate::lock;
use crate::stamp::Stamp;
use crate::store::Edition;

/// A reading older than this is not reported: the loop that makes it has stopped or stalled.
pub(super) const HEARD_FOR: i64 = 10;

/// One reading of the player.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Heard {
    pub at: Stamp,
    pub playing: bool,
    /// Where the whole title is and how long it runs, when the player counts in the title's time.
    pub whole: Option<(f64, f64)>,
    /// The chapter the player shows.
    pub chapter: Option<String>,
}

impl Heard {
    /// A player's report, if it was the title's own player.
    pub(super) fn read(report: &Value, at: Stamp) -> Option<Self> {
        if report["matched"] != true {
            return None;
        }
        let timing = &report["timing"];
        let whole = (timing["scope"] == "book")
            .then(|| Some((timing["position_seconds"].as_f64()?, timing["duration_seconds"].as_f64()?)))
            .flatten()
            .filter(|(at, all)| *all > 0.0 && (0.0..=*all).contains(at));
        let chapter = report["chapter"].as_str().map(str::trim).filter(|label| !label.is_empty()).map(str::to_owned);
        Some(Self { at, playing: report["playing"] == true, whole, chapter })
    }

    /// The chapter the sound is in, as the catalog numbers the title's parts. A chapter worked
    /// out from the clock that the player itself does not show is not given: a wrong chapter
    /// would move a speaker to the wrong place.
    pub(super) fn part(&self, edition: &Edition) -> Option<LivePart> {
        let (titles, labels) = starts(edition);
        let shown =
            |part: &LivePart| self.chapter.as_deref().is_none_or(|label| labels.get(part.number - 1).is_some_and(|page| same_chapter_label(page, label)));
        if let Some((position, duration)) = self.whole {
            return chapter_at(position, duration, &titles).filter(shown);
        }
        let label = self.chapter.as_deref()?;
        let index = labels.iter().position(|page| same_chapter_label(page, label))?;
        Some(LivePart { number: index + 1, title: titles[index].0.clone(), position: 0.0, length: None })
    }
}

/// Where each chapter starts, with the catalog's titles (`parts_of`: the list a sync read when
/// there is one, else the contents read from the player), and the label the player shows for
/// each: the contents' own when they were read, else the list's.
fn starts(edition: &Edition) -> (Vec<(String, f64)>, Vec<String>) {
    let list = &edition.details.chapter_list;
    let read = &edition.chapters;
    if !read.is_empty() && (list.is_empty() || list.len() == read.len()) {
        let title = |index: usize| list.get(index).map_or(&read[index].label, |entry| &entry.label).clone();
        let titles = read.iter().enumerate().map(|(index, chapter)| (title(index), f64::from(chapter.start_seconds))).collect();
        return (titles, read.iter().map(|chapter| chapter.label.clone()).collect());
    }
    let mut at = 0.0;
    let mut titles = Vec::with_capacity(list.len());
    for entry in list {
        let Some(seconds) = entry.duration_seconds else { return (Vec::new(), Vec::new()) };
        titles.push((entry.label.clone(), at));
        at += f64::from(seconds);
    }
    (titles, list.iter().map(|entry| entry.label.clone()).collect())
}

impl Trunk {
    /// Keeps what the title's player said, while the same title is still being played there.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn note_heard(&self, root: &str, token: u64, report: Option<&Value>) {
        let at = self.inner.clock.wall();
        let mut st = lock(&self.inner.state);
        if let Some(selection) = st.roots.get_mut(root).and_then(|r| r.browser.selection.as_mut()).filter(|s| s.token == token) {
            selection.heard = report.and_then(|report| Heard::read(report, at));
        }
    }

    /// Keeps the speed a title's player confirmed, while the same title is still being
    /// played in that lane. A speed outside what any player offers is not kept.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn note_rate(&self, root: &str, token: u64, percent: u16) {
        let mut st = lock(&self.inner.state);
        if let Some(selection) = st.roots.get_mut(root).and_then(|r| r.browser.selection.as_mut()).filter(|s| s.token == token)
            && (10..=1000).contains(&percent)
        {
            selection.rate = Some(percent);
        }
    }

    /// The title started in a lane with this token, while it is still the one playing there.
    pub(crate) fn lane_title(&self, root: &str, token: u64) -> Option<String> {
        let st = lock(&self.inner.state);
        st.selection(root).filter(|s| s.token == token && s.current.is_some()).map(|s| s.branch.clone())
    }

    /// The same, for a title known by its id: the phone's book sheet changed its speed.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn note_title_rate(&self, id: &str, percent: u16) {
        let token = {
            let st = lock(&self.inner.state);
            let Ok(lane) = st.title_root(id) else { return };
            st.selection(lane).filter(|s| s.branch == id).map(|s| (lane.to_owned(), s.token))
        };
        if let Some((lane, token)) = token {
            self.note_rate(&lane, token, percent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{BookDetails, Chapter, ChapterEntry};
    use serde_json::json;

    fn edition(read: &[(&str, u32)], list: &[(&str, Option<u32>)]) -> Edition {
        let chapters = read.iter().map(|(label, start)| Chapter { label: (*label).into(), start_seconds: *start }).collect();
        let details = BookDetails {
            chapter_list: list.iter().map(|(label, seconds)| ChapterEntry { label: (*label).into(), duration_seconds: *seconds, finished: false }).collect(),
            ..Default::default()
        };
        Edition {
            page_check: None,
            files_page: None,
            no_files: None,
            chapters,
            site: "https://site.test".into(),
            item: "1".into(),
            last_copy: None,
            details,
            music: None,
        }
    }

    fn heard(position: f64, chapter: Option<&str>) -> Heard {
        let report =
            json!({"matched": true, "playing": true, "chapter": chapter, "timing": {"scope": "book", "position_seconds": position, "duration_seconds": 3000}});
        Heard::read(&report, Stamp(0)).unwrap()
    }

    #[test]
    fn a_report_is_kept_only_from_the_titles_own_player_and_a_book_clock() {
        assert_eq!(Heard::read(&json!({"matched": false, "playing": true}), Stamp(0)), None);
        let media =
            Heard::read(&json!({"matched": true, "playing": false, "timing": {"scope": "media", "position_seconds": 5, "duration_seconds": 9}}), Stamp(3));
        assert_eq!(media, Some(Heard { at: Stamp(3), playing: false, whole: None, chapter: None }));
        assert_eq!(heard(70.0, Some(" Chapter 2 ")).whole, Some((70.0, 3000.0)));
        assert_eq!(heard(70.0, Some(" Chapter 2 ")).chapter.as_deref(), Some("Chapter 2"));
    }

    #[test]
    fn the_chapter_comes_from_the_clock_and_must_be_the_one_the_player_shows() {
        let read = edition(&[("Opening", 0), ("Chapter 1", 60), ("Chapter 2", 1200)], &[]);
        let part = heard(1260.0, Some("chapter 2")).part(&read).unwrap();
        assert_eq!((part.number, part.title.as_str(), part.position, part.length), (3, "Chapter 2", 60.0, Some(1800.0)));
        assert_eq!(heard(1260.0, None).part(&read).map(|p| p.number), Some(3), "a player that shows no chapter is taken at its clock");
        assert_eq!(heard(1260.0, Some("Chapter 1")).part(&read), None, "the clock and the page disagree");
    }

    #[test]
    fn chapter_spacing_does_not_hide_the_part_or_its_clock() {
        let read = edition(&[("Opening", 0), ("Part III - Chapter\u{a0}19", 100), ("Chapter 20", 1408)], &[]);
        let mut playing = heard(275.0, Some("Part III - Chapter 19"));
        let part = playing.part(&read).unwrap();
        assert_eq!((part.number, part.position, part.length), (2, 175.0, Some(1308.0)));
        playing.whole = None;
        assert_eq!(playing.part(&read).unwrap().number, 2);
    }

    #[test]
    fn a_synced_list_numbers_the_parts_and_a_shown_chapter_is_found_without_a_clock() {
        let listed = edition(&[], &[("One", Some(100)), ("Two", Some(200)), ("Three", Some(300))]);
        let part = heard(150.0, Some("Two")).part(&listed).unwrap();
        assert_eq!((part.number, part.position, part.length), (2, 50.0, Some(200.0)));
        let unknown = edition(&[], &[("One", Some(100)), ("Two", None)]);
        assert_eq!(heard(150.0, Some("Two")).part(&unknown), None, "a list with a length missing gives no starts");
        let mut no_clock = heard(0.0, Some("three"));
        no_clock.whole = None;
        assert_eq!(no_clock.part(&listed).map(|p| (p.number, p.length)), Some((3, None)));
        let both = edition(&[("1", 0), ("2", 100)], &[("Chapter One", Some(100)), ("Chapter Two", Some(2900))]);
        assert_eq!(heard(120.0, Some("2")).part(&both).map(|p| p.title), Some("Chapter Two".into()), "the list's titles, the page's labels");
    }
}
