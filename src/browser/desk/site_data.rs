//! Use the same browser-owned controls a parent uses. Never ask for a cookie,
//! act on a partial match or use the button that clears all search results.
use super::{Desk, Obj, Shortcut, invalid};
use std::{io, time::Duration};
use tokio::time::{sleep, timeout};

const SETTINGS: &str = "chrome://settings/content/all?searchSubpage=";
const EMPTY: &str = "Total storage used by displayed sites: 0 B";

impl Desk {
    async fn settings(&self, address: &str) -> io::Result<Obj> {
        let target = self.reader.target().await?;
        target.page.filter(|_| target.address == address).ok_or_else(invalid)
    }

    async fn unique(&self, parent: &Obj, role: u32, name: &str) -> io::Result<Option<Obj>> {
        let mut found = None;
        let nodes = self.reader.matching(parent, &[], &[role], 128).await?;
        if nodes.len() == 128 {
            return Err(invalid());
        }
        for node in nodes {
            let label = self.reader.name(&node).await?;
            if label.split_whitespace().eq(name.split_whitespace()) && found.replace(node).is_some() {
                return Err(invalid());
            }
        }
        Ok(found)
    }

    async fn removed(&self, address: &str, row: &str) -> io::Result<bool> {
        let page = self.settings(address).await?;
        Ok(self.unique(&page, 83, "All sites").await?.is_some()
            && self.unique(&page, 116, EMPTY).await?.is_some()
            && self.reader.matching(&page, &[], &[16], 1).await?.is_empty()
            && self.unique(&page, 43, row).await?.is_none())
    }

    async fn confirm_site(&self, address: &str, site: &str) -> io::Result<()> {
        let question = format!("Delete site data and permissions for {site} and all sites under it?");
        loop {
            let page = self.settings(address).await?;
            if let Some(dialog) = self.unique(&page, 16, &question).await?
                && let Some(button) = self.unique(&dialog, 43, "Delete").await?
            {
                if self.settings(address).await? != page || !self.reader.act(&button).await? {
                    return Err(invalid());
                }
                return Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn clear(&mut self, site: &str) -> io::Result<()> {
        let address = format!("{SETTINGS}{site}");
        let row = format!("Delete site data and permissions for {site}");
        self.screen.focus_window()?;
        self.screen.shortcut(Shortcut::Address)?;
        self.screen.type_text(&address).await?;
        self.screen.key("Enter")?;
        tracing::debug!("site controls requested");
        let started = tokio::time::Instant::now();
        loop {
            sleep(Duration::from_millis(150)).await;
            let Ok(page) = self.settings(&address).await else { continue };
            if let Some(button) = self.unique(&page, 43, &row).await? {
                tracing::debug!("site controls located");
                if self.settings(&address).await? != page || !self.reader.act(&button).await? {
                    return Err(invalid());
                }
                break;
            }
            // An empty result while the settings page is loading is inconclusive.
            if started.elapsed() > Duration::from_secs(3) && self.removed(&address, &row).await? {
                sleep(Duration::from_secs(1)).await;
                return self.removed(&address, &row).await?.then_some(()).ok_or_else(invalid);
            }
        }
        self.finish_removal(&address, &row, site).await
    }

    async fn finish_removal(&self, address: &str, row: &str, site: &str) -> io::Result<()> {
        self.confirm_site(address, site).await?;
        tracing::debug!("site controls confirmed");
        loop {
            sleep(Duration::from_millis(200)).await;
            if self.removed(address, row).await? {
                tracing::debug!("site controls verified");
                return Ok(());
            }
        }
    }

    pub(in crate::browser) async fn forget_site(&mut self, site: &str) -> io::Result<()> {
        if !crate::browser::sites::valid_domain(site) {
            return Err(invalid());
        }
        timeout(Duration::from_secs(15), self.clear(site)).await?
    }

    pub(in crate::browser) async fn active_address(&self) -> Option<String> {
        Some(self.reader.target().await.ok()?.address)
    }
}
