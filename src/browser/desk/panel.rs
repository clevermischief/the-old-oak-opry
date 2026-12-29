//! The browser's own media panel: one item for each tab that plays, with that tab's Pause
//! and Play. It is how one tab among several is paused or started, and how a tab becomes the one
//! the media keys reach. Opry presses what a person would press, and nothing on the page.
use super::Desk;
use super::reader::{Obj, unless_gone};
use crate::browser::{cdp::invalid, native, stage::stage};
use std::{io, time::Duration};
use tokio::time::sleep;

const BUTTON: u32 = 43;
const LIST_ITEM: u32 = 32;
const OPENER: &str = "Control your music, videos, and more";
const PANEL: &str = "Global Media Controls";
/// The toolbar comes before the page, so its button is among the first.
const MOST_BUTTONS: i32 = 120;
const MOST_ITEMS: usize = 12;

impl Desk {
    async fn panel(&self) -> io::Result<Option<Obj>> {
        let app = self.reader.app().await?;
        for child in self.reader.children(&app).await? {
            if unless_gone(self.reader.name(&child).await)?.as_deref() == Some(PANEL) {
                return Ok(Some(child));
            }
        }
        Ok(None)
    }

    async fn open_panel(&self) -> io::Result<Option<Obj>> {
        if let Some(panel) = self.panel().await? {
            return Ok(Some(panel));
        }
        let frame = self.reader.target().await?.frame;
        let mut opener = None;
        for button in self.reader.matching(&frame, &[], &[BUTTON], MOST_BUTTONS).await? {
            if unless_gone(self.reader.name(&button).await)?.as_deref() == Some(OPENER) {
                opener = Some(button);
                break;
            }
        }
        // The browser shows the button only once some tab has something to play.
        let Some(opener) = opener else { return Ok(None) };
        if !self.reader.act(&opener).await? {
            return Err(invalid());
        }
        for _ in 0..15 {
            sleep(Duration::from_millis(100)).await;
            if let Some(panel) = self.panel().await? {
                return Ok(Some(panel));
            }
        }
        // The button can outlast the last thing there was to play. Then there is no panel, and nothing to press in it.
        Ok(None)
    }

    /// The panel's items, each with its title. Two items with one title cannot be told apart, so only the first is kept.
    async fn panel_items(&self) -> io::Result<Vec<(Obj, String)>> {
        let Some(panel) = self.open_panel().await? else { return Ok(Vec::new()) };
        let mut items: Vec<(Obj, String)> = Vec::new();
        for item in self.reader.matching(&panel, &[], &[LIST_ITEM], 0).await? {
            if let Some(title) = unless_gone(self.reader.name(&item).await)?
                && !items.iter().any(|(_, seen)| *seen == title)
            {
                items.push((item, title));
            }
        }
        Ok(items)
    }

    pub(super) async fn close_panel(&self) -> io::Result<()> {
        if self.panel().await?.is_some() {
            self.screen.key("Escape")?;
            sleep(Duration::from_millis(150)).await;
        }
        Ok(())
    }

    /// The title of the panel item that is this tab's. Activating an item shows its tab, and that is the proof.
    async fn item_of(&self, tab: &Obj) -> io::Result<Option<String>> {
        let hint = stage().tabs.iter().find(|seen| seen.obj == *tab).map(|seen| seen.title.clone()).unwrap_or_default();
        let mut titles: Vec<String> = self.panel_items().await?.into_iter().map(|(_, title)| title).collect();
        titles.sort_by_key(|title| !(hint.contains(title.as_str()) || title.contains(hint.as_str())));
        let only = titles.len() == 1;
        for title in titles.into_iter().take(MOST_ITEMS) {
            let Some((item, _)) = self.panel_items().await?.into_iter().find(|(_, seen)| *seen == title) else { continue };
            if !self.reader.act(&item).await? {
                continue;
            }
            sleep(Duration::from_millis(350)).await;
            if self.showing(tab).await? {
                return Ok(Some(title));
            }
            if only {
                break;
            }
        }
        self.show(tab).await?;
        Ok(None)
    }

    async fn press_item(&self, title: &str, label: &str) -> io::Result<bool> {
        let Some((item, _)) = self.panel_items().await?.into_iter().find(|(_, seen)| seen == title) else { return Ok(false) };
        for button in self.reader.matching(&item, &[], &[BUTTON], 0).await? {
            if unless_gone(self.reader.name(&button).await)?.as_deref() == Some(label) {
                return self.reader.act(&button).await;
            }
        }
        Ok(false)
    }

    /// Press this tab's own Pause or Play. False when the tab has nothing to play or pause.
    pub(super) async fn tab_media(&self, tab: &Obj, play: bool) -> io::Result<bool> {
        let Some(title) = self.item_of(tab).await? else {
            self.close_panel().await?;
            return Ok(false);
        };
        let pressed = self.press_item(&title, if play { "Play" } else { "Pause" }).await?;
        self.close_panel().await?;
        if pressed
            && !play
            && let Some(seen) = stage().tabs.iter_mut().find(|seen| seen.obj == *tab)
        {
            seen.asked_pause = Some(std::time::Instant::now());
        }
        Ok(pressed)
    }

    /// Press one thing on a tab's item, then the other as soon as the button has changed its name,
    /// so that the tab is never left in the other state.
    async fn press_both(&self, title: &str, first: &str, second: &str) -> io::Result<bool> {
        if !self.press_item(title, first).await? {
            return Ok(false);
        }
        for _ in 0..25 {
            sleep(Duration::from_millis(120)).await;
            if self.press_item(title, second).await? {
                sleep(Duration::from_millis(250)).await;
                return Ok(true);
            }
        }
        tracing::warn!("a tab's media button did not change after it was pressed");
        Ok(false)
    }

    /// Make this tab the one the media keys reach: press its Pause and Play, or its Play and
    /// Pause, and note the media player's name for it. Its sound is held back meanwhile.
    pub(super) async fn reach(&self, tab: &Obj) -> io::Result<bool> {
        let hold = |held: bool| {
            if let Some(seen) = stage().tabs.iter_mut().find(|seen| seen.obj == *tab) {
                seen.held = held;
            }
        };
        let audible = stage().tabs.iter().any(|seen| seen.obj == *tab && seen.audible);
        let Some(title) = self.item_of(tab).await? else {
            self.close_panel().await?;
            return Ok(false);
        };
        hold(!audible);
        let (first, second) = if audible { ("Pause", "Play") } else { ("Play", "Pause") };
        let done = self.press_both(&title, first, second).await;
        hold(false);
        self.close_panel().await?;
        let track = if done? { native::track().await } else { None };
        if let Some(track) = &track {
            // The name is this tab's now, whichever tab it was thought to be.
            for seen in &mut stage().tabs {
                if seen.obj == *tab {
                    seen.track = Some(track.clone());
                } else if seen.track.as_ref() == Some(track) {
                    seen.track = None;
                }
            }
        }
        tracing::info!(reached = track.is_some(), "a tab was made the one the media keys reach");
        Ok(track.is_some())
    }
}
