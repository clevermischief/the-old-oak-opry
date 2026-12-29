//! What is playing now, as a connected app a parent allowed may read it, in the shapes
//! of the playback-sessions contract (`contracts/playback-sessions`). One entry for each
//! listening session a listener has stayed for. Reading starts nothing and keeps nothing.
//! No speaker is named: the app is told which addresses are being heard, and it knows which
//! of its own players plays which address.

use serde::Serialize;

use super::Grant;
use super::catalog::title_entry;
use super::catalog::{Listener, personal_id};
use super::parts::{PartName, part_id};
use crate::direct::Live;
use crate::lock;
use crate::stamp::Stamp;
use crate::trunk::State;
use crate::trunk::Trunk;
use crate::trunk::heard::HEARD_FOR;

/// A clock as it stood when it was observed. The reader counts on by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Clock {
    /// `part` for the chapter or song, `item` for the whole title.
    pub scope: &'static str,
    pub position_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// One listening session.
#[derive(Clone, Debug, Serialize)]
pub struct Playing {
    pub id: String,
    pub item_id: String,
    pub source_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listener: Option<Listener>,
    /// The addresses it is being heard on, by the ids the catalog gives them.
    pub stream_ids: Vec<String>,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<PartName>,
    pub clocks: Vec<Clock>,
    pub rate: f64,
    pub observed_at: Stamp,
    /// What this key may change about the session now. Only with the `controls` grant.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<&'static str>,
    /// What a command for the session reaches, if it takes one.
    #[serde(skip)]
    pub driver: Option<Driver>,
}

/// Where a command for a session goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Driver {
    /// A title Opry plays straight from a library server, by its session's id.
    Direct { id: String, music: bool },
    /// A title the household browser plays: its lane, and the token of the title's start there.
    Browser { lane: String, token: u64, music: bool },
}

/// What a book takes: its place moves by a skip or a chapter, and it plays at a speed.
const BOOK: [&str; 6] = ["play", "pause", "skip", "previous", "next", "rate"];
/// What music takes: a song plays at its own speed, and moves by the song.
const MUSIC: [&str; 4] = ["play", "pause", "previous", "next"];

impl Driver {
    /// The controls a session takes, by the contract's names.
    pub fn offered(&self) -> &'static [&'static str] {
        match self {
            Self::Direct { music, .. } | Self::Browser { music, .. } if *music => &MUSIC,
            _ => &BOOK,
        }
    }
}

/// A media control a connected app sends to a session. Speed is a call of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Play,
    Pause,
    /// Seconds forward, or back when below zero.
    Skip(i32),
    /// The chapter or song before.
    Previous,
    /// The chapter or song after.
    Next,
}

impl Trunk {
    /// Every listening session of the titles this grant may see.
    pub fn catalog_sessions(&self, grant: &Grant) -> Vec<Playing> {
        let live = self.direct_sessions().live();
        let at = self.inner.clock.wall();
        let st = lock(&self.inner.state);
        let mut all = Vec::new();
        for session in live {
            let Some(book) = st.direct.books.get(&session.book) else { continue };
            let source = book.protocol.integration().id;
            if !grant.sees(source) {
                continue;
            }
            let listener = st.direct.accounts.get(&session.account).map(|account| Listener { id: session.account.clone(), label: account.label.clone() });
            let heard_on = st.pulls.streams(&session.account, &session.book);
            let driver = Some(Driver::Direct { id: session.id.clone(), music: session.music });
            all.push(Playing { driver, ..report(session, source, (listener, heard_on), at) });
        }
        all.extend(browser_sessions(&st, grant, at));
        all.sort_by(|a, b| a.id.cmp(&b.id));
        offer(&mut all, grant);
        all
    }
}

/// The commands each session takes now, for a key that may send them.
fn offer(all: &mut [Playing], grant: &Grant) {
    for playing in all.iter_mut().filter(|_| grant.controls) {
        playing.controls = playing.driver.as_ref().map(|driver| driver.offered().to_vec()).unwrap_or_default();
    }
}

