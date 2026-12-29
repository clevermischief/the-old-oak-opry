//! A shop's own player. Its address names the edition, its clock counts one chapter, and it plays for one
//! device at a time: when the account is heard elsewhere it stops and asks, and a parent answers it.
use super::{
    Desk, book_seek,
    catalog::{names, nodes},
    reader::{Obj, Reader, Target},
    saved_player::{local_output, named, output},
    shop_page::same_title,
    track_player::{button, rate, seconds},
};
use crate::{
    browser::{BookCommand, SeekTarget, cdp::invalid, seeking::same_chapter_label},
    integrations::SavedBooks,
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::sleep;

const STEP: i32 = 30;

pub(super) async fn page(reader: &Reader, target: &Target, setup: &SavedBooks) -> io::Result<Obj> {
    let page = target.page.as_ref().ok_or_else(invalid)?;
    let item = target.address.strip_prefix(setup.origin()).and_then(|path| path.strip_prefix(&setup.book_path)).ok_or_else(invalid)?;
    if setup.address(item).as_deref() != Some(&target.address) || !reader.own_tab().await? {
        return Err(invalid());
    }
    Ok(page.clone())
}

/// The chapter's name, then how far into it the player is and how much of it is left.
fn shown(lines: &[String]) -> Option<(&str, u64, u64)> {
    let (end, left) = lines.iter().enumerate().find_map(|(i, line)| Some((i, seconds(line.trim().strip_prefix(['-', '−'])?)?)))?;
    let start = lines[..end].iter().rposition(|line| seconds(line.trim()).is_some())?;
    let chapter = lines[..start].last().map(|line| line.trim()).filter(|line| !line.is_empty() && line.len() <= 512)?;
    Some((chapter, seconds(lines[start].trim())?, left))
}

/// The speed is on the button that opens the choices, such as "1.0x Speed".
fn speed_on(name: &str, label: &str) -> Option<u16> {
    let figures: String = name.trim().strip_suffix(label)?.split_whitespace().collect();
    rate(figures.strip_suffix('x')?)
}

/// Whether the browser says that this player, at this chapter, plays another book. The page never names its book.
async fn another(title: &str, chapter: &str) -> bool {
    if !crate::browser::native::reaches_active().await {
        return false;
    }
    let said = output("playerctl", &["--all-players", "metadata", "--format", "{{xesam:title}}\u{1f}{{xesam:artist}}"]).await.unwrap_or_default();
    let Some((book, at)) = said.trim_end().split_once('\u{1f}') else { return false };
    !book.is_empty() && same_chapter_label(at, chapter) && !same_title(title, book)
}

/// What the player shows. It cannot be read while the page redraws, so it is tried again a few times.
pub(super) async fn report(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    report_retries(reader, target, title, setup, 4).await
}

/// Fast single-pass read for startup polling so the outer poll loop drives retries without stalling.
pub(super) async fn report_fast(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    report_retries(reader, target, title, setup, 0).await
}

async fn report_retries(reader: &Reader, target: &Target, title: &str, setup: &SavedBooks, retries: usize) -> io::Result<Value> {
    let page = page(reader, target, setup).await?;
    for _ in 0..retries {
        if let Ok(state) = read(reader, target, (title, setup), &page).await {
            return Ok(state);
        }
        sleep(Duration::from_millis(120)).await;
    }
    read(reader, target, (title, setup), &page).await
}

async fn read(reader: &Reader, target: &Target, (title, setup): (&str, &SavedBooks), page: &Obj) -> io::Result<Value> {
    // Another device can take over between reading the headings and reading the clock.
    // Check on every redraw and leave the question to the parent.
    let shop = setup.shop().ok_or_else(invalid)?;
    if names(reader, page, &[83]).await?.iter().any(|heading| heading.trim() == shop.in_use) {
        return Ok(json!({"ok":true,"matched":false,"away":true}));
    }
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let lines = names(reader, page, &[116]).await?;
    let (chapter, at, left) = shown(&lines).ok_or_else(invalid)?;
    let buttons = names(reader, page, &[43]).await?;
    let has = |label: &String| buttons.iter().filter(|name| *name == label).count() == 1;
    let playing = match (has(&labels.play), has(&labels.pause)) {
        (true, false) => false,
        (false, true) => true,
        _ => return Err(invalid()),
    };
    if another(title, chapter).await {
        return Ok(json!({"ok":true,"matched":false}));
    }
    let percent = buttons.iter().find_map(|name| speed_on(name, &labels.speed));
    let end = reader.target().await?;
    if end.page != target.page || end.address != target.address {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"matched":true,"playing":playing,"native_playing":playing && local_output().await,"visible_transport":true,
        "chapter":chapter,"speed_percent":percent,"timing":{"scope":"media","position_seconds":at,"duration_seconds":at+left},
        "chapter_controls":{"step_seconds":STEP,"back":has(&setup.skip_back),"forward":has(&setup.skip_forward),"previous":has(&setup.previous),"next":has(&setup.next)}}))
}

/// Presses Play or Pause, unless the player does that already.
pub(super) async fn press(reader: &Reader, target: &Target, setup: &SavedBooks, (state, wanted): (&Value, bool)) -> io::Result<()> {
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    if state["playing"] == wanted {
        return Ok(());
    }
    button(reader, target, if wanted { &labels.play } else { &labels.pause }).await
}

