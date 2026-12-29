//! The chapters and speeds a shop's player opens in a sheet. Nothing else on the page can be read or
//! pressed while one is open, so every sheet is closed again, also after a failure.
use super::{
    Desk,
    reader::{Obj, Target, unless_gone},
    saved_player::named,
    shop_player::{opener, page, press, report},
    track_menu::owned,
    track_player::{rate, seconds},
};
use crate::{
    browser::{cdp::invalid, seeking::same_chapter_label},
    integrations::SavedBooks,
    store::ChapterEntry,
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::{sleep, timeout};

const LIST: u32 = 31;
const CHOICE: u32 = 44;
const MOST: i32 = 2048;

/// Opens a sheet and waits for what it holds.
async fn open(desk: &Desk, target: &Target, doc: &Obj, (label, role): (&str, u32)) -> io::Result<Vec<Obj>> {
    let reader = &desk.reader;
    if opener(reader, doc, label).await.is_err() {
        // An earlier reading may have been cut short with its sheet open.
        close(desk, target, doc, label).await?;
    }
    let button = opener(reader, doc, label).await?;
    owned(desk, target).await?;
    if !reader.act(&button).await? {
        return Err(invalid());
    }
    let mut last = 0;
    for _ in 0..24 {
        sleep(Duration::from_millis(120)).await;
        let found = reader.matching(doc, &[], &[role], MOST).await?;
        // The sheet can still be filling.
        if !found.is_empty() && found.len() == last {
            return Ok(found);
        }
        last = found.len();
    }
    Err(invalid())
}

/// Closes whatever sheet is open. The player's own buttons come back only once it is gone.
async fn close(desk: &Desk, target: &Target, doc: &Obj, label: &str) -> io::Result<()> {
    for look in 0..24 {
        owned(desk, target).await?;
        if opener(&desk.reader, doc, label).await.is_ok() {
            return Ok(());
        }
        if look % 6 == 0 {
            desk.screen.key("Escape")?;
        }
        sleep(Duration::from_millis(140)).await;
    }
    Err(invalid())
}

async fn texts(desk: &Desk, node: &Obj) -> io::Result<Vec<String>> {
    let mut texts = Vec::new();
    for text in desk.reader.matching(node, &[], &[116], 24).await? {
        let text = desk.reader.name(&text).await?.trim().to_owned();
        if !text.is_empty() {
            texts.push(text);
        }
    }
    Ok(texts)
}

/// A chapter's words, then its length.
fn chapter(texts: &[String]) -> Option<ChapterEntry> {
    let (length, name) = texts.split_last()?;
    let label = name.join(" ");
    let duration_seconds = Some(u32::try_from(seconds(length)?).ok()?);
    (!label.is_empty() && label.len() <= 512).then_some(ChapterEntry { label, duration_seconds, finished: false })
}

async fn chapters(desk: &Desk, target: &Target, doc: &Obj, label: &str) -> io::Result<Vec<(Obj, ChapterEntry)>> {
    open(desk, target, doc, (label, LIST)).await?;
    let mut found = Vec::new();
    for row in chapter_rows(desk, doc, label).await? {
        found.push(chapter_row(desk, &row).await?);
    }
    Ok(found)
}

async fn chapter_rows(desk: &Desk, doc: &Obj, label: &str) -> io::Result<Vec<Obj>> {
    let list = named(&desk.reader, doc, LIST, label).await?.ok_or_else(invalid)?;
    let rows = desk.reader.children(&list).await?;
    if rows.is_empty() || rows.len() > MOST as usize { Err(invalid()) } else { Ok(rows) }
}

async fn chapter_row(desk: &Desk, row: &Obj) -> io::Result<(Obj, ChapterEntry)> {
    let buttons = desk.reader.matching(row, &[], &[43], 2).await?;
    let [button] = buttons.as_slice() else { return Err(invalid()) };
    Ok((button.clone(), chapter(&texts(desk, button).await?).ok_or_else(invalid)?))
}

pub(super) async fn contents(desk: &Desk, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    let doc = page(&desk.reader, target, setup).await?;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let read = chapters(desk, target, &doc, &labels.tracks).await;
    close(desk, target, &doc, &labels.tracks).await?;
    let list: Vec<ChapterEntry> = read?.into_iter().map(|(_, chapter)| chapter).collect();
    if report(&desk.reader, target, title, setup).await?["matched"] != true {
        return Err(invalid());
    }
    Ok(json!({"ok":true,"chapter_list":list}))
}

/// What the player says once it shows the change. The page can be late in telling.
async fn settled(desk: &Desk, target: &Target, (title, setup): (&str, &SavedBooks), changed: impl Fn(&Value) -> bool) -> io::Result<Value> {
    for _ in 0..16 {
        if let Ok(now) = report(&desk.reader, target, title, setup).await
            && changed(&now)
        {
            return Ok(now);
        }
        sleep(Duration::from_millis(180)).await;
    }
    Err(invalid())
}

// A reopened sheet can still be replacing rows after the list itself has appeared.
// Retry only the read. A press with an uncertain result must never be repeated.
async fn wait_for_row<T>(read: impl AsyncFn() -> io::Result<Option<T>>) -> io::Result<T> {
    timeout(Duration::from_secs(3), async {
        loop {
            if let Some(row) = read().await? {
                return Ok(row);
            }
            sleep(Duration::from_millis(120)).await;
        }
    })
    .await
    .map_err(|_| invalid())?
}

async fn pick(desk: &Desk, target: &Target, (doc, sheet): (&Obj, &str), (number, label): (usize, &str)) -> io::Result<()> {
    let index = number.checked_sub(1).ok_or_else(invalid)?;
    open(desk, target, doc, (sheet, LIST)).await?;
    let button = wait_for_row(async || {
        owned(desk, target).await?;
        let Some(rows) = unless_gone(chapter_rows(desk, doc, sheet).await)? else { return Ok(None) };
        let Some(row) = rows.get(index) else { return Ok(None) };
        let Some((button, chapter)) = unless_gone(chapter_row(desk, row).await)? else { return Ok(None) };
        if chapter.label != label {
            return Err(invalid());
        }
        Ok(Some(button))
    })
    .await?;
    if !desk.reader.act(&button).await? {
        return Err(invalid());
    }
    sleep(Duration::from_millis(250)).await;
    Ok(())
}

pub(super) async fn choose(desk: &Desk, target: &Target, title: &str, setup: &SavedBooks, chapter: (usize, &str)) -> io::Result<Value> {
    let reader = &desk.reader;
    let before = report(reader, target, title, setup).await?;
    if before["matched"] != true {
        return Err(invalid());
    }
    let doc = page(reader, target, setup).await?;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let picked = pick(desk, target, (&doc, &labels.tracks), chapter).await;
    close(desk, target, &doc, &labels.tracks).await?;
    picked?;
    let chosen = |now: &Value| now["chapter"].as_str().is_some_and(|shown| same_chapter_label(shown, chapter.1));
    let now = settled(desk, target, (title, setup), chosen).await?;
    // The player may begin to play by itself at a chosen chapter.
    press(reader, target, setup, (&now, before["playing"] == true)).await?;
    Ok(json!({"ok":true,"confirmed":true}))
}

fn figure(texts: &[String]) -> Option<u16> {
    rate(texts.concat().strip_suffix('x')?.trim())
}

/// The speed a control stands for. Its words are beside it, not in it.
async fn beside(desk: &Desk, control: &Obj) -> io::Result<u16> {
    let mut part = control.clone();
    for _ in 0..6 {
        if let Some(percent) = figure(&texts(desk, &part).await?) {
            return Ok(percent);
        }
        part = desk.reader.parent(&part).await?;
    }
    Err(invalid())
}

/// Every speed on offer, and the press on the wanted one.
async fn speeds(desk: &Desk, target: &Target, (doc, sheet): (&Obj, &str), wanted: Option<u16>) -> io::Result<Vec<u16>> {
    let (mut choices, mut chosen) = (Vec::new(), None);
    for control in open(desk, target, doc, (sheet, CHOICE)).await? {
        let percent = beside(desk, &control).await?;
        // A choice can be there twice: the page's own control, and the browser's that it stands for.
        if choices.contains(&percent) {
            continue;
        }
        choices.push(percent);
        if wanted == Some(percent) {
            chosen = Some(control);
        }
    }
    if let Some(control) = chosen {
        if !desk.reader.act(&control).await? {
            return Err(invalid());
        }
        sleep(Duration::from_millis(250)).await;
    }
    Ok(choices)
}

pub(super) async fn speed(desk: &Desk, target: &Target, title: &str, setup: &SavedBooks, wanted: Option<u16>) -> io::Result<Value> {
    let reader = &desk.reader;
    let doc = page(reader, target, setup).await?;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let before = report(reader, target, title, setup).await?;
    if before["matched"] != true {
        return Err(invalid());
    }
    let read = speeds(desk, target, (&doc, &labels.speed), wanted).await;
    close(desk, target, &doc, &labels.speed).await?;
    let choices = read?;
    if wanted.is_some_and(|percent| !choices.contains(&percent)) {
        return Ok(json!({"ok":true,"outside":true}));
    }
    let took = |now: &Value| wanted.is_none_or(|percent| now["speed_percent"] == percent) && now["playing"] == before["playing"];
    let after = settled(desk, target, (title, setup), took).await?;
    Ok(json!({"ok":true,"percent":after["speed_percent"],"choices":choices}))
}

#[cfg(test)]
mod tests {
    use super::{chapter, figure, wait_for_row};
    use tokio::time::{Duration, Instant, sleep};

    #[tokio::test(start_paused = true)]
    async fn a_reopened_list_can_still_be_drawing_the_chosen_chapter() {
        let start = Instant::now();
        let row = wait_for_row(async || {
            sleep(Duration::from_millis(200)).await;
            Ok((start.elapsed() >= Duration::from_millis(750)).then_some(3))
        })
        .await;
        assert_eq!(row.unwrap(), 3);
        assert!(start.elapsed() < Duration::from_secs(1));
        let start = Instant::now();
        let missing = wait_for_row(async || {
            sleep(Duration::from_millis(800)).await;
            Ok(None::<usize>)
        })
        .await;
        assert!(missing.is_err());
        assert_eq!(start.elapsed(), Duration::from_secs(3));
    }

    #[test]
    fn a_sheet_gives_each_chapter_its_length_and_each_speed_its_figure() {
        let texts = |text: &str| text.split('|').map(str::to_owned).collect::<Vec<_>>();
        let read = chapter(&texts("Chapter 1|12:01")).unwrap();
        assert_eq!((read.label.as_str(), read.duration_seconds), ("Chapter 1", Some(721)));
        assert!(chapter(&texts("Chapter 1")).is_none() && chapter(&texts("12:01")).is_none());
        assert_eq!((figure(&texts("0.5|x")), figure(&texts("1.0 x")), figure(&texts("Speed"))), (Some(50), Some(100), None));
    }
}