fn report(live: Live, source: &str, (listener, stream_ids): (Option<Listener>, Vec<String>), observed_at: Stamp) -> Playing {
    let mut clocks = Vec::new();
    if let Some(part) = &live.part {
        clocks.push(Clock { scope: "part", position_ms: ms(part.position), duration_ms: part.length.map(ms) });
    }
    if let Some((position, duration)) = live.whole {
        clocks.push(Clock { scope: "item", position_ms: ms(position), duration_ms: Some(ms(duration)) });
    }
    Playing {
        id: live.id,
        item_id: live.book,
        source_id: source.to_owned(),
        listener,
        stream_ids,
        state: if live.paused { "paused" } else { "playing" },
        part: live.part.map(|part| PartName { number: part.number, title: part.title }),
        clocks,
        rate: live.speed,
        observed_at,
        controls: Vec::new(),
        driver: None,
    }
}

/// The titles the household browser is playing, from what each title's own player said
/// last. A title plays one way for everyone, so it names no listener. Its speed is the one its
/// player last confirmed, and the title's own until a player has. A title is listed once
/// its listener stayed and the player confirmed it plays.
fn browser_sessions(st: &State, grant: &Grant, at: Stamp) -> Vec<Playing> {
    let mut all = Vec::new();
    for (lane, root) in &st.roots {
        let Some(selection) = root.browser.selection.as_ref().filter(|s| s.current.is_some()) else { continue };
        let Some(heard) = selection.heard.as_ref().filter(|heard| at.0.saturating_sub(heard.at.0) <= HEARD_FOR) else { continue };
        let Some(branch) = st.branches.get(&selection.branch) else { continue };
        let Some(entry) = title_entry(st, branch, false).filter(|entry| grant.sees(&entry.item.source)) else { continue };
        let Some(edition) = branch.def.book.as_ref().and_then(|book| book.editions.first()) else { continue };
        let live = Live {
            id: format!("{lane}.{}", selection.token),
            account: String::new(),
            book: branch.def.id.clone(),
            paused: !heard.playing,
            speed: selection.rate.map_or(1.0, |percent| f64::from(percent) / 100.0),
            part: heard.part(edition),
            whole: heard.whole,
            music: edition.music.is_some(),
        };
        let heard_on = if branch.has_listener() { vec![branch.def.id.clone()] } else { Vec::new() };
        let driver = Some(Driver::Browser { lane: lane.clone(), token: selection.token, music: edition.music.is_some() });
        all.push(Playing { driver, ..report(live, &entry.item.source, (None, heard_on), heard.at) });
    }
    all
}

fn ms(seconds: f64) -> u64 {
    (seconds.max(0.0) * 1000.0).round() as u64
}

