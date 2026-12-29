//! What the agent knows about the browser's tabs. The display driver, the sound router and
//! the socket all read it. A listening session is a lane: one tab, one output of its own.
use super::desk::Obj;
use super::tabname::TabName;
use crate::lock;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::process::Command;

/// Sound keeps reaching a tab's output through a silence this long, so a quiet passage loses
/// nothing. It is shorter than the ten seconds after which the browser stops an idle stream.
const QUIET_FOR: Duration = Duration::from_secs(8);
/// The tab strip stops calling a paused tab audible within this.
const PAUSE_SHOWS_IN: Duration = Duration::from_secs(3);
/// A tab whose stream is being found again still counts as playing for this long.
const UNPLACED_FOR: Duration = Duration::from_secs(2);
/// A tab just opened may not be on the tab strip yet.
const NEW_FOR: Duration = Duration::from_secs(3);
/// The output every stream starts on. Nothing listens to it.
pub(super) const PARKING: &str = "opry";
/// The dedicated browser lane used for purchased file transfers (never captures audio).
pub(super) const FILES_LANE: &str = "files";

pub(super) struct TabState {
    pub id: u64,
    pub obj: Obj,
    pub title: String,
    pub audible: bool,
    pub memory_mb: Option<u32>,
    pub selected: bool,
    pub lane: Option<String>,
    /// When it last made sound.
    pub heard: Option<Instant>,
    /// When it was opened, shown to a parent or acted on.
    pub used: Instant,
    born: Instant,
    /// Its sound is on its own output now.
    pub placed: bool,
    /// When its sound was last on its own output.
    pub placed_at: Option<Instant>,
    /// A stream that could be its own is running.
    pub streamed: bool,
    /// When Opry asked it to pause. Once the tab strip says it is silent, that silence is a pause
    /// and not a quiet passage. Until then it may still be playing, and is reported so.
    pub asked_pause: Option<Instant>,
    /// Its sound is kept off its output while Opry presses its controls.
    pub held: bool,
    /// The media player's name for this tab, once known.
    pub track: Option<String>,
    /// It is audible but its stream cannot be told from another's.
    pub stuck: bool,
}

#[derive(Default)]
pub(super) struct Stage {
    pub tabs: Vec<TabState>,
    next: u64,
    /// The display driver is running and tells streams apart.
    pub routed: bool,
    /// The lane the driver is acting on.
    pub active: Option<String>,
    /// The tab the media player speaks for, by the player's name for it, and whether it says that tab plays.
    pub top: Option<(String, bool)>,
    /// When the media player was last asked.
    pub top_at: Option<Instant>,
}

static STAGE: LazyLock<Mutex<Stage>> = LazyLock::new(Mutex::default);
static STAGE_NOTIFY: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

pub(super) fn stage() -> MutexGuard<'static, Stage> {
    lock(&STAGE)
}

/// Wakes waiting audio capture tasks immediately when a lane is bound to a tab.
pub(super) fn notified() -> tokio::sync::futures::Notified<'static> {
    STAGE_NOTIFY.notified()
}

/// Only accept an actual browser root name (including configured pool names) or the
/// dedicated file-transfer lane.
pub(super) fn lane_name(word: &str) -> Option<&str> {
    if word == FILES_LANE {
        return Some(word);
    }
    let pool = super::pool_of_root(word)?;
    (1..=super::MOST_LANES).any(|n| super::pool_lane_id(&pool, n) == word).then_some(word)
}

pub(super) fn sink(lane: &str) -> String {
    format!("{PARKING}-{lane}")
}

impl Stage {
    fn add(&mut self, obj: Obj, now: Instant) -> &mut TabState {
        self.next += 1;
        self.tabs.push(TabState {
            id: self.next,
            obj,
            title: String::new(),
            audible: false,
            memory_mb: None,
            selected: false,
            lane: None,
            heard: None,
            used: now,
            born: now,
            placed: false,
            placed_at: None,
            streamed: false,
            asked_pause: None,
            held: false,
            track: None,
            stuck: false,
        });
        let last = self.tabs.len() - 1;
        &mut self.tabs[last]
    }

