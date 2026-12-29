//! What a listener's session is doing now, for the report a connected app may read.
use super::{Session, Sessions};
use crate::lock;

/// The chapter or song that is playing: counted from one, how far into it, and how long it is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LivePart {
    pub number: usize,
    pub title: String,
    pub position: f64,
    pub length: Option<f64>,
}
pub(crate) struct Live {
    pub id: String,
    pub account: String,
    pub book: String,
    pub paused: bool,
    pub speed: f64,
    pub part: Option<LivePart>,
    /// Where the whole title is and how long it runs. A music selection has no such clock.
    pub whole: Option<(f64, f64)>,
    /// A music selection plays each song at its own speed.
    pub music: bool,
}

impl Sessions {
    /// Every session a listener has stayed for. A caller on trial has none.
    pub(crate) fn live(&self) -> Vec<Live> {
        lock(&self.active).values().filter(|s| !s.stopping()).map(|s| s.live()).collect()
    }

    /// Sets a book's listening speed, which the speakers on it hear from their next sound on
    ///. The range is the one the phone offers.
    pub(crate) fn set_speed(&self, id: &str, speed: f64) -> Result<(), crate::trunk::Error> {
        self.control(id, super::Action::Speed(speed))
    }

    /// A media control from a connected app, as the phone's own controls send it. A book
    /// moves by its chapters, music by its songs.
    pub(crate) fn command(&self, id: &str, music: bool, command: crate::trunk::apps::Command) -> Result<(), crate::trunk::Error> {
        use crate::browser::SeekTarget;
        use crate::trunk::apps::Command;
        let action = match command {
            Command::Play => super::Action::Play,
            Command::Pause => super::Action::Pause,
            Command::Skip(seconds) => super::Action::Navigate(SeekTarget::Relative(seconds)),
            Command::Previous if music => super::Action::Previous,
            Command::Next if music => super::Action::Next,
            Command::Previous => super::Action::Navigate(SeekTarget::PreviousChapter),
            Command::Next => super::Action::Navigate(SeekTarget::NextChapter),
        };
        self.control(id, action)
    }
}
impl Session {
    fn live(&self) -> Live {
        let p = *lock(&self.state);
        let length = (p.duration > 0.0).then_some(p.duration);
        let (part, whole) = match lock(&self.queue).as_ref().map(|queue| queue.playing()) {
            Some((index, title)) => (Some(LivePart { number: index + 1, title, position: p.position, length }), None),
            None => (chapter(p.position, p.duration, &lock(&self.chapters)), length.map(|all| (p.position, all))),
        };
        Live {
            id: self.id.clone(),
            account: self.target.account_id.clone(),
            book: self.target.book_id.clone(),
            paused: p.paused,
            speed: p.speed,
            part,
            whole,
            music: self.music(),
        }
    }
}

/// The chapter a place in a book is in.
pub(crate) fn chapter(position: f64, duration: f64, chapters: &[(String, f64)]) -> Option<LivePart> {
    let index = chapters.partition_point(|(_, start)| *start <= position).checked_sub(1)?;
    let (title, start) = chapters.get(index)?;
    let end = chapters.get(index + 1).map_or(duration, |(_, next)| *next);
    Some(LivePart { number: index + 1, title: title.clone(), position: position - start, length: (end > *start).then(|| end - start) })
}

#[cfg(test)]
mod tests {
    use super::{LivePart, chapter};

    #[test]
    fn a_place_in_a_book_is_a_chapter_and_a_time_inside_it() {
        let chapters = [("Credits".to_owned(), 0.0), ("Chapter 1".to_owned(), 11.6), ("Chapter 2".to_owned(), 1069.3)];
        let at = |position| chapter(position, 1500.0, &chapters).map(|part| (part.number, part.title, (part.position * 10.0).round() / 10.0, part.length));
        assert_eq!(at(4.0), Some((1, "Credits".into(), 4.0, Some(11.6))));
        assert_eq!(at(16.0).map(|(number, title, into, _)| (number, title, into)), Some((2, "Chapter 1".into(), 4.4)));
        assert_eq!(at(1069.3).map(|(number, _, into, length)| (number, into, length.map(f64::round))), Some((3, 0.0, Some(431.0))), "the last runs to the end");
        assert_eq!(chapter(5.0, 100.0, &[]), None, "a book with no chapters has no part");
        assert_eq!(chapter(5.0, 100.0, &[("Late".to_owned(), 9.0)]), None, "before the first chapter");
        let whole = chapter(5.0, 0.0, &[("Only".to_owned(), 0.0)]);
        assert_eq!(whole, Some(LivePart { number: 1, title: "Only".into(), position: 5.0, length: None }), "a length is given only when it is known");
    }
}
