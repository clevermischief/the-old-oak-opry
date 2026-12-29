//! Start a title through its official listening page only after qualified demand.
use super::{BookCommand, Gesture, book_end, forward};
use crate::trunk::Trunk;
use serde_json::Value;
use std::{
    io,
    time::{Duration, Instant},
};
use tokio::time::sleep;

async fn at(socket: &str, address: &str, title: &str, fresh: bool) -> Option<Value> {
    forward(socket, &Gesture::BookAt { address: address.into(), title: title.into(), fresh })
        .await
        .ok()
        .filter(|v| v["matched"] == true || v["prepared"] == true || v["access_unconfirmed"] == true)
}

async fn pause_started(socket: &str, address: &str, title: &str, started: bool) {
    if started && at(socket, address, title, false).await.is_some_and(|r| r["playing"] == true) {
        let _ = transport(socket, address, title, BookCommand::Pause).await;
    }
}

pub(super) async fn transport(socket: &str, address: &str, title: &str, cmd: BookCommand) -> Option<Value> {
    forward(socket, &Gesture::ControlBook { addresses: vec![address.into()], title: title.into(), cmd }).await.ok()
}

async fn playing_elsewhere(socket: &str, address: &str, title: &str) -> bool {
    use crate::integrations::SavedBooks;
    // Paged players (Libro.fm, Audible) either have no remote output device or report `away` directly in BookAt.
    let needs_check = SavedBooks::for_address(address).is_some_and(|s| s.paged.is_none()) || SavedBooks::music_at(address).is_some();
    if !needs_check {
        return false;
    }
    let inspect = Gesture::InspectBook { addresses: vec![address.into()], title: title.into() };
    forward(socket, &inspect).await.is_ok_and(|report| report["away"] == true)
}

/// The first and the last chapter's label, for a player whose clock counts one chapter at a time.
fn edges(trunk: &Trunk, root: &str, token: u64) -> (Option<String>, Option<String>) {
    let list = trunk.selected_title(root, token).and_then(|id| trunk.saved_contents(&id)).unwrap_or_default();
    (list.first().map(|chapter| chapter.label.clone()), book_end::last_label(&list).map(str::to_owned))
}

/// The title has nothing more to play in its book: end its stream, then set the book back to its
/// beginning while nobody hears it, so the next listener starts there.
async fn finish(trunk: &Trunk, socket: &str, token: u64, (root, address, title): (&str, &str, &str), first: Option<&str>) {
    if trunk.finish_selection(root, token) && !book_end::rewind(socket, address, title, first).await {
        tracing::warn!(root, "a finished book could not be set back to its beginning");
    }
}

/// Shows a title's listening page, unless the tab has it already. Says whether it was opened now.
async fn open_page(socket: &str, address: &str, title: &str, reopen: bool, wanted: impl Fn() -> bool) -> Option<bool> {
    let opening = at(socket, address, title, true).await.is_none() || reopen;
    if opening && (!wanted() || forward(socket, &Gesture::CatalogOpen { address: address.into() }).await.is_err()) {
        return None;
    }
    Some(opening)
}

/// Asks a title's player to play. `None`: the account plays it somewhere else, or nobody wants it
/// now. Otherwise, whether the player took the command.
async fn press_play(socket: &str, address: &str, title: &str, wanted: impl Fn() -> bool) -> Option<bool> {
    if playing_elsewhere(socket, address, title).await || !wanted() {
        return None;
    }
    let result = transport(socket, address, title, BookCommand::Play).await;
    Some(!result.is_some_and(|r| r["pending"] == true || r["matched"] == false))
}

/// Wall-clock deadline for a cold page to load its player and start playing.
const START_BUDGET: Duration = Duration::from_secs(20);
/// Minimum confirmation window after pressing Play so a slow page never times out mid-start.
const AFTER_PLAY_BUDGET: Duration = Duration::from_secs(8);
/// Retry Play if a web player (e.g. Spotify) ignored an early click while still initializing.
const RETRY_PLAY_AFTER: Duration = Duration::from_millis(2500);
const MAX_PLAY_ATTEMPTS: u8 = 3;

async fn poll_wait(attempt: usize, opening: bool) {
    if attempt > 0 || opening {
        sleep(Duration::from_millis(if attempt < 12 { 100 } else { 250 })).await;
    }
}

fn should_press_play(asked_at: Option<tokio::time::Instant>, attempts: u8, report: &Value) -> bool {
    if report["access_unconfirmed"] == true {
        return false;
    }
    match asked_at {
        None => true,
        Some(at) => attempts < MAX_PLAY_ATTEMPTS && report["playing"] != true && at.elapsed() >= RETRY_PLAY_AFTER,
    }
}