/// The catalog's id for one of a title's addresses: the title's own or a listener's own, for
/// the whole of it or for one part.
pub(in crate::trunk) fn stream_id(item: &str, account: Option<&str>, part: Option<u32>) -> String {
    let whole = account.map_or_else(|| item.to_owned(), |account| personal_id(item, account));
    match part.and_then(|number| usize::try_from(number).ok()) {
        Some(number) => part_id(&whole, number),
        None => whole,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct::LivePart;
    use crate::trunk::heard::Heard;

    fn live(part: Option<LivePart>, whole: Option<(f64, f64)>) -> Live {
        Live { id: "s1".into(), account: "acct1".into(), book: "dbook1".into(), paused: false, speed: 1.25, part, whole, music: false }
    }

    #[test]
    fn a_book_is_reported_with_its_chapter_and_both_clocks() {
        let part = LivePart { number: 2, title: "Chapter 1".into(), position: 4.4, length: Some(1057.7) };
        let listener = Listener { id: "acct1".into(), label: "Sam".into() };
        let made = report(live(Some(part), Some((16.0, 24749.0))), "shelf", (Some(listener), vec!["dbook1.acct1.part-1".into()]), Stamp(1_796_460_694));
        let wanted = serde_json::json!({
            "id": "s1", "item_id": "dbook1", "source_id": "shelf", "listener": {"id": "acct1", "label": "Sam"},
            "stream_ids": ["dbook1.acct1.part-1"], "state": "playing", "part": {"number": 2, "title": "Chapter 1"},
            "clocks": [{"scope": "part", "position_ms": 4400, "duration_ms": 1_057_700}, {"scope": "item", "position_ms": 16000, "duration_ms": 24_749_000}],
            "rate": 1.25, "observed_at": "2026-12-05T08:51:34Z",
        });
        assert_eq!(serde_json::to_value(made).unwrap(), wanted);
    }

    #[test]
    fn a_song_has_one_clock_and_a_title_with_no_parts_has_no_part() {
        let song = LivePart { number: 3, title: "Third".into(), position: 61.0, length: None };
        let mut paused = live(Some(song), None);
        paused.paused = true;
        let made = report(paused, "music", (None, Vec::new()), Stamp(0));
        assert_eq!((made.state, made.clocks.as_slice()), ("paused", [Clock { scope: "part", position_ms: 61_000, duration_ms: None }].as_slice()));
        assert!(serde_json::to_value(&made).unwrap().get("listener").is_none());
        let plain = report(live(None, Some((5.0, 100.0))), "shelf", (None, Vec::new()), Stamp(0));
        assert_eq!((plain.part, plain.clocks.len()), (None, 1));
    }

    /// A trunk whose browser plays one title, and what its player said at 100 seconds.
    fn browser_playing(heard: Option<Heard>) -> State {
        use crate::secret::Key;
        use crate::store::{self, BookDetails, ChapterEntry, Edition, Kind};
        use crate::trunk::{Branch, Root, selection::Selection};
        let built = crate::integrations::built_in().iter().find(|built| built.books().is_some()).unwrap();
        let site = built.books().unwrap().origin().to_owned();
        let mut st = State::blank();
        st.book_integrations.entry(crate::browser::ROOT.to_owned()).or_default().insert(built.id.to_owned());
        let def = store::Root {
            id: "browser".into(),
            name: "browser".into(),
            kind: Kind::Browser,
            enabled: true,
            created_at: Stamp(0),
            library: None,
            catalog: None,
            catalog_issue: None,
        };
        st.roots.insert("browser".into(), Root::new(def));
        let chapter_list =
            ["Opening", "Chapter 1"].iter().map(|label| ChapterEntry { label: (*label).into(), duration_seconds: Some(60), finished: false }).collect();
        let edition = Edition {
            page_check: None,
            files_page: None,
            no_files: None,
            chapters: Vec::new(),
            site,
            item: "1".into(),
            last_copy: None,
            details: BookDetails { chapter_list, ..Default::default() },
            music: None,
        };
        let def = store::Branch {
            id: "t1".into(),
            root_id: "browser".into(),
            label: "Title".into(),
            key: Key::from_value(String::from("k")),
            created_at: Stamp(0),
            speaker: None,
            book: Some(store::Book { editions: vec![edition] }),
        };
        st.branches.insert("t1".into(), Branch { def, report: None, session: None, lane: None });
        let selection = Selection {
            title: "Title".into(),
            token: 7,
            copies: Vec::new(),
            current: Some("https://site/1".into()),
            reopen: false,
            silent: false,
            branch: "t1".into(),
            heard,
            rate: None,
        };
        st.roots.get_mut("browser").unwrap().browser.selection = Some(selection);
        st
    }

    fn every_source() -> Grant {
        Grant { app: "a1".into(), sources: None, groups: None, sessions: true, files: false, listening: false, controls: false }
    }

    #[test]
    fn a_title_the_browser_plays_is_reported_from_what_its_player_said_last() {
        let heard = Heard { at: Stamp(100), playing: true, whole: Some((70.0, 120.0)), chapter: Some("Chapter 1".into()) };
        let st = browser_playing(Some(heard));
        let source = st.book_integrations.get(crate::browser::ROOT).and_then(|s| s.first()).unwrap().clone();
        let made = browser_sessions(&st, &every_source(), Stamp(105));
        let wanted = serde_json::json!([{
            "id": "browser.7", "item_id": "t1", "source_id": source, "stream_ids": [], "state": "playing", "part": {"number": 2, "title": "Chapter 1"},
            "clocks": [{"scope": "part", "position_ms": 10000, "duration_ms": 60000}, {"scope": "item", "position_ms": 70000, "duration_ms": 120_000}],
            "rate": 1.0, "observed_at": "1970-01-01T00:01:40Z",
        }]);
        assert_eq!(serde_json::to_value(made).unwrap(), wanted);
        assert!(browser_sessions(&st, &every_source(), Stamp(100 + HEARD_FOR + 1)).is_empty(), "a reading the loop stopped renewing");
        let other = Grant { sources: Some(["other".to_owned()].into()), ..every_source() };
        assert!(browser_sessions(&st, &other, Stamp(105)).is_empty(), "a source the app may not see");
        assert!(browser_sessions(&browser_playing(None), &every_source(), Stamp(105)).is_empty(), "nothing heard yet");
    }

    #[test]
    fn a_browser_title_says_the_speed_its_player_confirmed_and_takes_a_new_one() {
        let heard = Heard { at: Stamp(100), playing: true, whole: Some((70.0, 120.0)), chapter: None };
        let mut st = browser_playing(Some(heard));
        let made = browser_sessions(&st, &every_source(), Stamp(105));
        assert_eq!((made[0].rate, &made[0].driver), (1.0, &Some(Driver::Browser { lane: "browser".into(), token: 7, music: false })));
        st.roots.get_mut("browser").unwrap().browser.selection.as_mut().unwrap().rate = Some(125);
        assert_eq!(browser_sessions(&st, &every_source(), Stamp(105))[0].rate, 1.25);
        // A song plays at its own speed and moves by the song.
        let edition = &mut st.branches.get_mut("t1").unwrap().def.book.as_mut().unwrap().editions[0];
        edition.music = Some(crate::store::Music::default());
        let driver = browser_sessions(&st, &every_source(), Stamp(105))[0].driver.clone().unwrap();
        assert_eq!(driver.offered(), ["play", "pause", "previous", "next"]);
    }

    #[test]
    fn only_a_key_with_the_grant_is_told_a_session_takes_a_speed() {
        let made = |driver: Option<Driver>| Playing { driver, ..report(live(None, Some((5.0, 100.0))), "shelf", (None, Vec::new()), Stamp(0)) };
        let book = Driver::Direct { id: "s1".into(), music: false };
        let mut all = vec![made(Some(book)), made(None)];
        offer(&mut all, &every_source());
        assert!(serde_json::to_value(&all[0]).unwrap().get("controls").is_none(), "a key without the grant");
        offer(&mut all, &Grant { controls: true, ..every_source() });
        let offered = serde_json::json!(["play", "pause", "skip", "previous", "next", "rate"]);
        assert_eq!(serde_json::to_value(&all[0]).unwrap()["controls"], offered);
        assert!(all[1].controls.is_empty(), "a session that takes no command");
        assert!(serde_json::to_value(&all[0]).unwrap().get("driver").is_none(), "where a command goes is the service's own");
    }

    #[test]
    fn an_address_is_named_as_the_catalog_names_it() {
        assert_eq!(stream_id("dbook1", None, None), "dbook1");
        assert_eq!(stream_id("dbook1", Some("acct1"), None), "dbook1.acct1");
        assert_eq!(stream_id("dbook1", None, Some(4)), "dbook1.part-4");
        assert_eq!(stream_id("dbook1", Some("acct1"), Some(26)), "dbook1.acct1.part-26");
    }
}
