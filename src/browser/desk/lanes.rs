//! A listening session's own tab: finding it, showing it, opening an address in it, closing
//! it. A lane's tab is brought to the front before anything is read from its page or pressed on it.
use super::reader::{Obj, SELECTED, has, unless_gone};
use super::screen::Shortcut;
use super::{Desk, run};
use crate::browser::{Gesture, cdp::invalid, native, stage::stage};
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

/// A blip of Pause and Play only to read a tab's clock is allowed this often.
const READ_REACH_EVERY: Duration = Duration::from_secs(30);
/// A tab paused to tell its stream apart stays paused until the browser has stopped that stream.
const SETTLE_FOR: Duration = Duration::from_millis(11_500);

/// What a gesture needs of its lane's tab.
enum Needs {
    /// It acts on whichever tab is showing to the parent.
    Showing,
    /// It reports on the lane's tab if there is one.
    Report,
    /// It needs the lane's tab, and makes one.
    Tab { player: bool },
}

fn needs(action: &Gesture) -> Needs {
    use Gesture as G;
    match action {
        G::ViewPresent | G::Picture { .. } | G::Tap { .. } | G::Focus { .. } | G::Scroll { .. } | G::Text { .. } | G::Key { .. } => Needs::Showing,
        G::Back | G::Reload | G::Outline | G::ShowTab { .. } | G::CloseTab { .. } => Needs::Showing,
        G::BookAt { .. } | G::RetireBook { .. } => Needs::Report,
        G::InspectBook { .. } | G::ReadContents { .. } | G::ChooseChapter { .. } | G::BookSpeed { .. } | G::SeekBook { .. } => Needs::Tab { player: true },
        G::ControlBook { .. } | G::ChooseTrack { .. } | G::MusicControl { .. } | G::ReadTracks { .. } => Needs::Tab { player: true },
        _ => Needs::Tab { player: false },
    }
}

/// Whether a gesture opens a page or starts a tab playing.
fn starts(action: &Gesture) -> bool {
    matches!(action, Gesture::Open { .. } | Gesture::Fixture | Gesture::ControlBook { cmd: crate::browser::BookCommand::Play, .. })
}

fn unseen(audible: bool) -> Value {
    json!({"ok":true,"matched":true,"playing":audible,"native_playing":audible,"local_output":true,"unseen":true})
}

impl Desk {
    /// The tab strip is found once and kept until it stops answering.
    pub(super) async fn tab_strip(&self) -> io::Result<Vec<(Obj, String, bool)>> {
        let kept = crate::lock(&self.strip).clone();
        if let Some(list) = kept
            && let Ok(tabs) = self.reader.strip(&list).await
            && !tabs.is_empty()
        {
            return Ok(tabs);
        }
        let list = self.reader.tab_list().await?;
        let tabs = self.reader.strip(&list).await?;
        *crate::lock(&self.strip) = Some(list);
        Ok(tabs)
    }

    pub(super) async fn showing(&self, tab: &Obj) -> io::Result<bool> {
        Ok(unless_gone(self.reader.state(tab).await)?.is_some_and(|state| has(&state, SELECTED)))
    }

    /// Bring a tab to the front, as a click on it would.
    pub(super) async fn show(&self, tab: &Obj) -> io::Result<()> {
        if self.showing(tab).await? {
            return Ok(());
        }
        if !self.reader.act(tab).await? {
            return Err(invalid());
        }
        for _ in 0..60 {
            sleep(Duration::from_millis(25)).await;
            if self.showing(tab).await? {
                // The stage learns of it now, without waiting for the router's next look.
                for seen in &mut stage().tabs {
                    seen.selected = seen.obj == *tab;
                }
                return self.await_page().await;
            }
        }
        Err(invalid())
    }

