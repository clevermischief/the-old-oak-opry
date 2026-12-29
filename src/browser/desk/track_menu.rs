//! Read a virtualized contents or speed list without changing the selected recording.
use super::{
    Desk,
    catalog::nodes,
    music,
    reader::{Obj, Target},
    shop_sheets, track_player,
};
use crate::{browser::cdp::invalid, integrations::SavedBooks, store::ChapterEntry};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, time::Duration};
use tokio::time::sleep;

async fn dialog(desk: &Desk, page: &Obj) -> io::Result<Option<Obj>> {
    let found = nodes(&desk.reader, page, &[16]).await?;
    match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one.clone())),
        _ => Err(invalid()),
    }
}
pub(super) async fn owned(desk: &Desk, target: &Target) -> io::Result<()> {
    let now = desk.reader.target().await?;
    if now.page == target.page && now.address == target.address && desk.reader.own_tab().await? { Ok(()) } else { Err(invalid()) }
}
async fn open(desk: &Desk, target: &Target, label: &str) -> io::Result<Obj> {
    let reader = &desk.reader;
    let page = target.page.as_ref().ok_or_else(invalid)?;
    if dialog(desk, page).await?.is_some() {
        // An earlier read may have been cut short with its dialog open.
        dismiss(desk, target).await?;
    }
    track_player::button(reader, target, label).await?;
    let result = open_list(desk, target, page).await;
    if result.is_err() {
        dismiss(desk, target).await?;
    }
    result
}
async fn open_list(desk: &Desk, target: &Target, page: &Obj) -> io::Result<Obj> {
    let reader = &desk.reader;
    let mut scope = None;
    for _ in 0..12 {
        sleep(Duration::from_millis(100)).await;
        scope = dialog(desk, page).await?;
        if scope.is_some() {
            break;
        }
    }
    let combo = choice_box(desk, &scope.ok_or_else(invalid)?).await?;
    // The list can open in a layer of its own, outside the dialog that asked for it.
    let before = nodes(reader, page, LISTS).await?;
    owned(desk, target).await?;
    if reader.act(&combo).await.unwrap_or(false)
        && let Some(list) = opened(desk, page, &before).await?
    {
        return Ok(list);
    }
    owned(desk, target).await?;
    let area = reader.area(&combo).await?;
    if area.within(desk.screen.size()) != Some(area) || area.w <= 0 || area.h <= 0 {
        return Err(invalid());
    }
    desk.screen.click(area.centre())?;
    opened(desk, page, &before).await?.ok_or_else(invalid)
}

/// A list, or a list of choices.
const LISTS: &[u32] = &[31, 98];

/// The dialog's one choice. A player may build it as a box that holds a second one for typing.
async fn choice_box(desk: &Desk, scope: &Obj) -> io::Result<Obj> {
    let boxes = nodes(&desk.reader, scope, &[11]).await?;
    let (outer, inner) = boxes.split_first().ok_or_else(invalid)?;
    for each in inner {
        if !super::book_player::contains(&desk.reader, outer, each.clone()).await? {
            return Err(invalid());
        }
    }
    Ok(outer.clone())
}

/// The one list that was not on the page before.
async fn opened(desk: &Desk, page: &Obj, before: &[Obj]) -> io::Result<Option<Obj>> {
    for _ in 0..12 {
        sleep(Duration::from_millis(100)).await;
        let lists = nodes(&desk.reader, page, LISTS).await?;
        let mut fresh = lists.into_iter().filter(|list| !before.contains(list));
        match (fresh.next(), fresh.next()) {
            (Some(list), None) => return Ok(Some(list)),
            (None, _) => {}
            _ => return Err(invalid()),
        }
    }
    Ok(None)
}