async fn drive_start(
    socket: &str,
    (address, title): (&str, &str),
    (opening, first, last): (bool, Option<&str>, Option<&str>),
    wanted: impl Fn() -> bool,
    confirm: impl FnOnce() -> bool,
) -> bool {
    let mut deadline = tokio::time::Instant::now() + START_BUDGET;
    let (mut attempt, mut asked_at, mut play_attempts) = (0usize, None, 0u8);
    let mut rewound = false;
    while tokio::time::Instant::now() < deadline {
        poll_wait(attempt, opening).await;
        attempt += 1;
        if !wanted() {
            pause_started(socket, address, title, opening || asked_at.is_some()).await;
            return false;
        }
        let Some(report) = at(socket, address, title, false).await else { continue };
        if report["away"] == true {
            return false;
        }
        if report["matched"] == true && report["playing"] == true && report["native_playing"] == true {
            let kept = confirm();
            pause_started(socket, address, title, !kept && (opening || asked_at.is_some())).await;
            return kept;
        }
        if !wanted() || !should_press_play(asked_at, play_attempts, &report) {
            continue;
        }
        if !rewound && book_end::stands_at_end(&report, last) {
            // It was finished somewhere else, or could not be set back when it ended.
            rewound = true;
            book_end::rewind(socket, address, title, first).await;
            continue;
        }
        match press_play(socket, address, title, &wanted).await {
            Some(true) => {
                let now = tokio::time::Instant::now();
                asked_at = Some(now);
                play_attempts += 1;
                deadline = deadline.max(now + AFTER_PLAY_BUDGET);
            }
            Some(false) => {}
            None => return false,
        }
    }
    pause_started(socket, address, title, opening || asked_at.is_some()).await;
    false
}

async fn start(trunk: &Trunk, socket: &str, (token, reopen): (u64, bool), (root, address, title): (&str, &str, &str)) -> bool {
    let wanted = || trunk.selection(root).is_some_and(|s| s.token == token);
    if !wanted() {
        return false;
    }
    let Some(opening) = open_page(socket, address, title, reopen, wanted).await else { return false };
    let (first, last) = edges(trunk, root, token);
    drive_start(socket, (address, title), (opening, first.as_deref(), last.as_deref()), wanted, || trunk.confirm_selection(root, token, address.into())).await
}

/// As a title starts, its own player says the speed it plays at and, the first time, exactly
/// how long the book is. Both are kept.
async fn note_length(trunk: &Trunk, socket: &str, token: u64, (root, address, title): (&str, &str, &str)) {
    let look = Gesture::InspectBook { addresses: vec![address.into()], title: title.into() };
    let Ok(state) = forward(socket, &look).await else { return };
    if let Some(percent) = state["speed_percent"].as_u64().and_then(|n| u16::try_from(n).ok()) {
        trunk.note_rate(root, token, percent);
    }
    if let Some(id) = trunk.title_missing_length(root, token)
        && let Some(seconds) = super::seeking::book_length(&state)
    {
        let _ = trunk.note_length(&id, seconds);
    }
}

async fn retire_idle(trunk: &Trunk, socket: &str, root: &str, navigation: &tokio::sync::RwLock<()>) {
    let _lock = navigation.write().await;
    if let Some(book) = trunk.idle_book(root) {
        let gesture = Gesture::RetireBook { address: book.0.clone(), title: book.1.clone() };
        if forward(socket, &gesture).await.is_ok_and(|v| v["gone"] == true) {
            trunk.retired_book(root, &book);
        }
    }
}

/// Reads the player of the title a lane plays, and ends the title when its book is over or its
/// player shows something else.
async fn follow(trunk: &Trunk, socket: &str, token: u64, (root, address, title): (&str, &str, &str), ending: &mut book_end::Ending) {
    let report = at(socket, address, title, false).await;
    trunk.note_heard(root, token, report.as_ref());
    if crate::integrations::SavedBooks::music_at(address).is_some() {
        trunk.music_output(root, token, report.as_ref().is_some_and(|r| r["local_output"] == true));
    } else {
        let (first, last) = edges(trunk, root, token);
        if ending.over(token, report.as_ref(), last.as_deref(), Instant::now()) {
            return finish(trunk, socket, token, (root, address, title), first.as_deref()).await;
        }
    }
    if !report.is_some_and(|r| r["matched"] == true) {
        trunk.fail_selection(root, token);
    }
}

async fn start_copies(trunk: &Trunk, socket: &str, root: &str, selection: &crate::trunk::Selection) {
    for copy in &selection.copies {
        if start(trunk, socket, (selection.token, selection.reopen), (root, &copy.address, &selection.title)).await {
            note_length(trunk, socket, selection.token, (root, &copy.address, &selection.title)).await;
            return;
        }
    }
    trunk.doubt(root, selection.token);
    trunk.fail_selection(root, selection.token);
}

