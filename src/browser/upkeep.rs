//! Once a day, and when there is a reason, Opry reads each library that has pages again by itself. That is how it
//! notices that a site has signed the household browser out, and that a parent has signed in again.
use super::{Door, Sockets, shelf};
use crate::{
    stamp::Stamp,
    trunk::{Trunk, synced::LastSync},
};
use std::time::Duration;

const DAY: i64 = 24 * 3600;
/// After a title did not start. Sites have bad minutes, and each reading opens their pages.
const DOUBT: i64 = 15 * 60;
/// How long after a parent last looked at the browser it is theirs.
const PARENT: i64 = 60;

/// Whether to read a library now. One that a parent never synced is left alone.
fn due(last: LastSync, doubted: bool, viewed: Option<Stamp>, now: Stamp) -> bool {
    let Some(tried) = last.synced_at.max(last.failed_at) else { return false };
    if viewed.is_some_and(|at| now.0 - at.0 < PARENT) {
        return false;
    }
    let since = now.0 - tried.0;
    // Someone looked at the browser after a sync failed, so what it missed may be there now.
    // Stamps have whole-second precision. A parent can return in the same second as
    // the failure. The minute above still protects their sign-in and bounds retries.
    let back = last.failed_at.is_some() && viewed.is_some_and(|at| at >= tried);
    back || since >= DAY || (doubted && since >= DOUBT)
}

pub(crate) async fn run(trunk: Trunk, sockets: Sockets) {
    let door = Door::primary(trunk.clone(), sockets.clone());
    #[cfg(unix)]
    let mut privacy = tokio::task::JoinSet::new();
    #[cfg(unix)]
    for pool in sockets.pools() {
        if let Ok(pool) = door.for_root(&pool.primary_root()) {
            privacy.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    let _ = super::sites::maintain(&pool).await;
                }
            });
        }
    }
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        for pool in sockets.pools() {
            let Ok(door) = door.for_root(&pool.primary_root()) else { continue };
            if !trunk.browser_quiet_for(&door.home) || trunk.idle_library_token(&door.home).is_err() {
                continue;
            }
            let paged = crate::integrations::built_in().iter().filter_map(|built| Some((built.id, built.books().filter(|books| books.paged.is_some())?)));
            for (id, setup) in paged.filter(|(id, _)| trunk.books_installed_for(&door.home, id)) {
                let name = crate::trunk::synced::shelf(&door.home, id);
                if due(trunk.last_sync(&name), trunk.doubted(&name), door.shelf.last_view(&door.home), trunk.now()) && shelf::begin(&door, id, setup).is_ok() {
                    tracing::info!("a library is read again without being asked");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_is_read_daily_after_a_sign_in_and_after_a_title_that_did_not_start() {
        let at = |seconds: i64| Some(Stamp(seconds));
        let last = |synced_at, failed_at, signed_out| LastSync { synced_at, failed_at, signed_out };
        let (never, fine, out) = (LastSync::default(), last(at(1000), None, false), last(at(10), at(1000), true));
        assert!(!due(never, true, None, Stamp(9_999_999)), "a parent has not synced it yet");
        assert!(!due(fine, false, None, Stamp(1000 + DAY - 1)));
        assert!(due(fine, false, None, Stamp(1000 + DAY)));
        assert!(!due(fine, true, None, Stamp(1000 + DOUBT - 1)));
        assert!(due(fine, true, None, Stamp(1000 + DOUBT)));
        assert!(!due(fine, true, at(1000 + DOUBT - 5), Stamp(1000 + DOUBT)), "a parent is using the browser");
        assert!(!due(out, false, at(900), Stamp(5000)), "nobody has looked at the browser since");
        assert!(!due(out, false, at(1000), Stamp(1000 + PARENT - 1)));
        assert!(due(out, false, at(1000), Stamp(1000 + PARENT)), "the parent returned in the same second");
        assert!(!due(out, false, at(1100), Stamp(1100 + PARENT - 1)), "they may still be signing in");
        assert!(due(out, false, at(1100), Stamp(1100 + PARENT)));
    }
}
