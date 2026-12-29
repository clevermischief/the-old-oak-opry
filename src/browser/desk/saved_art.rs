//! Artwork must belong to an accessible image inside the identified item.
use super::{
    Desk, details,
    reader::{Obj, Reader, Target},
    saved_player::named,
    screen::Rect,
};

async fn square(desk: &Desk, scope: &Obj, minimum: i32) -> Option<Obj> {
    let reader = &desk.reader;
    let mut candidates = Vec::new();
    for image in reader.matching(scope, &[], &[27], 12).await.ok()? {
        let area = reader.area(&image).await.ok()?;
        if area.w >= minimum && area.w.abs_diff(area.h) <= 1 {
            candidates.push(image);
        }
    }
    let [image] = candidates.as_slice() else { return None };
    Some(image.clone())
}

async fn point(reader: &Reader, scope: &Obj, (x, y): (i32, i32)) -> Option<Obj> {
    reader.ask(scope, "org.a11y.atspi.Component", "GetAccessibleAtPoint", &(x, y, 0u32)).await.ok()
}

async fn is_empty_overlay(reader: &Reader, hit: &Obj, overlay: Option<&str>) -> Option<bool> {
    let Some(id) = overlay else { return Some(false) };
    Some(
        reader.role(hit).await.ok()? == 85
            && super::music::attrs(reader, hit).await.ok()?.get("id").is_some_and(|found| found == id)
            && reader.children(hit).await.ok()?.is_empty(),
    )
}

async fn check_cover(reader: &Reader, page: &Obj, (owner, overlay): (&Obj, Option<&str>), image: &Obj) -> Option<()> {
    let area = reader.area(image).await.ok()?;
    for (dx, dy) in [(6, 6), (area.w - 7, area.h - 7), (area.w / 2, area.h / 2)] {
        let hit = point(reader, page, (area.x + dx, area.y + dy)).await?;
        // A document-wide, empty popover layer can intercept the accessible hit without painting.
        // The image's rectangle was already verified to lie inside the card or header that owns it.
        if !super::book_player::contains(reader, owner, hit.clone()).await.ok()? && !is_empty_overlay(reader, &hit, overlay).await? {
            return None;
        }
    }
    Some(())
}

async fn capture(desk: &Desk, start: &Target, owner: &Obj, image: &Obj, (viewport, overlay): (Rect, Option<&str>)) -> Option<String> {
    let reader = &desk.reader;
    let area = reader.area(image).await.ok()?;
    for view in [reader.area(owner).await.ok()?, viewport, start.area] {
        if !details::valid_thumbnail(area, view, desk.screen.size()) {
            return None;
        }
    }
    check_cover(reader, start.page.as_ref()?, (owner, overlay), image).await?;
    let cover = details::encode_crop(&desk.screen, area, true).await?;
    (reader.area(image).await.ok()? == area).then_some(cover)
}

pub(super) async fn card(desk: &Desk, start: &Target, grid: &Obj, row: &Obj, overlay: Option<&str>) -> Option<String> {
    let reader = &desk.reader;
    let viewport = reader.area(&reader.parent(grid).await.ok()?).await.ok()?;
    let image = square(desk, row, 100).await?;
    capture(desk, start, row, &image, (viewport, overlay)).await
}

async fn music_page(desk: &Desk, start: &Target, title: &str, overlay: Option<&str>) -> Option<String> {
    let reader = &desk.reader;
    let main = super::music::main(reader, start, title).await.ok()?;
    let heading = named(reader, &main, 83, title).await.ok()??;
    let mut header = heading;
    // An owned playlist wraps its title in an edit-details button inside the header.
    for _ in 0..2 {
        header = reader.parent(&header).await.ok()?;
        if header == main {
            break;
        }
        if let Some(image) = square(desk, &header, 120).await {
            return capture(desk, start, &header, &image, (start.area, overlay)).await;
        }
    }
    None
}

pub(super) async fn read_music(desk: &Desk, start: &Target, title: &str, overlay: Option<&str>) -> std::io::Result<serde_json::Value> {
    use crate::{
        browser::cdp::invalid,
        store::{BookDetails, CoverSource},
    };
    desk.screen.move_pointer((start.area.x + start.area.w - 4, start.area.y + 4))?;
    let main = super::music::main(&desk.reader, start, title).await?;
    let seconds = super::music::summary(&desk.reader, &main, title).await?.seconds;
    let cover = music_page(desk, start, title, overlay).await;
    if cover.is_none() && seconds.is_none() {
        return Err(invalid());
    }
    let end = desk.reader.target().await?;
    if end.address != start.address || end.page != start.page || !desk.reader.own_tab().await? {
        return Err(invalid());
    }
    let details =
        BookDetails { cover_source: cover.as_ref().map(|_| CoverSource::Page), cover, seconds, approximate: seconds.is_some(), ..BookDetails::default() };
    Ok(serde_json::json!({"ok":true,"details":details}))
}