    /// Give the tab now in front a moment to put its page on the screen. An empty tab has none.
    async fn await_page(&self) -> io::Result<()> {
        for _ in 0..24 {
            if self.reader.target().await.is_ok_and(|target| target.page.is_some()) {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        Ok(())
    }

    /// Hand an address to the running browser. It opens as a new tab, in front.
    async fn new_tab(&self, address: &str) -> io::Result<Obj> {
        let before: Vec<Obj> = self.tab_strip().await?.into_iter().map(|tab| tab.0).collect();
        if !timeout(Duration::from_secs(6), run(address)?.wait()).await??.success() {
            return Err(invalid());
        }
        for _ in 0..60 {
            sleep(Duration::from_millis(40)).await;
            if let Some((tab, _, true)) = self.tab_strip().await?.into_iter().find(|(tab, ..)| !before.contains(tab)) {
                return Ok(tab);
            }
        }
        Err(invalid())
    }

    pub(super) async fn blank_tab(&self) -> io::Result<Obj> {
        self.new_tab("about:blank").await
    }

    /// Close one tab as a person would: show it, then the browser's own shortcut. Never the last tab.
    pub(super) async fn shut(&self, tab: &Obj) -> io::Result<bool> {
        let strip = self.tab_strip().await?;
        if strip.len() < 2 || !strip.iter().any(|(seen, ..)| seen == tab) {
            return Ok(false);
        }
        // A tab that has only just come to the front may not have the keyboard yet, so the key is pressed again if need be.
        for _ in 0..3 {
            self.show(tab).await?;
            sleep(Duration::from_millis(80)).await;
            self.screen.shortcut(Shortcut::CloseTab)?;
            for _ in 0..20 {
                sleep(Duration::from_millis(40)).await;
                if !self.tab_strip().await?.iter().any(|(seen, ..)| seen == tab) {
                    return Ok(true);
                }
            }
        }
        Err(invalid())
    }

    /// The router takes a closed tab off the stage within a moment, so the stage knows.
    fn lane_tab(&self, lane: &str) -> Option<Obj> {
        stage().of_lane(lane).map(|tab| tab.obj.clone())
    }

    /// Bring a lane's tab to the front, making an empty one when the lane has none.
    pub(super) async fn enter(&mut self, lane: &str) -> io::Result<Obj> {
        let tab = match self.lane_tab(lane) {
            Some(tab) => tab,
            None => self.new_tab("about:blank").await?,
        };
        self.show(&tab).await?;
        let mut stage = stage();
        stage.bind(lane, &tab, Instant::now());
        stage.active = Some(lane.to_owned());
        Ok(tab)
    }

    /// Open an address in the lane being acted on: a new tab takes the place of the lane's old one.
    /// Closing the replaced tab immediately prevents orphaned audio streams from confusing routing.
    pub(super) async fn open(&mut self, address: &str) -> io::Result<()> {
        let Some(lane) = stage().active.clone() else { return Err(invalid()) };
        let old = self.lane_tab(&lane);
        let new = self.new_tab(address).await?;
        stage().bind(&lane, &new, Instant::now());
        if let Some(old) = old {
            if self.chosen.as_ref() == Some(&old) {
                self.chosen = Some(new.clone());
            }
            let _ = self.shut(&old).await;
            let _ = self.show(&new).await;
        }
        Ok(())
    }

    /// The tab a parent is looking at comes to the front for what they do next. They look at the
    /// tab of the session they named, or at a tab they picked from the list that belongs to no session.
    async fn front(&mut self, lane: &str) -> io::Result<()> {
        let strip = self.tab_strip().await?;
        let chosen = self.chosen.take().filter(|tab| strip.iter().any(|(seen, ..)| seen == tab));
        let of_chosen = chosen.as_ref().and_then(|tab| stage().tabs.iter().find(|seen| seen.obj == *tab).and_then(|seen| seen.lane.clone()));
        let fits = chosen.is_some() && of_chosen.as_deref().is_none_or(|held| held == lane) && (of_chosen.is_some() || lane == crate::browser::ROOT);
        self.chosen = if fits { chosen } else { self.lane_tab(lane).or(chosen) };
        if let Some(tab) = self.chosen.clone() {
            self.show(&tab).await?;
        }
        let now = Instant::now();
        let mut stage = stage();
        let showing = stage.showing().and_then(|tab| tab.lane.clone());
        stage.active = showing;
        if let Some(tab) = stage.showing() {
            tab.used = now;
        }
        Ok(())
    }

    /// After the media panel was used, put back the tab that was being looked at.
    async fn restore(&mut self) -> io::Result<()> {
        if let Some(tab) = self.chosen.clone()
            && self.tab_strip().await?.iter().any(|(seen, ..)| *seen == tab)
        {
            self.show(&tab).await?;
        }
        Ok(())
    }

    async fn by_number(&self, number: u64) -> io::Result<Obj> {
        stage().by_id(number).map(|tab| tab.obj.clone()).ok_or_else(invalid)
    }

    /// A parent picked a tab from the list: show it, or close it.
    async fn tab_gesture(&mut self, action: &Gesture) -> io::Result<Option<Value>> {
        let answer = match action {
            Gesture::ShowTab { tab } => {
                let tab = self.by_number(*tab).await?;
                self.show(&tab).await?;
                self.chosen = Some(tab);
                json!({"ok":true})
            }
            Gesture::CloseTab { tab } => {
                let tab = self.by_number(*tab).await?;
                json!({"ok":true,"closed":self.shut(&tab).await?})
            }
            _ => return Ok(None),
        };
        self.frame += 1;
        // Whatever tab is in front now is the one being looked at.
        let lane = stage().showing().and_then(|tab| tab.lane.clone()).unwrap_or_else(|| crate::browser::ROOT.to_owned());
        self.front(&lane).await?;
        Ok(Some(answer))
    }

    /// A tab's stream is known for its own because it began after the tab was opened and before
    /// the next tab was. So a tab is not opened or started while the lane started just before it
    /// still has no stream running, or while another lane's tab is audible and not yet placed. The
    /// asker is told to wait and ask again: the other lane needs this driver in the meantime.
    pub(super) fn must_wait(&self, lane: &str) -> bool {
        let unready = |whose: &str| stage().of_lane(whose).is_some_and(|tab| !tab.streamed && !tab.stuck);
        let before = self.started.as_ref().is_some_and(|(whose, at)| whose != lane && at.elapsed() < Duration::from_secs(4) && unready(whose));
        before || stage().tabs.iter().any(|tab| tab.lane.as_deref().is_some_and(|held| held != lane) && tab.audible && !tab.placed && !tab.stuck)
    }

    /// Bring a lane's tab to the front and, for its player, make it the tab the media keys reach.
    async fn enter_for(&mut self, lane: &str, action: &Gesture, player: bool) -> io::Result<()> {
        let starts = starts(action);
        // An address about to be opened needs no empty tab first: opening it makes the lane's tab.
        if matches!(action, Gesture::Open { .. } | Gesture::Fixture) && self.lane_tab(lane).is_none() {
            stage().active = Some(lane.to_owned());
            return Ok(());
        }
        let tab = self.enter(lane).await?;
        let reads = matches!(action, Gesture::InspectBook { .. } | Gesture::ReadContents { .. } | Gesture::ReadTracks { .. });
        if !reads && let Some(seen) = stage().of_lane(lane) {
            // Acting on a tab is using it. A tab that is only read may close when it has been silent long enough.
            seen.used = Instant::now();
        }
        if player && !native::reaches_active().await {
            self.reach_for(lane, action, &tab, starts).await?;
        }
        Ok(())
    }

    /// The media keys reach another tab. Make them reach this lane's, where what is asked needs them.
    async fn reach_for(&mut self, lane: &str, action: &Gesture, tab: &Obj, starts: bool) -> io::Result<()> {
        let (audible, played) = stage().of_lane(lane).map_or((false, false), |seen| (seen.audible, seen.heard.is_some()));
        if !audible && starts {
            // A tab that has played before is started with its own Play in the media panel, and is then the
            // tab the keys reach. A tab that has never played has no such button yet: its page has.
            // If the panel cannot do it, the page's own Play still can.
            if played && self.tab_media(tab, true).await.unwrap_or(false) {
                sleep(Duration::from_millis(300)).await;
            }
            return self.show(tab).await;
        }
        let read_only = matches!(action, Gesture::InspectBook { .. } | Gesture::ReadContents { .. } | Gesture::ReadTracks { .. });
        let lately = self.reached.get(lane).is_some_and(|at| at.elapsed() < READ_REACH_EVERY);
        // A silent tab is otherwise reached only to seek in it. A playing tab is not blipped again and again only to be read.
        let worth = audible || matches!(action, Gesture::SeekBook { .. });
        if worth && !(read_only && lately) {
            // A tab the keys cannot be made to reach is still acted on through its page. Nothing then reads
            // the media player or sends it a command for this tab.
            if self.reach(tab).await.is_err() {
                let _ = self.close_panel().await;
            }
            self.show(tab).await?;
            self.reached.insert(lane.to_owned(), Instant::now());
        }
        Ok(())
    }

    /// Get the right tab in front for this gesture. An answer here is the whole answer.
    pub(super) async fn approach(&mut self, lane: &str, action: &Gesture) -> io::Result<Option<Value>> {
        if let Some(answer) = self.tab_gesture(action).await? {
            return Ok(Some(answer));
        }
        match needs(action) {
            Needs::Showing => {
                self.front(lane).await?;
                let changes = !matches!(action, Gesture::ViewPresent | Gesture::Picture { .. } | Gesture::Outline);
                // What a parent does lands on the tab they are looking at, and only if they asked for that session.
                if changes && stage().active.as_deref().is_some_and(|showing| showing != lane) {
                    return Err(invalid());
                }
                Ok(None)
            }
            Needs::Report => self.report_on(lane, action).await,
            // A lane with no tab has no player to read, and none is made for the asking.
            Needs::Tab { .. } if matches!(action, Gesture::InspectBook { .. }) && self.lane_tab(lane).is_none() => {
                Ok(Some(json!({"ok":true,"matched":false,"gone":true})))
            }
            Needs::Tab { .. } if starts(action) && self.must_wait(lane) => Ok(Some(json!({"ok":true,"waiting":true}))),
            Needs::Tab { player } => {
                if starts(action) {
                    self.started = Some((lane.to_owned(), Instant::now()));
                }
                self.enter_for(lane, action, player).await.map(|()| None)
            }
        }
    }

    /// A title that is being started is watched closely. Afterwards a tab that is not in front
    /// is known by the tab strip alone, so that watching one title never disturbs another.
    async fn report_on(&mut self, lane: &str, action: &Gesture) -> io::Result<Option<Value>> {
        let Some(tab) = self.lane_tab(lane) else { return Ok(Some(json!({"ok":true,"matched":false,"gone":true}))) };
        if let Gesture::BookAt { fresh: true, .. } = action {
            self.starting = Some((Instant::now(), lane.to_owned()));
        }
        let starting = self.starting.as_ref().is_some_and(|(at, whose)| whose == lane && at.elapsed() < Duration::from_secs(20));
        let retiring = matches!(action, Gesture::RetireBook { .. });
        if !starting && !retiring && !self.showing(&tab).await? {
            let audible = stage().of_lane(lane).is_some_and(|seen| seen.audible);
            return Ok(Some(unseen(audible)));
        }
        self.enter(lane).await?;
        if starting && stage().of_lane(lane).is_some_and(|seen| seen.audible) && !native::reaches_active().await {
            self.reach(&tab).await?;
            self.show(&tab).await?;
        }
        Ok(None)
    }

    /// Press play or pause for a lane with no title of its own: the media keys if they reach its tab, its panel item if not.
    pub(in crate::browser) async fn lane_media(&mut self, lane: &str, play: bool) -> io::Result<bool> {
        let Some(tab) = self.lane_tab(lane) else { return Ok(false) };
        stage().active = Some(lane.to_owned());
        let done = if native::reaches_active().await {
            crate::browser::agent::media(if play { "play" } else { "pause" }).await.is_ok()
        } else {
            let pressed = self.tab_media(&tab, play).await?;
            self.restore().await?;
            pressed
        };
        if done
            && !play
            && let Some(seen) = stage().of_lane(lane)
        {
            seen.asked_pause = Some(Instant::now());
        }
        Ok(done)
    }

    /// Close tabs that have made no sound and had no use for the idle period.
    pub(in crate::browser) async fn close_idle(&mut self, idle: Duration) -> io::Result<()> {
        let stale = stage().idle(Instant::now(), idle);
        if stale.is_empty() {
            return Ok(());
        }
        // Closing a tab brings its neighbour to the front. The tab that was in front is put back.
        let front = stage().showing().map(|tab| tab.obj.clone());
        for tab in &stale {
            if self.shut(tab).await? {
                self.frame += 1;
            }
        }
        if let Some(front) = front.filter(|tab| !stale.contains(tab)) {
            self.show(&front).await?;
        }
        Ok(())
    }

    /// Two tabs that began to play in the same moment cannot be told apart. Pause one until the
    /// browser stops its stream, then play it: it then starts alone and is recognised.
    pub(in crate::browser) async fn settle(&mut self) -> io::Result<()> {
        if let Some((tab, since)) = self.settling.clone() {
            if since.elapsed() >= SETTLE_FOR {
                self.settling = None;
                // If someone asked for a pause meanwhile, it stays paused.
                let paused_since = stage().tabs.iter().any(|seen| seen.obj == tab && seen.asked_pause.is_some_and(|at| at > since));
                if !paused_since {
                    let _ = self.tab_media(&tab, true).await?;
                    self.restore().await?;
                }
            }
            return Ok(());
        }
        if self.settle_after.is_some_and(|at| Instant::now() < at) {
            return Ok(());
        }
        let stuck = stage().tabs.iter().find(|tab| tab.stuck && tab.lane.is_some()).map(|tab| tab.obj.clone());
        let Some(tab) = stuck else { return Ok(()) };
        self.settle_after = Some(Instant::now() + Duration::from_secs(15));
        if self.tab_media(&tab, false).await? {
            tracing::info!("a tab is paused for a moment so that its stream can be told apart");
            // Its silence is a pause Opry made, so the lane does not report that it stopped by itself.
            if let Some(seen) = stage().tabs.iter_mut().find(|seen| seen.obj == tab) {
                seen.asked_pause = None;
            }
            self.settling = Some((tab, Instant::now()));
            self.restore().await?;
        }
        Ok(())
    }
}
