//! Periodic background sync for parent-configured direct personal servers (Audiobookshelf & Subsonic).
//! Never touches active playback streams and logs only aggregate counts (no titles, keys or URLs).

use std::time::{Duration, Instant};

use crate::trunk::Trunk;

/// Syncs every connected direct account (audiobooks and music), waiting for the inventory lock.
pub(crate) async fn sync_all_direct(trunk: &Trunk) -> (usize, usize) {
    let _sync = trunk.direct_sessions().inventory.lock().await;
    run_pass(trunk).await
}

async fn sync_all_if_idle(trunk: &Trunk) -> Option<(usize, usize)> {
    let _sync = trunk.direct_sessions().inventory.try_lock().ok()?;
    // Saving a refreshed account can stall browser audio. Yield even if a speaker
    // arrives while a server is answering. Completed accounts stay committed and
    // None leaves the pass due again at the next minute check.
    tokio::select! {
        biased;
        () = trunk.wait_for_browser_listener() => None,
        result = run_pass(trunk) => Some(result),
    }
}

async fn run_pass(trunk: &Trunk) -> (usize, usize) {
    let accounts = trunk.direct_accounts();
    let (mut synced, mut failed) = (0, 0);
    for (id, _) in accounts {
        match super::routes::sync_one(trunk, &id).await {
            Ok(_) => synced += 1,
            Err(_) => failed += 1,
        }
    }
    (synced, failed)
}

/// Runs in the background for the lifetime of the trunk, waking every 60 seconds so changes made
/// from a phone in Settings take effect without restarting Opry.
pub(crate) async fn run(trunk: Trunk) {
    let mut last_run: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let minutes = trunk.direct_sync_minutes();
        if minutes == 0 {
            continue;
        }
        let interval = Duration::from_secs(u64::from(minutes) * 60);
        if last_run.is_some_and(|at| at.elapsed() < interval) {
            continue;
        }
        if trunk.direct_accounts().is_empty() {
            last_run = Some(Instant::now());
            continue;
        }
        if let Some((synced, failed)) = sync_all_if_idle(&trunk).await {
            last_run = Some(Instant::now());
            tracing::info!(synced, failed, "periodic direct library sync finished");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Kind;
    use crate::trunk::{Arrival, Delivery, Guest, Options, SystemClock};
    use std::sync::Arc;

    #[tokio::test(start_paused = true)]
    async fn scheduled_sync_yields_to_a_browser_listener_until_the_last_one_leaves() {
        let trunk = Trunk::new(Options {
            state: Default::default(),
            save: Box::new(|_| Ok(())),
            encoder: Arc::new(|_| Err(std::io::Error::other("no encoder in this test"))),
            decoder: crate::encode::no_decoder(),
            timings: Default::default(),
            public_url: String::new(),
            clock: Arc::new(SystemClock),
            activity_days: 0,
            browser_streams: 2,
        });
        let root = trunk.add_root("Second browser", Kind::Browser, None).unwrap().id;
        let address = trunk.add_branch(&root, "card").unwrap().address;
        let listen = || {
            let guest = Guest { from: "10.0.0.7", said: "", arrival: Arrival::Title, delivery: Delivery::new(crate::encode::Format::Flac, None) };
            trunk.attach_guest(address.rsplit('/').next().unwrap(), guest).unwrap()
        };
        assert_eq!(sync_all_if_idle(&trunk).await, Some((0, 0)));
        let waiting = trunk.wait_for_browser_listener();
        tokio::pin!(waiting);
        assert!(tokio::time::timeout(Duration::from_secs(1), &mut waiting).await.is_err());
        let first = listen();
        tokio::time::timeout(Duration::from_secs(1), waiting).await.unwrap();
        let second = listen();
        assert_eq!(sync_all_if_idle(&trunk).await, None);
        drop(first);
        assert_eq!(sync_all_if_idle(&trunk).await, None);
        drop(second);
        assert_eq!(sync_all_if_idle(&trunk).await, Some((0, 0)));
    }
}
