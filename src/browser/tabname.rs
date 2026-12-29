//! What the browser tells a screen reader about one tab on its tab strip: the page's title, then
//! what the tab is doing. This is how Opry learns which tabs are audible without asking a page.

/// One tab as its label describes it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct TabName {
    pub title: String,
    pub audible: bool,
    /// The browser's own figure for the tab, in megabytes.
    pub memory_mb: Option<u32>,
}

const AUDIBLE: &str = " - Audio playing";
/// Other things a label can say after the title. They are not part of the title.
const NOTES: [&str; 6] = [AUDIBLE, " - Audio muted", " - Network error", " - Crashed", " - Camera recording", " - Microphone recording"];
const MEMORY: [&str; 2] = [" - Memory usage - ", " - High memory usage - "];

fn megabytes(figure: &str) -> Option<u32> {
    let (number, unit) = figure.trim().split_once(' ')?;
    let value: f64 = number.replace(',', "").parse().ok()?;
    let scaled = match unit.trim() {
        "KB" => value / 1024.0,
        "MB" => value,
        "GB" => value * 1024.0,
        _ => return None,
    };
    (scaled.is_finite() && (0.0..4_000_000.0).contains(&scaled)).then_some(scaled.round() as u32)
}

pub(super) fn read(label: &str) -> TabName {
    let mut rest = label;
    let mut memory_mb = None;
    for marker in MEMORY {
        if let Some((before, figure)) = rest.rsplit_once(marker)
            && let Some(found) = megabytes(figure)
        {
            (rest, memory_mb) = (before, Some(found));
            break;
        }
    }
    let mut audible = false;
    while let Some(note) = NOTES.iter().find(|note| rest.ends_with(**note)) {
        audible |= *note == AUDIBLE;
        rest = &rest[..rest.len() - note.len()];
    }
    TabName { title: rest.to_owned(), audible, memory_mb }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_gives_the_title_whether_it_is_audible_and_its_memory() {
        let seen = read("Chapter 3 - A Book - Audio playing - Memory usage - 27.0 MB");
        assert_eq!(seen, TabName { title: "Chapter 3 - A Book".into(), audible: true, memory_mb: Some(27) });
        let quiet = read("Chapter 3 - A Book - Memory usage - 1.5 GB");
        assert_eq!(quiet, TabName { title: "Chapter 3 - A Book".into(), audible: false, memory_mb: Some(1536) });
        assert_eq!(read("A page - High memory usage - 912 MB").memory_mb, Some(912));
    }

    #[test]
    fn a_muted_tab_is_not_audible_and_a_bare_title_is_only_a_title() {
        assert_eq!(read("Song - Audio muted"), TabName { title: "Song".into(), audible: false, memory_mb: None });
        assert_eq!(read("about:blank"), TabName { title: "about:blank".into(), audible: false, memory_mb: None });
        assert_eq!(read(""), TabName { title: String::new(), audible: false, memory_mb: None });
    }

    #[test]
    fn words_in_a_title_that_look_like_a_note_stay_in_the_title() {
        let seen = read("Audio playing tips - Memory usage - Review - Audio playing - Memory usage - 80.2 MB");
        assert_eq!(seen.title, "Audio playing tips - Memory usage - Review");
        assert!(seen.audible);
        assert_eq!(seen.memory_mb, Some(80));
        // A figure the browser would never write is left as part of the title.
        assert_eq!(read("Report - Memory usage - lots").title, "Report - Memory usage - lots");
    }
}