async fn dismiss(desk: &Desk, target: &Target) -> io::Result<()> {
    let page = target.page.as_ref().ok_or_else(invalid)?;
    // The first press can close the list alone, and a dialog takes a moment to fade away.
    for look in 0..20 {
        owned(desk, target).await?;
        if dialog(desk, page).await?.is_none() {
            return Ok(());
        }
        if look % 5 == 0 {
            desk.screen.key("Escape")?;
        }
        sleep(Duration::from_millis(140)).await;
    }
    Err(invalid())
}
struct Choice {
    number: usize,
    label: String,
}
async fn entries(desk: &Desk, target: &Target, list: &Obj, pick: Option<Choice>) -> io::Result<Vec<String>> {
    let reader = &desk.reader;
    let mut known = BTreeMap::new();
    let mut expected = None;
    let mut visited = std::collections::BTreeSet::new();
    for _ in 0..180 {
        owned(desk, target).await?;
        let rows = nodes(reader, list, &[32]).await?;
        let mut window = BTreeMap::new();
        for row in rows {
            let attrs = music::attrs(reader, &row).await?;
            let n = attrs.get("posinset").and_then(|s| s.parse::<usize>().ok()).ok_or_else(invalid)?;
            let total = attrs.get("setsize").and_then(|s| s.parse::<usize>().ok()).ok_or_else(invalid)?;
            if !(1..=2048).contains(&total) || !(1..=total).contains(&n) || expected.replace(total).is_some_and(|s| s != total) {
                return Err(invalid());
            }
            let label = reader.name(&row).await?;
            if label.is_empty() || label.len() > 512 || known.insert(n, label.clone()).is_some_and(|s| s != label) {
                return Err(invalid());
            }
            if let Some(choice) = &pick
                && n == choice.number
            {
                if label != choice.label || !reader.act(&row).await? {
                    return Err(invalid());
                }
                return Ok(vec![label]);
            }
            window.insert(n, row);
        }
        if pick.is_none() && expected == Some(known.len()) {
            return Ok(known.into_values().collect());
        }
        let (&first, head) = window.first_key_value().ok_or_else(invalid)?;
        let (&last, tail) = window.last_key_value().ok_or_else(invalid)?;
        let need = pick.as_ref().map(|choice| choice.number).or_else(|| (1..=expected?).find(|n| !known.contains_key(n))).ok_or_else(invalid)?;
        if !visited.insert((first, last, need)) {
            return Err(invalid());
        }
        music::scroll(reader, if need < first { head } else { tail }).await?;
    }
    Err(invalid())
}
async fn tracks(desk: &Desk, target: &Target, label: &str, pick: Option<Choice>) -> io::Result<Vec<String>> {
    let list = open(desk, target, label).await?;
    let answer = entries(desk, target, &list, pick).await;
    dismiss(desk, target).await?;
    answer
}
pub(super) async fn contents(desk: &Desk, target: &Target, title: &str, setup: &SavedBooks) -> io::Result<Value> {
    if setup.shop().is_some() {
        return shop_sheets::contents(desk, target, title, setup).await;
    }
    track_player::identified(&desk.reader, target, title, setup).await?;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let rows = tracks(desk, target, &labels.tracks, None).await?;
    let list: Vec<_> = rows.into_iter().map(|label| ChapterEntry { label, duration_seconds: None, finished: false }).collect();
    Ok(json!({"ok":true,"chapter_list":list}))
}
/// What the player says once it shows the change. The page can be half a second late in telling.
async fn settled(desk: &Desk, target: &Target, (title, setup): (&str, &SavedBooks), shown: impl Fn(&Value) -> bool) -> io::Result<Value> {
    for _ in 0..12 {
        if let Ok(now) = track_player::report(&desk.reader, target, title, setup).await
            && shown(&now)
        {
            return Ok(now);
        }
        sleep(Duration::from_millis(180)).await;
    }
    Err(invalid())
}
pub(super) async fn choose(desk: &Desk, target: &Target, title: &str, setup: &SavedBooks, pick: (usize, &str)) -> io::Result<Value> {
    if setup.shop().is_some() {
        return shop_sheets::choose(desk, target, title, setup, pick).await;
    }
    let before = track_player::report(&desk.reader, target, title, setup).await?;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    tracks(desk, target, &labels.tracks, Some(Choice { number: pick.0, label: pick.1.to_owned() })).await?;
    settled(desk, target, (title, setup), |now| now["chapter"] == pick.1 && now["playing"] == before["playing"]).await?;
    Ok(json!({"ok":true,"confirmed":true}))
}
pub(super) async fn speed(desk: &Desk, target: &Target, title: &str, setup: &SavedBooks, wanted: Option<u16>) -> io::Result<Value> {
    if setup.shop().is_some() {
        return shop_sheets::speed(desk, target, title, setup, wanted).await;
    }
    let before = track_player::report(&desk.reader, target, title, setup).await?;
    let labels = setup.paged.as_ref().ok_or_else(invalid)?;
    let list = open(desk, target, &labels.speed).await?;
    let result = speed_choices(desk, target, &list, wanted).await;
    dismiss(desk, target).await?;
    let choices = result?;
    if wanted.is_some_and(|n| !choices.contains(&n)) {
        return Ok(json!({"ok":true,"outside":true}));
    }
    let took = |now: &Value| wanted.is_none_or(|n| now["speed_percent"] == n) && before["playing"] == now["playing"];
    let after = settled(desk, target, (title, setup), took).await?;
    Ok(json!({"ok":true,"percent":after["speed_percent"],"choices":choices}))
}
async fn speed_choices(desk: &Desk, target: &Target, list: &Obj, wanted: Option<u16>) -> io::Result<Vec<u16>> {
    let mut choices = Vec::new();
    let mut selected = None;
    for row in nodes(&desk.reader, list, &[32]).await? {
        let n = track_player::rate(&desk.reader.name(&row).await?).ok_or_else(invalid)?;
        if choices.contains(&n) {
            return Err(invalid());
        }
        choices.push(n);
        if Some(n) == wanted {
            selected = Some(row)
        }
    }
    owned(desk, target).await?;
    if choices.is_empty() {
        return Err(invalid());
    }
    if let Some(row) = selected
        && !desk.reader.act(&row).await?
    {
        return Err(invalid());
    }
    Ok(choices)
}
