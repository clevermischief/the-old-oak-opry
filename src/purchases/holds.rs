use super::{Selection, Standing, progress::Arrived};
use crate::{
    direct::files::{Refusal, Timeline},
    lock,
    trunk::{Trunk, downloads::DownloadState},
};
use axum::body::Body;
use futures_util::{StreamExt, stream};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Key = (String, String);
type Slots = Arc<Mutex<BTreeMap<Key, Slot>>>;
const TTL: Duration = Duration::from_secs(300);
/// The most originals held at once, the one being fetched included. The rest wait their turn.
const MOST_HELD: usize = 3;
/// The most titles in hand at once, waiting ones included.
const MOST_ASKED: usize = 100;

#[derive(Clone, Default)]
pub(crate) struct Holds(Slots);

struct Slot {
    selected: Selection,
    valid: Arc<std::sync::atomic::AtomicBool>,
    generation: u64,
    /// Its place in the order titles were asked for.
    order: u64,
    touched: Instant,
    ready: Option<Result<Arc<Purchase>, Refusal>>,
    read: Vec<(u64, u64)>,
    /// Set while its file is being fetched.
    arrived: Option<Arc<Arrived>>,
}

enum Turn {
    Wait,
    Fetch,
    /// Another app has just had the same file fetched.
    Held(Arc<Purchase>),
}

pub(crate) struct Purchase {
    pub(crate) timeline: Timeline,
    pub(super) _dir: Directory,
}

