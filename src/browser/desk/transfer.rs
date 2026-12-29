//! A purchased file's own tab. It is opened behind whatever is in front, used for a few
//! short steps and closed. Other tabs keep playing, and nothing here waits for a file to arrive.
use super::{Desk, file_menu, invalid, paged_library, reader::Obj, run};
use crate::browser::{
    TransferStep,
    stage::{FILES_LANE as LANE, stage},
};
use crate::integrations::SavedBooks;
use crate::purchases::{Selection, filename};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::{sleep, timeout};

impl Desk {
    /// One step of a transfer. The tab that was in front is put back after it.
    pub(in crate::browser) async fn transfer(&mut self, step: TransferStep, selection: &Selection, link: Option<&str>) -> io::Result<Value> {
        // Each tab's sound is told apart by when it began, so no tab is opened while another is starting.
        if self.must_wait(LANE) {
            return Ok(json!({"ok":true,"waiting":true}));
        }
        let (front, active) = {
            let mut stage = stage();
            (stage.showing().map(|tab| tab.obj.clone()), stage.active.replace(LANE.to_owned()))
        };
        let answer = self.transfer_step(step, selection, link).await;
        stage().active = active;
        self.frame += 1;
        if let Some(front) = front
            && self.tab_strip().await?.iter().any(|(seen, ..)| *seen == front)
        {
            self.show(&front).await?;
        }
        answer
    }

    async fn transfer_step(&mut self, step: TransferStep, selection: &Selection, link: Option<&str>) -> io::Result<Value> {
        let setup = selection.setup().ok_or_else(invalid)?;
        let name = || link.and_then(|link| filename(&setup, &selection.item, link)).ok_or_else(invalid);
        match step {
            TransferStep::Offer => self.offer(selection, &setup).await,
            TransferStep::Start => {
                name()?;
                self.land(link.ok_or_else(invalid)?).await?;
                Ok(json!({"ok":true,"size":self.size().await?}))
            }
            TransferStep::Receipt => {
                let file = name()?;
                let before = self.enter(LANE).await?;
                let found = file_menu::verify_receipt(self, selection, &file).await;
                self.shut_list(&before).await?;
                found.map(|()| json!({"ok":true}))
            }
            TransferStep::Cancel => {
                let before = self.enter(LANE).await?;
                let cleared = file_menu::clear_downloads(self).await;
                self.shut_list(&before).await?;
                self.finish().await?;
                cleared.map(|()| json!({"ok":true}))
            }
            TransferStep::Done => self.finish().await.map(|()| json!({"ok":true})),
            TransferStep::Hold => Ok(json!({"ok":true})),
        }
    }

    /// The edition's file link, read from its library page in the downloads' own tab.
    async fn offer(&mut self, selection: &Selection, setup: &SavedBooks) -> io::Result<Value> {
        self.open(&selection.library(setup)).await?;
        let mut read = false;
        for _ in 0..30 {
            match paged_library::download_link(self, setup, &selection.item, selection.page).await {
                Ok(Some(file)) => return Ok(json!({"ok":true,"link":file.link,"size":file.size})),
                // The page may still be filling in, so a missing book is looked for again.
                Ok(None) => read = true,
                Err(_) => {}
            }
            sleep(Duration::from_millis(300)).await;
        }
        if read { Ok(json!({"ok":true,"link":null})) } else { Err(invalid()) }
    }

    /// Hand the file's address to the browser. The tab it opens closes by itself once the site answers with a file.
    async fn land(&mut self, link: &str) -> io::Result<()> {
        let before: Vec<Obj> = self.tab_strip().await?.into_iter().map(|tab| tab.0).collect();
        if !timeout(Duration::from_secs(8), run(link)?.wait()).await??.success() {
            return Err(invalid());
        }
        let mut seen = false;
        for _ in 0..20 {
            sleep(Duration::from_millis(150)).await;
            let opened = self.tab_strip().await?.into_iter().map(|tab| tab.0).find(|tab| !before.contains(tab));
            if seen && opened.is_none() {
                break;
            }
            seen |= opened.is_some();
            self.landing = opened.or(self.landing.take());
        }
        Ok(())
    }

    /// The size the browser gives for a file that has just begun. It is only for show, so a browser that does not say is no fault.
    async fn size(&mut self) -> io::Result<Option<u64>> {
        let before = self.enter(LANE).await?;
        let size = file_menu::arriving_size(self).await.unwrap_or_default();
        self.shut_list(&before).await?;
        Ok(size)
    }

    /// Close the browser's own download list, which opens in a tab beside the one it was asked from.
    async fn shut_list(&mut self, before: &Obj) -> io::Result<()> {
        let list = self.tab_strip().await?.into_iter().find(|(tab, _, showing)| *showing && tab != before);
        if let Some((list, ..)) = list {
            self.shut(&list).await?;
        }
        Ok(())
    }

    /// Close what the transfer opened. A tab that has gone already is no fault.
    async fn finish(&mut self) -> io::Result<()> {
        let own = stage().of_lane(LANE).map(|tab| tab.obj.clone());
        for tab in self.landing.take().into_iter().chain(own) {
            self.shut(&tab).await?;
        }
        Ok(())
    }
}
