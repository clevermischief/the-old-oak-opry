//! A caller's first moments with a directly played title. Its sound starts at once, from
//! a session of its own that nobody else hears and that keeps nothing anywhere. A caller that
//! stays is promoted: its session becomes the listener's. One that leaves is forgotten.
use super::{Action, Feed, MOST, Request, Session, Sessions, Target, key};
use crate::{lock, trunk::Error};
use std::{sync::Arc, time::Duration};
use tokio::sync::OwnedSemaphorePermit;

/// A session of the caller's own while it is on trial. Dropped before it is kept, it ends at
/// once and nothing remains of it.
pub(crate) struct Trial {
    session: Arc<Session>,
    kept: bool,
    _place: OwnedSemaphorePermit,
}
impl Drop for Trial {
    fn drop(&mut self) {
        if !self.kept {
            let _ = self.session.apply(Action::Stop);
        }
    }
}

impl Sessions {
    /// Waits out a session for this listener's title that is closing, so that the next one
    /// reads the place it saved. A moment, and three seconds at most.
    pub(crate) async fn settled(&self, target: &Target) {
        for _ in 0..60 {
            let closing = lock(&self.active).get(&key(target)).is_some_and(|s| s.stopping());
            if !closing {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    /// The sound of this listener's title, if a listener's session is playing it. Joining
    /// changes nothing: the newcomer hears what the others hear.
    pub(crate) fn join(&self, target: &Target) -> Option<Feed> {
        let map = lock(&self.active);
        map.get(&key(target)).filter(|s| !s.stopping()).map(|s| s.feed())
    }
    /// Starts the title for one caller on trial. What its address asks of the title is done
    /// in its own session only.
    pub(crate) async fn trial(&self, target: Target, request: Option<Request>) -> Result<(Trial, Feed), Error> {
        let place = self.trials.clone().acquire_owned().await.map_err(|_| Error::Closed)?;
        let (session, feed) = self.begin(target, request.map(|asked| (asked, false)), false)?;
        Ok((Trial { session, kept: false, _place: place }, feed))
    }
    /// The caller stayed: its trial becomes the listener's session. False when it cannot,
    /// because the trial ended or another caller's session for the same listener and title
    /// got there first. The caller then joins that one.
    pub(crate) fn promote(&self, trial: &mut Trial) -> bool {
        let mut map = lock(&self.active);
        let key = key(&trial.session.target);
        if trial.session.stopping() || map.len() >= MOST || map.get(&key).is_some_and(|s| !s.stopping()) {
            return false;
        }
        map.insert(key, trial.session.clone());
        trial.session.kept.store(true, std::sync::atomic::Ordering::Relaxed);
        trial.kept = true;
        true
    }
}
