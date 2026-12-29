//! The trunk's side of a purchased file's tab: each step waits until no title is starting
//! and no sync is reading, then takes the browser for a few seconds.
use super::{Gesture, ROOT, TransferStep, link, stage};
use crate::{purchases::Selection, trunk::Trunk};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, sleep};

/// How long a step waits for its turn at the browser.
const PATIENCE: Duration = Duration::from_secs(600);

/// None: the browser did not do it.
pub(crate) async fn step(trunk: &Trunk, step: TransferStep, selection: &Selection, link: Option<&str>) -> Option<Value> {
    let socket = format!("{}|{}", std::env::var("OPRY_BROWSER_SOCKET").ok()?, stage::FILES_LANE);
    let message = json!({"view": Gesture::Transfer { step, selection: selection.clone(), link: link.map(str::to_owned) }});
    if matches!(step, TransferStep::Hold) {
        return link::request(&socket, &message).await.ok().filter(|answer| answer["ok"] == true);
    }
    let navigation = trunk.browser_navigation(ROOT).ok()?;
    let until = Instant::now() + PATIENCE;
    while Instant::now() < until {
        if trunk.browser_settled() {
            let _page = navigation.write().await;
            let answer = match link::request(&socket, &message).await {
                Ok(answer) if answer["ok"] == true => answer,
                Ok(_) => {
                    tracing::warn!(?step, "purchased file browser step refused");
                    return None;
                }
                Err(_) => {
                    tracing::warn!(?step, "purchased file browser step unreachable");
                    return None;
                }
            };
            if answer["waiting"] != true {
                return Some(answer);
            }
        }
        sleep(Duration::from_millis(500)).await;
    }
    None
}