pub(super) async fn control(desk: &Desk, target: &Target, title: &str, setup: &SavedBooks, cmd: BookCommand) -> io::Result<Value> {
    let state = report(&desk.reader, target, title, setup).await?;
    if state["matched"] != true {
        return Ok(state);
    }
    press(&desk.reader, target, setup, (&state, matches!(cmd, BookCommand::Play))).await?;
    Ok(json!({"ok":true,"matched":true}))
}

/// Whether the player is where this was to bring it. One that plays has gone on a little since.
fn landed(target: SeekTarget, before: &Value, after: &Value) -> bool {
    let place = |state: &Value| Some((state["timing"]["position_seconds"].as_i64()?, state["timing"]["duration_seconds"].as_i64()?));
    let (Some((was, length)), Some((at, _))) = (place(before), place(after)) else { return false };
    let moved = before["chapter"] != after["chapter"];
    match target {
        SeekTarget::Relative(step) => {
            let to = was + i64::from(step);
            let near = to.clamp(0, length);
            if moved { to < 0 || to >= length - 2 } else { (near - 2..=near + 6).contains(&at) }
        }
        SeekTarget::PreviousChapter => moved || (at < was && at <= 6) || was == 0,
        SeekTarget::NextChapter => moved,
        _ => false,
    }
}

pub(super) async fn seek(desk: &Desk, start: &Target, title: &str, setup: &SavedBooks, action: SeekTarget) -> io::Result<Value> {
    let reader = &desk.reader;
    let before = report(reader, start, title, setup).await?;
    if before["matched"] != true {
        return Err(invalid());
    }
    let label = match action {
        SeekTarget::Relative(STEP) => &setup.skip_forward,
        SeekTarget::Relative(step) if step == -STEP => &setup.skip_back,
        SeekTarget::PreviousChapter => &setup.previous,
        SeekTarget::NextChapter => &setup.next,
        _ => return Ok(json!({"ok":true,"outside":true})),
    };
    button(reader, start, label).await?;
    for _ in 0..14 {
        sleep(Duration::from_millis(140)).await;
        let Ok(after) = report(reader, start, title, setup).await else { continue };
        if after["matched"] == true && landed(action, &before, &after) {
            press(reader, start, setup, (&after, before["playing"] == true)).await?;
            return Ok(book_seek::confirmed(&after));
        }
    }
    Err(invalid())
}

/// The button that opens a sheet. The speed's own figure stands in front of its word.
pub(super) async fn opener(reader: &Reader, page: &Obj, label: &str) -> io::Result<Obj> {
    if let Some(button) = named(reader, page, 43, label).await? {
        return Ok(button);
    }
    let mut found = None;
    for button in nodes(reader, page, &[43]).await? {
        if speed_on(&reader.name(&button).await?, label).is_some() && found.replace(button).is_some() {
            return Err(invalid());
        }
    }
    found.ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('|').map(str::to_owned).collect()
    }

    #[test]
    fn the_player_says_its_chapter_and_both_ends_of_the_clock() {
        assert_eq!(shown(&lines("Opening Credits|0:00|8h 27m left|-0:15|1.0|x|Speed")), Some(("Opening Credits", 0, 15)));
        assert_eq!(shown(&lines("Menu|Chapter 2|1:02:03|−4:05|Chapters")), Some(("Chapter 2", 3723, 245)));
        for wrong in ["0:00|-0:15", "Chapter 2|0:00", "Chapter 2|-0:15", ""] {
            assert_eq!(shown(&lines(wrong)), None, "{wrong}");
        }
    }

    #[test]
    fn the_speed_is_read_from_its_button() {
        assert_eq!(speed_on("1.0x Speed", "Speed"), Some(100));
        assert_eq!(speed_on("1.2 xSpeed", "Speed"), Some(120));
        assert_eq!(speed_on("Speed", "Speed"), None);
        assert_eq!(speed_on("Chapters", "Speed"), None);
    }

    #[test]
    fn a_jump_is_believed_only_where_it_should_have_ended() {
        let at = |chapter: &str, at: u64| json!({"chapter":chapter,"timing":{"position_seconds":at,"duration_seconds":600}});
        let (on, back) = (SeekTarget::Relative(30), SeekTarget::Relative(-30));
        assert!(landed(on, &at("One", 100), &at("One", 131)) && !landed(on, &at("One", 100), &at("One", 101)));
        assert!(landed(on, &at("One", 590), &at("Two", 20)) && !landed(on, &at("One", 100), &at("Two", 0)));
        assert!(landed(back, &at("Two", 10), &at("One", 580)) && landed(back, &at("Two", 10), &at("Two", 0)));
        assert!(landed(SeekTarget::PreviousChapter, &at("Two", 90), &at("Two", 0)));
        assert!(!landed(SeekTarget::PreviousChapter, &at("Two", 90), &at("Two", 91)));
        assert!(landed(SeekTarget::NextChapter, &at("One", 5), &at("Two", 0)) && !landed(SeekTarget::NextChapter, &at("One", 5), &at("One", 6)));
    }
}