    /// Take in the tab strip as it is now.
    pub fn sync(&mut self, seen: Vec<(Obj, TabName, bool)>, now: Instant) {
        self.tabs.retain(|tab| now.saturating_duration_since(tab.born) < NEW_FOR || seen.iter().any(|(obj, ..)| *obj == tab.obj));
        for (obj, name, selected) in seen {
            let tab = match self.tabs.iter().position(|tab| tab.obj == obj) {
                Some(at) => &mut self.tabs[at],
                None => self.add(obj, now),
            };
            (tab.title, tab.memory_mb, tab.selected, tab.audible) = (name.title, name.memory_mb, selected, name.audible);
            if name.audible {
                tab.heard = Some(now);
                // The tab strip calls a tab audible for a moment after it stops. Sound well after a pause means it
                // plays again, whoever started it. Nothing else ends a pause that Opry asked for.
                if tab.asked_pause.is_some_and(|at| now.saturating_duration_since(at) > PAUSE_SHOWS_IN) {
                    tab.asked_pause = None;
                }
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Give a lane this tab, and no other.
    pub fn bind(&mut self, lane: &str, obj: &Obj, now: Instant) {
        for tab in &mut self.tabs {
            if tab.lane.as_deref() == Some(lane) && tab.obj != *obj {
                tab.lane = None;
            }
        }
        let tab = match self.tabs.iter().position(|tab| tab.obj == *obj) {
            Some(at) => &mut self.tabs[at],
            None => self.add(obj.clone(), now),
        };
        // Only a tab the lane has just been given counts as used. Reading a tab is not using it.
        if tab.lane.as_deref() != Some(lane) {
            (tab.lane, tab.used) = (Some(lane.to_owned()), now);
            STAGE_NOTIFY.notify_waiters();
        }
    }

    pub fn of_lane(&mut self, lane: &str) -> Option<&mut TabState> {
        self.tabs.iter_mut().find(|tab| tab.lane.as_deref() == Some(lane))
    }

    pub fn by_id(&mut self, id: u64) -> Option<&mut TabState> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn showing(&mut self) -> Option<&mut TabState> {
        self.tabs.iter_mut().find(|tab| tab.selected)
    }

    /// A name the media player uses that no tab has yet belongs to a tab that has played and has no
    /// name. With exactly one such tab, it is that tab's. A tab that has never made a sound is not
    /// named this way: that would be a guess, and a wrong name sends one title's commands to another.
    pub fn name(&mut self, track: &str) {
        if self.tabs.iter().any(|tab| tab.track.as_deref() == Some(track)) {
            return;
        }
        let mut unnamed = self.tabs.iter_mut().filter(|tab| tab.heard.is_some() && tab.track.is_none());
        if let (Some(tab), None) = (unnamed.next(), unnamed.next()) {
            tab.track = Some(track.to_owned());
        }
    }

    /// What the media player says of this tab, if this is the tab it speaks for.
    fn said(tab: &TabState, top: Option<&(String, bool)>) -> Option<bool> {
        top.filter(|(track, _)| tab.track.as_ref() == Some(track)).map(|(_, playing)| *playing)
    }

    /// Whether a tab's stream belongs on its own output at this moment. The media player knows for
    /// the one tab it speaks for: a pause is a pause at once, and a quiet passage of any length is
    /// not one. For any other tab the tab strip has to do.
    pub fn wanted(tab: &TabState, now: Instant, top: Option<&(String, bool)>) -> bool {
        let lately = tab.heard.is_some_and(|at| now.saturating_duration_since(at) < QUIET_FOR);
        let plays = Self::said(tab, top).unwrap_or(tab.audible || (lately && tab.asked_pause.is_none()));
        tab.lane.is_some() && !tab.held && plays
    }

    /// Whether a lane's tab is playing: what the media player says if it speaks for that tab, else
    /// what the tab strip says. A lane with no tab plays nothing.
    pub fn plays(&mut self, lane: &str) -> bool {
        let top = self.top.clone();
        self.of_lane(lane).is_some_and(|tab| Self::said(tab, top.as_ref()).unwrap_or(tab.audible))
    }

    /// What a lane's root reports to the trunk.
    pub fn status(&mut self, lane: &str, now: Instant) -> &'static str {
        let top = self.top.clone();
        match self.of_lane(lane) {
            Some(tab) if tab.held => "paused",
            // Playing means its sound is reaching its output. A tab whose stream is not yet told apart is not
            // there yet. A stream taken from its tab for a moment and found again is no pause: the trunk would
            // drop a pause it had planned.
            Some(tab) if Self::wanted(tab, now, top.as_ref()) && tab.placed_at.is_some_and(|at| now.saturating_duration_since(at) < UNPLACED_FOR) => "playing",
            // A tab that has begun to sound and is about to get its output has not paused. It says what it said before.
            Some(tab) if tab.placed_at.is_none() && tab.audible => "nothing",
            Some(tab) if tab.heard.is_some() || Self::said(tab, top.as_ref()).is_some() => "paused",
            _ => "nothing",
        }
    }

    /// Every open tab, for the browser view. A title is shown to a parent and never logged.
    pub fn list(&self) -> Value {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|tab| json!({"id":tab.id,"title":tab.title,"audible":tab.audible,"memory_mb":tab.memory_mb,"showing":tab.selected,"lane":tab.lane,"placed":tab.placed}))
            .collect();
        json!(tabs)
    }

    /// Tabs with no sound and no use for the whole idle period. The last tab is the browser itself.
    pub fn idle(&self, now: Instant, idle: Duration) -> Vec<Obj> {
        let stale = |at: Instant| now.saturating_duration_since(at) >= idle;
        let quiet = |tab: &&TabState| !tab.audible && stale(tab.used) && tab.heard.is_none_or(stale);
        let found: Vec<Obj> = self.tabs.iter().filter(quiet).map(|tab| tab.obj.clone()).collect();
        if found.len() == self.tabs.len() { found.into_iter().skip(1).collect() } else { found }
    }

    /// Whether any tab made sound within the period.
    pub fn heard_within(&self, now: Instant, period: Duration) -> bool {
        self.tabs.iter().any(|tab| tab.audible || tab.heard.is_some_and(|at| now.saturating_duration_since(at) < period))
    }
}

async fn pactl(args: &[&str]) -> io::Result<Vec<u8>> {
    let run = Command::new("pactl").args(args).env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output();
    let out = tokio::time::timeout(Duration::from_secs(2), run).await??;
    if !out.status.success() {
        return Err(io::Error::other("the sound server refused"));
    }
    Ok(out.stdout)
}

/// Make a lane's own output, once.
pub(super) async fn ensure_sink(lane: &str) -> io::Result<()> {
    static MADE: LazyLock<tokio::sync::Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    let mut made = MADE.lock().await;
    if made.contains(lane) {
        return Ok(());
    }
    let name = sink(lane);
    let listed = pactl(&["list", "short", "sinks"]).await?;
    let exists = String::from_utf8_lossy(&listed).lines().any(|line| line.split('\t').nth(1) == Some(name.as_str()));
    if !exists {
        pactl(&["load-module", "module-null-sink", &format!("sink_name={name}"), "rate=44100", "channels=2"]).await?;
    }
    made.insert(lane.to_owned());
    Ok(())
}

/// Move one stream to a lane's output, or to the output nobody hears.
pub(super) async fn move_stream(stream: u32, lane: Option<&str>) -> io::Result<()> {
    let target = lane.map_or_else(|| PARKING.to_owned(), sink);
    pactl(&["move-sink-input", &stream.to_string(), &target]).await.map(|_| ())
}

/// The streams that are running, and those that are not.
pub(super) async fn streams() -> io::Result<Vec<(u32, bool)>> {
    let listed: Vec<Value> = serde_json::from_slice(&pactl(&["-f", "json", "list", "sink-inputs"]).await?).map_err(io::Error::other)?;
    Ok(listed.iter().filter_map(|s| Some((u32::try_from(s["index"].as_u64()?).ok()?, s["corked"].as_bool()?))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_name_accepts_browser_roots_and_files_lane_only() {
        for valid in ["browser-trial", "browser-2", "browser-12", "browser-kids", "browser-kids-2", FILES_LANE] {
            assert_eq!(lane_name(valid), Some(valid), "{valid}");
        }
        for rejected in ["", "other", "files-2", "browser-1", "browser-13", "browser-default", "../etc"] {
            assert_eq!(lane_name(rejected), None, "{rejected}");
        }
    }
}
