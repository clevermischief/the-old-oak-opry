//! The browser's own tab strip, as a screen reader is told it. Read only.
use super::reader::{DOCUMENT, Obj, PAGE_TAB, Reader, SELECTED, has, unless_gone};
use crate::browser::{cdp::invalid, stage::stage};
use std::{collections::HashSet, io};

const TAB_LIST: u32 = 38;

impl Reader {
    /// The strip of the newest browser window. A page can hold tab lists of its own; those are not it.
    pub(in crate::browser) async fn tab_list(&self) -> io::Result<Obj> {
        let frame = self.target().await?.frame;
        let mut inside = HashSet::new();
        for page in self.matching(&frame, &[], &[DOCUMENT], 0).await? {
            inside.extend(self.matching(&page, &[], &[TAB_LIST], 0).await?);
        }
        for list in self.matching(&frame, &[], &[TAB_LIST], 0).await? {
            if !inside.contains(&list) && !self.children(&list).await?.is_empty() {
                return Ok(list);
            }
        }
        Err(invalid())
    }

    /// Whether the page showing is the tab of the lane being acted on. What is read from the
    /// page, or pressed on it, is then that lane's and no other's.
    pub(super) async fn own_tab(&self) -> io::Result<bool> {
        let tab = {
            let mut stage = stage();
            let lane = stage.active.clone();
            lane.and_then(|lane| stage.of_lane(&lane).map(|tab| tab.obj.clone()))
        };
        let Some(tab) = tab else { return Ok(false) };
        Ok(unless_gone(self.state(&tab).await)?.is_some_and(|state| has(&state, SELECTED)))
    }

    /// Each tab in order: the tab, its label and whether it is the one showing.
    pub(in crate::browser) async fn strip(&self, list: &Obj) -> io::Result<Vec<(Obj, String, bool)>> {
        let mut tabs = Vec::new();
        for tab in self.children(list).await? {
            if unless_gone(self.role(&tab).await)? != Some(PAGE_TAB) {
                continue;
            }
            let (Some(label), Some(state)) = (unless_gone(self.name(&tab).await)?, unless_gone(self.state(&tab).await)?) else { continue };
            tabs.push((tab, label, has(&state, SELECTED)));
        }
        Ok(tabs)
    }
}
