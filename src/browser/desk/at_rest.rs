//! Bring a picture into view and take it only once it has come to rest. The browser draws a moved page at
//! once but tells a screen reader where things now are up to half a second later. A picture taken in
//! between shows whatever the page has put in its old place, such as another book's cover.
use super::{
    Screen,
    details::{thumbnail, valid_thumbnail},
    reader::{Obj, Reader},
    screen::Rect,
};
use std::time::Duration;
use tokio::time::sleep;

const LOOK: Duration = Duration::from_millis(100);
/// Looks in a row that must find the picture in one place. Longer than the browser's delay in telling.
const STILL: usize = 7;
const LOOKS: usize = 30;
const HIT_SETTLE: Duration = Duration::from_millis(50);

/// Chrome answers the first hit at a negative-margin edge from an approximate box and resolves the real hit asynchronously.
pub(super) async fn hit(reader: &Reader, (page, node): (&Obj, &Obj), (area, (x, y)): (Rect, (i32, i32)), retry: bool) -> std::io::Result<(bool, u32)> {
    for attempt in 0..if retry { 3 } else { 1 } {
        if attempt > 0 {
            sleep(HIT_SETTLE).await;
        }
        let hit: Obj = reader.ask(page, "org.a11y.atspi.Component", "GetAccessibleAtPoint", &(x, y, 0u32)).await?;
        let own = super::details::same_image(reader, &hit, node, area).await?;
        if own || !retry || attempt == 2 {
            return Ok((own, reader.role(&hit).await.unwrap_or(0)));
        }
    }
    Ok((false, 0))
}

/// `settled` says that nothing on the page has moved since it was last found at rest.
pub(super) async fn picture(reader: &Reader, screen: &Screen, node: &Obj, (view, settled): (Rect, bool)) -> Option<String> {
    let mut seen = valid_thumbnail(reader.area(node).await.ok()?, view, screen.size());
    if seen
        && settled
        && let Some(cover) = thumbnail(reader, screen, node, view, true).await
    {
        return Some(cover);
    }
    // What is already in view is not moved unless something lies over it there.
    for _ in 0..2 {
        if !seen {
            bring(reader, node, view).await?;
        }
        if rest(reader, screen, node, view).await
            && let Some(cover) = thumbnail(reader, screen, node, view, true).await
        {
            return Some(cover);
        }
        seen = false;
    }
    None
}

/// A quarter of the way down clears a bar that a page keeps at its top, and shows what follows the picture.
async fn bring(reader: &Reader, node: &Obj, view: Rect) -> Option<()> {
    let at = reader.area(node).await.ok()?;
    let place = (0u32, at.x, view.y + view.h / 4);
    reader.ask::<_, bool>(node, "org.a11y.atspi.Component", "ScrollToPoint", &place).await.ok()?.then_some(())
}

async fn rest(reader: &Reader, screen: &Screen, node: &Obj, view: Rect) -> bool {
    let (mut last, mut still) = (None, 0);
    for _ in 0..LOOKS {
        let area = reader.area(node).await.ok().filter(|area| valid_thumbnail(*area, view, screen.size()));
        still = if area.is_some() && area == last { still + 1 } else { 0 };
        if still == STILL {
            return true;
        }
        last = area;
        sleep(LOOK).await;
    }
    false
}