pub(crate) struct Directory(pub(crate) std::path::PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Holds {
    pub(crate) fn invalidate(&self, source: Option<&str>) {
        lock(&self.0).retain(|_, s| {
            let keep = source.is_some_and(|id| id != s.selected.source);
            if !keep {
                s.valid.store(false, std::sync::atomic::Ordering::Release);
            }
            keep
        });
    }

    pub(crate) fn read(&self, trunk: &Trunk, key: Key, chapters: Vec<String>) -> Result<Option<Arc<Purchase>>, Refusal> {
        let selected = trunk.purchase_selection(&key.0, &key.1).ok_or(Refusal::Unavailable("This edition has no purchased download."))?;
        let mut slots = lock(&self.0);
        if let Some(slot) = slots.get_mut(&key)
            && slot.selected == selected
        {
            slot.touched = Instant::now();
            let ready = slot.ready.clone().transpose();
            if ready.is_err() {
                slots.remove(&key);
            }
            return ready;
        }
        if slots.len() >= MOST_ASKED {
            return Ok(None);
        }
        let generation = getrandom::u64().map_err(|_| Refusal::Away)?;
        let order = slots.values().map(|slot| slot.order).max().map_or(0, |last| last + 1);
        slots.insert(
            key.clone(),
            Slot {
                selected: selected.clone(),
                valid: Arc::new(true.into()),
                generation,
                order,
                touched: Instant::now(),
                ready: None,
                read: Vec::new(),
                arrived: None,
            },
        );
        drop(slots);
        trunk.note_download(&key.0, &key.1, DownloadState::Waiting);
        let (holds, trunk) = (self.clone(), trunk.clone());
        tokio::spawn(async move {
            holds.prepare(&trunk, &key, (&selected, generation), chapters).await;
            holds.expire(trunk, &key, &selected, generation).await;
        });
        Ok(None)
    }

    /// Where a title that is not ready stands. One that is not in hand yet comes after all the rest.
    pub(crate) fn standing(&self, key: &Key) -> Standing {
        let slots = lock(&self.0);
        let own = slots.get(key);
        if let Some(arrived) = own.and_then(|slot| slot.arrived.as_ref()) {
            return arrived.standing();
        }
        Standing::waiting(slots.values().filter(|s| s.ready.is_none() && own.is_none_or(|own| s.order < own.order)).count())
    }

    /// Whether this is the next title to fetch: one at a time, in the order they were asked for.
    fn turn(&self, key: &Key, selected: &Selection) -> Turn {
        let slots = lock(&self.0);
        let Some(own) = slots.get(key) else { return Turn::Wait };
        if let Some(held) = slots.values().find(|s| s.selected == *selected).and_then(|s| s.ready.as_ref()?.as_ref().ok()) {
            return Turn::Held(held.clone());
        }
        let held = slots.values().filter(|s| matches!(s.ready, Some(Ok(_)))).count();
        let ahead = slots.values().any(|s| s.ready.is_none() && s.order < own.order);
        if held >= MOST_HELD || ahead { Turn::Wait } else { Turn::Fetch }
    }

    async fn prepare(&self, trunk: &Trunk, key: &Key, selection: (&Selection, u64), chapters: Vec<String>) {
        let (selected, generation) = selection;
        let result = loop {
            if !self.current(trunk, key, selected, generation) {
                break Ok(None);
            }
            match self.turn(key, selected) {
                Turn::Wait => tokio::time::sleep(Duration::from_millis(500)).await,
                Turn::Held(purchase) => break Ok(Some(purchase)),
                Turn::Fetch => {
                    trunk.note_download(&key.0, &key.1, DownloadState::Downloading);
                    break self.fetch(trunk, key, selection, chapters).await.map(|got| got.map(Arc::new));
                }
            }
        };
        let state = match &result {
            Ok(Some(_)) => DownloadState::Done,
            Ok(None) => DownloadState::Stopped,
            Err(_) => DownloadState::Failed,
        };
        trunk.note_download(&key.0, &key.1, state);
        let mut slots = lock(&self.0);
        let Some(slot) = slots.get_mut(key).filter(|s| s.generation == generation) else { return };
        match result.transpose() {
            None => {
                slots.remove(key);
            }
            Some(ready) => slot.ready = Some(ready),
        }
    }

    #[cfg(unix)]
    async fn fetch(&self, trunk: &Trunk, key: &Key, (selected, generation): (&Selection, u64), chapters: Vec<String>) -> Result<Option<Purchase>, Refusal> {
        let arrived = Arc::new(Arrived::default());
        if let Some(slot) = lock(&self.0).get_mut(key).filter(|s| s.generation == generation) {
            slot.arrived = Some(arrived.clone());
        }
        super::acquire::get(trunk, selected, (chapters, &arrived), || self.current(trunk, key, selected, generation)).await
    }

    #[cfg(not(unix))]
    async fn fetch(&self, _: &Trunk, _: &Key, _: (&Selection, u64), _: Vec<String>) -> Result<Option<Purchase>, Refusal> {
        Err(Refusal::Away)
    }

    async fn expire(&self, trunk: Trunk, key: &Key, selected: &Selection, generation: u64) {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if !self.current(&trunk, key, selected, generation) {
                break;
            }
        }
        let mut slots = lock(&self.0);
        if slots.get(key).is_some_and(|s| s.generation == generation) {
            slots.remove(key);
        }
    }

    fn current(&self, trunk: &Trunk, key: &Key, selected: &Selection, generation: u64) -> bool {
        trunk.purchase_selection(&key.0, &key.1).as_ref() == Some(selected)
            && lock(&self.0).get(key).is_some_and(|s| s.generation == generation && s.touched.elapsed() < TTL)
    }

    fn finished(&self, key: &Key, range: (u64, u64), purchase: &Arc<Purchase>) {
        let mut slots = lock(&self.0);
        let Some(slot) = slots.get_mut(key) else {
            return;
        };
        if !slot.ready.as_ref().and_then(|r| r.as_ref().ok()).is_some_and(|p| Arc::ptr_eq(p, purchase)) {
            return;
        }
        record_range(&mut slot.read, range);
        if slot.read.as_slice() == [(0, purchase.timeline.files[0].size - 1)] {
            slots.remove(key);
        }
    }

    pub(crate) fn body(&self, who: (Trunk, Key), range: (u64, u64), purchase: Arc<Purchase>, body: Body) -> Result<Body, Refusal> {
        let (trunk, key) = who;
        let (selection, valid) = {
            let mut slots = lock(&self.0);
            let slot = slots.get_mut(&key).ok_or(Refusal::Away)?;
            (slot.selected.clone(), slot.valid.clone())
        };
        let active = self.clone();
        let reader_key = key.clone();
        let may_read = move || {
            if !valid.load(std::sync::atomic::Ordering::Acquire) || trunk.purchase_selection(&reader_key.0, &reader_key.1).as_ref() != Some(&selection) {
                return false;
            }
            if let Some(slot) = lock(&active.0).get_mut(&reader_key) {
                slot.touched = Instant::now();
            }
            true
        };
        let holds = self.clone();
        let length = range.1 - range.0 + 1;
        let stream = body.into_data_stream();
        let finish = move || holds.finished(&key, range, &purchase);
        Ok(Body::from_stream(stream::unfold((Some(stream), length, Some(finish), may_read), |(stream, mut remaining, mut finish, may_read)| async move {
            let mut stream = stream?;
            if !may_read() {
                return Some((Err(axum::Error::new(std::io::Error::other("Copy permission changed."))), (None, remaining, None, may_read)));
            }
            let next = stream.next().await;
            if let Some(Ok(bytes)) = &next {
                remaining = remaining.saturating_sub(bytes.len() as u64);
            }
            if remaining == 0
                && let Some(done) = finish.take()
            {
                done();
            }
            next.map(|value| (value, (Some(stream), remaining, finish, may_read)))
        })))
    }
}

/// Merge inclusive byte ranges. Overlapping or repeated reads count once. Bound memory
/// even for a caller making thousands of isolated one-byte requests.
fn record_range(seen: &mut Vec<(u64, u64)>, (mut from, mut to): (u64, u64)) {
    seen.retain(|&(a, b)| {
        if b.saturating_add(1) < from || a > to.saturating_add(1) {
            return true;
        }
        from = from.min(a);
        to = to.max(b);
        false
    });
    if seen.len() < 512 {
        seen.push((from, to));
        seen.sort_unstable();
    }
}
