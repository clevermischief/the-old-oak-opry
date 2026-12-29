//! Keeps each tab's sound on its own output. Several times a second it reads the tab strip
//! and the sound server's list of streams, and moves a stream only when `routing` is sure of it.
use super::desk::{Obj, Reader};
use super::routing::{Place, Routing, Seen};
use super::stage::{self, Stage, stage};
use super::tabname;
use crate::lock;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{io, process::Stdio};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::time::sleep;

const LOOK_EVERY: Duration = Duration::from_millis(75);
/// The sound server reports our own moves as changes too. Those are not news.
const OWN_MOVE: Duration = Duration::from_millis(400);
/// Find the tab strip afresh this often, in case the window changed.
const SAME_STRIP_FOR: u32 = 40;
/// Stands for every stream, when changes may have been missed.
const EVERY: u32 = u32::MAX;

type Changed = Arc<Mutex<HashSet<u32>>>;

/// Streams the sound server stopped, started or moved. An idle stream handed to another tab shows up here.
async fn changes(changed: &Changed, wake: &Notify) -> io::Result<()> {
    let mut child = Command::new("stdbuf")
        .args(["-oL", "pactl", "subscribe"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let out = child.stdout.take().ok_or_else(|| io::Error::other("no report of changes"))?;
    let mut lines = BufReader::new(out).lines();
    while let Some(line) = lines.next_line().await? {
        if line.contains("'new' on sink-input #") {
            wake.notify_one();
            continue;
        }
        if !line.contains("'change' on sink-input #") {
            continue;
        }
        if let Some(stream) = line.rsplit('#').next().and_then(|number| number.trim().parse().ok()) {
            lock(changed).insert(stream);
            wake.notify_one();
        }
    }
    Ok(())
}

async fn listen(changed: &Changed, wake: &Notify) {
    loop {
        // Whatever happened while nobody was listening is unknown, so nothing known is trusted.
        lock(changed).insert(EVERY);
        wake.notify_one();
        if changes(changed, wake).await.is_err() {
            tracing::warn!("the sound server's changes cannot be read; tabs stay silent until they can");
        }
        sleep(Duration::from_secs(1)).await;
    }
}

struct Look {
    reader: Reader,
    routing: Routing,
    moved: HashMap<u32, Instant>,
    strip: Option<(Obj, u32)>,
    changed: Changed,
    stuck: Vec<u64>,
}

impl Look {
    async fn tabs(&mut self, now: Instant) -> io::Result<BTreeMap<u64, Seen>> {
        let list = match self.strip.take() {
            Some((list, age)) if age < SAME_STRIP_FOR => (list, age + 1),
            _ => (self.reader.tab_list().await?, 0),
        };
        let seen = self.reader.strip(&list.0).await?;
        self.strip = Some(list);
        let seen = seen.into_iter().map(|(obj, label, showing)| (obj, tabname::read(&label), showing)).collect();
        super::native::refresh().await;
        let mut stage = stage();
        stage.sync(seen, now);
        let top = stage.top.clone();
        Ok(stage.tabs.iter().map(|tab| (tab.id, Seen { audible: tab.audible, wanted: Stage::wanted(tab, now, top.as_ref()) })).collect())
    }

    async fn once(&mut self) -> io::Result<()> {
        let now = Instant::now();
        let tabs = self.tabs(now).await?;
        let live: BTreeSet<u32> = stage::streams().await?.into_iter().filter(|(_, stopped)| !stopped).map(|(stream, _)| stream).collect();
        let mut disturbed = std::mem::take(&mut *lock(&self.changed));
        self.moved.retain(|_, at| now.saturating_duration_since(*at) < OWN_MOVE);
        if disturbed.remove(&EVERY) {
            disturbed.extend(live.iter().copied());
        } else {
            disturbed.retain(|stream| !self.moved.contains_key(stream));
        }
        for place in self.routing.step(now, &live, &disturbed, &tabs) {
            let (stream, lane) = match place {
                Place::Park(stream) => (stream, None),
                Place::Out(stream, tab) => (stream, stage().by_id(tab).and_then(|tab| tab.lane.clone())),
            };
            if let Some(lane) = &lane {
                stage::ensure_sink(lane).await?;
            }
            // A stream that has just gone cannot be moved. The next look forgets it.
            let moved = stage::move_stream(stream, lane.as_deref()).await.is_ok();
            tracing::info!(stream, lane = lane.as_deref().unwrap_or("none"), moved, "stream placed");
            self.moved.insert(stream, now);
        }
        let stuck = self.routing.stuck(now, &tabs);
        if stuck != self.stuck {
            tracing::info!(tabs = ?stuck, unplaced = ?self.routing.unplaced(now), "audible tabs whose streams cannot be told apart");
            self.stuck.clone_from(&stuck);
        }
        let mut stage = stage();
        for tab in &mut stage.tabs {
            (tab.placed, tab.stuck, tab.streamed) = (self.routing.placed(tab.id), stuck.contains(&tab.id), self.routing.has_stream(tab.id));
            if tab.placed {
                tab.placed_at = Some(now);
            }
        }
        Ok(())
    }
}

/// Runs until dropped.
pub(super) async fn run(reader: Reader) {
    let changed = Changed::default();
    let wake = Arc::new(Notify::new());
    let mut look = Look { reader, routing: Routing::default(), moved: HashMap::new(), strip: None, changed: changed.clone(), stuck: Vec::new() };
    let looks = async {
        loop {
            tokio::select! {
                () = sleep(LOOK_EVERY) => {}
                () = wake.notified() => {}
            }
            if look.once().await.is_err() {
                look.strip = None;
            }
        }
    };
    tokio::select! {
        () = listen(&changed, &wake) => {}
        () = looks => {}
    }
}