pub(super) async fn serve(trunk: &Trunk, socket: &str, root: &str) -> io::Result<()> {
    let navigation = trunk.browser_navigation(root).map_err(io::Error::other)?;
    let mut changes = trunk.subscribe();
    let mut ending = book_end::Ending::default();
    let mut next_retire = tokio::time::Instant::now();
    loop {
        let Some(selection) = trunk.selection(root) else {
            if tokio::time::Instant::now() >= next_retire && trunk.idle_book(root).is_some() {
                retire_idle(trunk, socket, root, &navigation).await;
                next_retire = tokio::time::Instant::now() + Duration::from_secs(15);
            }
            tokio::select! {
                _ = changes.changed() => {}
                () = sleep(Duration::from_millis(350)) => {}
            }
            continue;
        };
        let page = navigation.write().await;
        if !trunk.selection(root).is_some_and(|s| s.token == selection.token) {
            continue;
        }
        if let Some(address) = selection.current {
            follow(trunk, socket, selection.token, (root, &address, &selection.title), &mut ending).await;
            // Let the phone see this tab between polls, including while both lanes play.
            drop(page);
            sleep(Duration::from_millis(350)).await;
        } else {
            start_copies(trunk, socket, root, &selection).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    async fn spawn_fake_agent(handler: impl Fn(Value) -> Value + Send + Sync + 'static) -> (String, tokio::task::JoinHandle<()>) {
        let id = getrandom::u64().unwrap();
        let path = format!("/tmp/opry-playback-test-{id}.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut line = Vec::new();
                    if BufReader::new(&mut stream).read_until(b'\n', &mut line).await.is_ok()
                        && let Ok(req) = serde_json::from_slice::<Value>(&line)
                    {
                        let reply = handler(req);
                        let _ = stream.write_all(&serde_json::to_vec(&reply).unwrap()).await;
                    }
                });
            }
        });
        (path, task)
    }

    #[tokio::test(start_paused = true)]
    async fn slow_page_within_budget_starts_without_self_pausing() {
        let start_at = tokio::time::Instant::now();
        let plays = Arc::new(Mutex::new(Vec::<tokio::time::Instant>::new()));
        let pauses = Arc::new(Mutex::new(0usize));
        let (p_log, z_log) = (plays.clone(), pauses.clone());
        let (sock, task) = spawn_fake_agent(move |req| {
            let action = req["view"]["action"].as_str().unwrap_or("");
            match action {
                "control_book" => match req["view"]["cmd"].as_str() {
                    Some("play") => {
                        p_log.lock().unwrap().push(tokio::time::Instant::now());
                        json!({"ok":true,"matched":true})
                    }
                    Some("pause") => {
                        *z_log.lock().unwrap() += 1;
                        json!({"ok":true,"matched":true})
                    }
                    _ => json!({"ok":true}),
                },
                "book_at" => {
                    // Page takes 9.5 s to draw its player (longer than the old 7.2 s cap),
                    // then takes 1.5 s after Play to start native audio.
                    let ready = start_at.elapsed() >= Duration::from_millis(9_500);
                    let playing = p_log.lock().unwrap().first().is_some_and(|at| at.elapsed() >= Duration::from_millis(1_500));
                    json!({"ok":true,"matched":ready,"playing":playing,"native_playing":playing})
                }
                _ => json!({"ok":true}),
            }
        })
        .await;
        let ok = drive_start(&sock, ("https://example.test/book", "Test"), (true, None, None), || true, || true).await;
        task.abort();
        let _ = std::fs::remove_file(&sock);
        assert!(ok, "a 9.5 s page load must still start within START_BUDGET + AFTER_PLAY_BUDGET");
        assert_eq!(plays.lock().unwrap().len(), 1);
        assert_eq!(*pauses.lock().unwrap(), 0, "playback must not self-pause after pressing Play");
    }

    #[tokio::test(start_paused = true)]
    async fn ignored_early_play_click_is_retried_until_player_starts() {
        let plays = Arc::new(Mutex::new(Vec::<tokio::time::Instant>::new()));
        let pauses = Arc::new(Mutex::new(0usize));
        let (p_log, z_log) = (plays.clone(), pauses.clone());
        let (sock, task) = spawn_fake_agent(move |req| {
            let action = req["view"]["action"].as_str().unwrap_or("");
            match action {
                "control_book" => match req["view"]["cmd"].as_str() {
                    Some("play") => {
                        p_log.lock().unwrap().push(tokio::time::Instant::now());
                        json!({"ok":true,"matched":true})
                    }
                    Some("pause") => {
                        *z_log.lock().unwrap() += 1;
                        json!({"ok":true,"matched":true})
                    }
                    _ => json!({"ok":true}),
                },
                "book_at" => {
                    // First Play click is ignored while the web player boots; second click starts audio.
                    let started = p_log.lock().unwrap().len() >= 2;
                    json!({"ok":true,"prepared":true,"matched":started,"playing":started,"native_playing":started})
                }
                _ => json!({"ok":true}),
            }
        })
        .await;
        let ok = drive_start(&sock, ("https://example.test/playlist", "Test"), (true, None, None), || true, || true).await;
        task.abort();
        let _ = std::fs::remove_file(&sock);
        let times = plays.lock().unwrap().clone();
        assert!(ok, "a player that ignores an early Play click must succeed on retry");
        assert_eq!(times.len(), 2, "expected exactly two Play attempts");
        assert!(times[1].duration_since(times[0]) >= RETRY_PLAY_AFTER);
        assert_eq!(*pauses.lock().unwrap(), 0);
    }
}
