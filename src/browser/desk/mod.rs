//! The browser driven the way a person would drive it: its display, its keyboard and mouse, and
//! the interface a screen reader uses. It is started with no debugging interface.
mod at_rest;
mod book_jump;
mod book_player;
mod book_seek;
mod card_colors;
mod catalog;
mod contents;
mod details;
pub(in crate::browser) mod file_menu;
mod holders;
mod keys;
mod lanes;
mod library;
mod music;
mod music_episodes;
mod music_now;
mod music_player;
mod outline;
pub(in crate::browser) mod paged_library;
mod panel;
mod picture;
mod reader;
mod saved_art;
mod saved_books;
mod saved_details;
mod saved_output;
mod saved_player;
mod saved_synopsis;
mod saved_transport;
mod scopes;
mod screen;
mod shop_page;
mod shop_player;
mod shop_sheets;
mod shop_shelf;
mod site_data;
mod speed;
mod switcher;
mod tabs;
mod track_menu;
mod track_player;
mod transfer;

use super::{
    Gesture,
    cdp::invalid,
    view::{FIXTURE, web_address},
};
pub(in crate::browser) use reader::{Obj, Reader};
use screen::{Rect, Screen, Shortcut};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::process::{Child, Command};
use tokio::time::sleep;

const LAUNCHER: &str = "/opt/opry/desk.sh";
/// An ordinary browser window is never narrower than this.
const NARROWEST: i32 = 500;
const SHORTEST: i32 = 280;

pub(in crate::browser) struct Desk {
    screen: Screen,
    reader: Reader,
    frame: u64,
    asked: (u32, u32),
    page: Option<Obj>,
    area: Rect,
    ids: HashMap<String, u64>,
    shown: Vec<(u64, Obj, bool)>,
    editing: Option<(Obj, bool, u64, String)>,
    shown_origin: String,
    next_edit: u64,
    /// What is known of each lane's music player. Every lane plays its own.
    music: HashMap<String, music_player::Session>,
    /// The lane the gesture in hand is for.
    lane: String,
    /// The tab a parent chose to look at.
    chosen: Option<Obj>,
    /// When each lane's tab was last made the one the media keys reach.
    reached: HashMap<String, Instant>,
    /// The lane whose title is being started.
    starting: Option<(Instant, String)>,
    /// The lane whose tab was last opened or told to play, and when.
    started: Option<(String, Instant)>,
    /// A tab paused so that its stream can be told apart, and since when.
    settling: Option<(Obj, Instant)>,
    settle_after: Option<Instant>,
    /// The tab a file's address was handed to, until it closes.
    landing: Option<Obj>,
    /// The browser's tab strip, once found.
    strip: std::sync::Mutex<Option<Obj>>,
    router: tokio::task::JoinHandle<()>,
}

/// Start the browser, or hand an address to the one already running.
pub(in crate::browser) fn run(address: &str) -> io::Result<Child> {
    Command::new("sh").arg(LAUNCHER).arg(address).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn()
}

/// The window size that gives a page the phone's shape, no narrower than a real window gets.
fn fit(asked: (u32, u32), screen: (i32, i32), bars: (i32, i32)) -> (i32, i32) {
    let (wide, tall) = (i64::from(asked.0.clamp(280, 1280)), i64::from(asked.1.clamp(280, 1600)));
    let room = ((screen.0 - bars.0).max(NARROWEST), (screen.1 - bars.1).max(SHORTEST));
    let width = i32::try_from(wide).unwrap_or(NARROWEST).clamp(NARROWEST, room.0);
    let height = i32::try_from(tall * i64::from(width) / wide).unwrap_or(SHORTEST).clamp(SHORTEST, room.1);
    (width + bars.0, height + bars.1)
}

/// The site a page belongs to, for the label beside the picture. Never the whole address.
fn origin(address: &str) -> String {
    if address == FIXTURE {
        return "Sound check".into();
    }
    match address.parse::<axum::http::Uri>() {
        Ok(uri) => match (uri.scheme_str(), uri.authority()) {
            (Some(scheme), Some(host)) => format!("{scheme}://{host}"),
            _ => String::new(),
        },
        Err(_) => String::new(),
    }
}

impl Desk {
    pub async fn launch() -> io::Result<(Self, Child)> {
        Self::launch_at(FIXTURE).await
    }

    pub async fn launch_at(initial_url: &str) -> io::Result<(Self, Child)> {
        Reader::announce().await?;
        let mut child = run(initial_url)?;
        let mut waited = 0;
        let screen = loop {
            match Screen::connect() {
                Ok(screen) => break screen,
                Err(e) if waited >= 30 => return Err(e),
                Err(_) => waited += 1,
            }
            sleep(Duration::from_millis(100)).await;
        };
        let reader = Reader::connect().await?;
        let router = tokio::spawn(crate::browser::router::run(Reader::connect().await?));
        {
            let mut stage = crate::browser::stage::stage();
            stage.clear();
            stage.routed = true;
        }
        let seed = u64::from(getrandom::u32().map_err(io::Error::other)?) << 16;
        let desk = Self {
            screen,
            reader,
            frame: seed,
            asked: (0, 0),
            page: None,
            area: Rect::default(),
            ids: HashMap::new(),
            shown: Vec::new(),
            editing: None,
            shown_origin: String::new(),
            next_edit: seed,
            music: HashMap::new(),
            lane: String::new(),
            chosen: None,
            reached: HashMap::new(),
            starting: None,
            started: None,
            settling: None,
            settle_after: None,
            landing: None,
            strip: Default::default(),
            router,
        };
        for _ in 0..150 {
            if desk.reader.target().await.is_ok_and(|target| target.page.is_some()) {
                return Ok((desk, child));
            }
            if child.try_wait()?.is_some() {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        Err(io::Error::other("browser did not open its page"))
    }

    /// Binds Chrome's initial tab directly to `lane` after a cold direct-URL launch.
    pub async fn claim_initial_tab(&mut self, lane: &str) -> io::Result<()> {
        for _ in 0..40 {
            if let Ok(strip) = self.tab_strip().await
                && let Some((tab, ..)) = strip.into_iter().find(|(_, _, sel)| *sel)
            {
                let mut st = crate::browser::stage::stage();
                st.bind(lane, &tab, Instant::now());
                st.active = Some(lane.to_owned());
                self.started = Some((lane.to_owned(), Instant::now()));
                return Ok(());
            }
            sleep(Duration::from_millis(40)).await;
        }
        Err(invalid())
    }

    /// Close the browser's windows as a person would. It then leaves by itself and saves its cookies.
    pub fn leave(&self) {
        self.router.abort();
        crate::browser::stage::stage().clear();
        let _ = self.screen.close_windows();
    }

    pub async fn gesture(&mut self, lane: &str, action: Gesture) -> io::Result<Value> {
        if let Gesture::Transfer { step, selection, link } = &action {
            return self.transfer(*step, selection, link.as_deref()).await;
        }
        self.lane = lane.to_owned();
        if let Some(answer) = self.approach(lane, &action).await? {
            return Ok(answer);
        }
        if let Gesture::ControlBook { cmd, .. } = &action {
            // Silence that follows a pause Opry pressed is a pause, at once, and not a quiet passage.
            let pause = matches!(cmd, super::BookCommand::Pause);
            let answer = self.act(action).await?;
            // A play is believed when the tab strip says the tab is audible again, not before.
            if pause
                && answer["matched"] == true
                && let Some(tab) = crate::browser::stage::stage().of_lane(lane)
            {
                tab.asked_pause = Some(Instant::now());
            }
            return Ok(answer);
        }
        let inspecting = matches!(action, Gesture::InspectBook { .. });
        let mut answer = self.act(action).await?;
        if inspecting && answer["matched"] == true && !crate::browser::native::reaches_active().await {
            // The media keys reach another tab just now, so the tab strip says whether this one plays.
            let audible = crate::browser::stage::stage().of_lane(lane).is_some_and(|tab| tab.audible);
            (answer["playing"], answer["native_playing"], answer["unreached"]) = (json!(audible), json!(audible), json!(true));
        }
        Ok(answer)
    }

    async fn act(&mut self, action: Gesture) -> io::Result<Value> {
        match action {
            Gesture::BookAt { address, title, fresh } if crate::integrations::SavedBooks::music_at(&address).is_some() => {
                if fresh {
                    self.music.remove(&self.lane);
                }
                return self.music.entry(self.lane.clone()).or_default().report(&self.reader, &address, &title).await;
            }
            Gesture::InspectBook { addresses, title } => return self.inspect_player(&addresses, &title).await,
            Gesture::ControlBook { addresses, title, cmd }
                if addresses.first().is_some_and(|address| crate::integrations::SavedBooks::music_at(address).is_some()) =>
            {
                return self.music.entry(self.lane.clone()).or_default().control(&self.reader, &addresses[0], &title, cmd).await;
            }
            Gesture::ChooseTrack { address, title, number, item } => {
                return self.music.entry(self.lane.clone()).or_default().choose(&self.reader, (&address, &title), number, &item).await;
            }
            Gesture::MusicControl { address, title, control } => {
                return self.music.entry(self.lane.clone()).or_default().operate(&self.reader, &address, &title, control).await;
            }
            Gesture::BookAt { address, title, .. } => return book_player::report_fast(&self.reader, &[address], &title).await,
            Gesture::RetireBook { address, title } => return self.retire_book(address, &title).await,
            Gesture::BookSpeed { addresses, title, percent } => return speed::operate(self, &addresses, &title, percent).await,
            Gesture::ChooseChapter { address, title, number, label } => return saved_details::choose(self, &address, &title, number, &label).await,
            Gesture::ReadContents { addresses, title } => {
                // A page that is redrawing can take a thing away mid-read. Reading changes nothing, so it is tried once more.
                return match contents::read(self, &addresses, &title).await {
                    Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                        sleep(Duration::from_millis(400)).await;
                        contents::read(self, &addresses, &title).await
                    }
                    other => other,
                };
            }
            Gesture::SeekBook { addresses, title, target } => return book_seek::seek(self, &addresses, &title, target).await,
            Gesture::ControlBook { addresses, title, cmd } => return book_player::control(self, &addresses, &title, cmd).await,
            Gesture::BookDetails { site, item, title } => return details::read(self, &site, &item, &title).await.map_err(|_| invalid()),
            Gesture::InspectLibrary { origin, loan_path } => return library::inspect(&self.reader, &origin, &loan_path).await.map_err(|_| invalid()),
            Gesture::CatalogRead { origin, routes, count, libraries } => return catalog::read(self, &origin, &routes, count, &libraries).await,
            Gesture::Outline => return outline::read(&self.reader).await,
            Gesture::SavedBooks { id, scan } => return saved_books::read(self, &id, scan).await,
            Gesture::ShelfPage { id, page } => return saved_books::page(self, &id, page, None).await,
            Gesture::ShelfRows { id, page, covers, files } => return saved_books::page(self, &id, page, Some((&covers, &files))).await,
            Gesture::ReadTracks { address, title } => return music::read(self, &address, &title).await,
            Gesture::LibraryArt { origin, path, libraries } => return details::library_art(self, &origin, &path, &libraries).await,
            Gesture::Picture { width, height, .. } => return self.picture(width, height).await,
            Gesture::Focus { x, y, frame, field } => return self.focus((x, y), frame, field).await,
            Gesture::Text { text, edit } if text.len() <= 8192 => {
                self.check_edit(edit).await?;
                self.screen.type_text(&text).await?;
                Ok(json!({"ok":true}))
            }
            Gesture::Key { key, edit: Some(edit) } => {
                self.check_edit(edit).await?;
                self.screen.key(&key)?;
                Ok(json!({"ok":true}))
            }
            other => self.finish_page_action(other).await,
        }
    }

    async fn finish_page_action(&mut self, action: Gesture) -> io::Result<Value> {
        let opened = matches!(action, Gesture::Open { .. } | Gesture::Fixture);
        self.page_action(action).await?;
        self.editing = None;
        self.frame += 1;
        if !opened {
            sleep(Duration::from_millis(100)).await;
        }
        Ok(json!({"ok":true}))
    }

    async fn inspect_player(&mut self, addresses: &[String], title: &str) -> io::Result<Value> {
        use crate::integrations::SavedBooks;
        let first = addresses.first();
        let (result, setup) = if let Some((address, (setup, _))) = first.and_then(|address| SavedBooks::music_at(address).map(|music| (address, music))) {
            (self.music.entry(self.lane.clone()).or_default().report(&self.reader, address, title).await, Some(setup))
        } else {
            (book_seek::inspect(&self.reader, addresses, title).await, first.and_then(|address| SavedBooks::for_address(address)))
        };
        let Some(setup) = setup else { return result };
        if let Some(device) = saved_output::playing_on(&self.reader, &setup).await.ok().flatten() {
            let mut report = result.unwrap_or_else(|_| json!({"ok":true,"matched":false}));
            report["away"] = json!(true);
            report["output_device"] = json!(device);
            return Ok(report);
        }
        result
    }

    async fn page_action(&mut self, action: Gesture) -> io::Result<()> {
        match action {
            Gesture::Tap { x, y, frame } => {
                self.check_frame(frame).await?;
                self.tap((x, y))?;
            }
            Gesture::Scroll { delta } => self.screen.wheel(self.area.centre(), delta)?,
            Gesture::Key { key, edit: None } if matches!(key.as_str(), "Tab" | "Enter" | "Escape") => self.screen.key(&key)?,
            Gesture::Open { address } if web_address(&address) => self.open(&address).await?,
            Gesture::Fixture => self.open(FIXTURE).await?,
            Gesture::Reload => self.screen.shortcut(Shortcut::Reload)?,
            Gesture::Back => self.screen.shortcut(Shortcut::Back)?,
            _ => return Err(invalid()),
        }
        Ok(())
    }

    async fn picture(&mut self, width: u32, height: u32) -> io::Result<Value> {
        let mut target = self.reader.target().await?;
        if (width, height) != self.asked && target.page.is_some() {
            if self.screen.place(fit((width, height), self.screen.size(), target.bars()))? {
                sleep(Duration::from_millis(300)).await;
                target = self.reader.target().await?;
            }
            self.asked = (width, height);
            self.frame += 1;
        }
        let area = target.area.within(self.screen.size()).ok_or_else(invalid)?;
        let site = origin(&target.address);
        if target.page != self.page || area != self.area || site != self.shown_origin {
            if target.page != self.page || site != self.shown_origin {
                self.ids.clear();
                self.editing = None;
                self.shown_origin.clone_from(&site);
            }
            (self.page, self.area) = (target.page.clone(), area);
            self.frame += 1;
        }
        let image = self.screen.picture(area).await?;
        let fields = match &target.page {
            Some(page) => self.fields(page).await?,
            None => Vec::new(),
        };
        Ok(json!({"ok":true,"image":image,"origin":origin(&target.address),"frame":self.frame,"fields":fields,"width":area.w,"height":area.h,"cropped":false}))
    }

    /// Where the page's text fields are in the picture. A field keeps its number while its page lasts.
    async fn fields(&mut self, page: &Obj) -> io::Result<Vec<Value>> {
        self.shown.clear();
        if self.ids.len() > 4096 {
            self.ids.clear();
        }
        let mut fields = Vec::new();
        for seen in self.reader.fields(page).await? {
            if !seen.area.overlaps(self.area) {
                continue;
            }
            let next = self.ids.len() as u64 + 1;
            let id = *self.ids.entry(format!("{}{}", seen.obj.0, seen.obj.1.as_str())).or_insert(next);
            let (x, y) = (seen.area.x - self.area.x, seen.area.y - self.area.y);
            fields.push(json!({"id":id,"password":seen.password,"x":x,"y":y,"width":seen.area.w,"height":seen.area.h}));
            self.shown.push((id, seen.obj, seen.password));
        }
        Ok(fields)
    }

    fn tap(&self, (x, y): (f64, f64)) -> io::Result<()> {
        if !(0.0..f64::from(self.area.w)).contains(&x) || !(0.0..f64::from(self.area.h)).contains(&y) {
            return Err(invalid());
        }
        // The range checks above keep both within the picture, so neither conversion can overflow.
        self.screen.click((self.area.x + x as i32, self.area.y + y as i32))
    }

    async fn focus(&mut self, at: (f64, f64), frame: u64, field: u64) -> io::Result<Value> {
        self.check_frame(frame).await?;
        self.editing = None;
        let (_, obj, password) = self.shown.iter().find(|shown| shown.0 == field).cloned().ok_or_else(invalid)?;
        self.tap(at)?;
        for _ in 0..12 {
            sleep(Duration::from_millis(50)).await;
            if self.reader.focused(&obj).await? == Some(password) {
                self.next_edit += 1;
                self.editing = Some((obj, password, self.next_edit, self.shown_origin.clone()));
                return Ok(json!({"ok":true,"edit":self.next_edit,"password":password}));
            }
        }
        Err(invalid())
    }

    async fn check_frame(&mut self, frame: u64) -> io::Result<()> {
        let current = self.reader.target().await?;
        if frame != self.frame || current.page != self.page || origin(&current.address) != self.shown_origin {
            return Err(invalid());
        }
        Ok(())
    }

    /// Typing goes on only while the same field still has the keyboard and is the same kind.
    async fn check_edit(&mut self, edit: u64) -> io::Result<()> {
        let (obj, password, token, site) = self.editing.clone().ok_or_else(invalid)?;
        let current = self.reader.target().await?;
        if edit != token || current.page != self.page || origin(&current.address) != site || self.reader.focused(&obj).await? != Some(password) {
            return Err(invalid());
        }
        Ok(())
    }

    /// Close a title's tab once it is paused. A tab that still plays is left alone.
    async fn retire_book(&self, address: String, title: &str) -> io::Result<Value> {
        let report = book_player::report(&self.reader, &[address], title).await?;
        if report["matched"] != true {
            return Ok(json!({"ok":true,"gone":true}));
        }
        if report["playing"] != false || report["native_playing"] == true {
            return Ok(json!({"ok":true,"busy":true}));
        }
        let lane = crate::browser::stage::stage().active.clone().ok_or_else(invalid)?;
        let tab = crate::browser::stage::stage().of_lane(&lane).map(|tab| tab.obj.clone()).ok_or_else(invalid)?;
        // The browser keeps one tab open. If the title's is the last, an empty one takes its place.
        if self.tab_strip().await?.len() < 2 {
            self.blank_tab().await?;
        }
        self.shut(&tab).await?;
        Ok(json!({"ok":true,"gone":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_shape_becomes_a_window_no_narrower_than_a_real_one() {
        let (screen, bars) = ((1280, 1024), (0, 87));
        assert_eq!(fit((390, 600), screen, bars), (500, 769 + 87));
        assert_eq!(fit((1000, 650), screen, bars), (1000, 650 + 87));
        // Too tall for the screen: the page gets all the height there is.
        assert_eq!(fit((390, 1600), screen, bars), (500, 1024));
        assert_eq!(fit((5000, 100), screen, bars), (1280, 280 + 87));
    }

    #[test]
    fn the_label_is_the_site_and_never_the_whole_address() {
        assert_eq!(origin("https://books.example:8443/shelf/42?card=7#page"), "https://books.example:8443");
        assert_eq!(origin(FIXTURE), "Sound check");
        assert_eq!(origin("about:blank"), "");
        assert_eq!(origin(""), "");
    }
}
