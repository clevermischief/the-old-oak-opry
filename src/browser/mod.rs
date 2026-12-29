//! The household browser: the view of it, and its listening sessions, one tab each.
#[cfg(unix)]
mod agent;
#[cfg(unix)]
mod native;
#[cfg(unix)]
mod router;
#[cfg_attr(not(unix), allow(dead_code))]
mod routing;
mod sessions;
mod sites;
#[cfg(unix)]
mod stage;
mod status;
#[cfg_attr(not(unix), allow(dead_code))]
mod tabname;
use sessions::SessionQuery;
pub use sessions::{DEFAULT_LANES, DEFAULT_POOL, MOST_LANES, PoolConfig, pool_lane_id, pool_of_root, pool_primary_root, primary_root_of, valid_pool_name};
pub(crate) use sessions::{Sockets, further_lane};
#[cfg(unix)]
pub use status::check as health_check;
pub(crate) use status::route as status_route;
#[cfg_attr(not(unix), allow(dead_code))]
mod book_end;
mod seek_track;
pub(crate) use seek_track::seek_track;
mod seeking;
pub(crate) use seeking::{SeekTarget, same_chapter_label};
mod catalog;
mod collection;
mod controls;
pub(crate) use controls::{Controls, Offered, Rated};
#[cfg(unix)]
mod quiet_seek;
mod saved_books;
mod shelf;
pub(crate) mod upkeep;
pub(crate) use catalog::CardScope;
pub(crate) use collection::collection_route;
pub(crate) use library::integrations_route;
#[cfg(unix)]
mod cdp;
#[cfg(unix)]
mod desk;
#[cfg(unix)]
mod diagnostics;
#[cfg(unix)]
mod fields;
mod filling;
mod library;
#[cfg(unix)]
mod link;
#[cfg(unix)]
mod playback;
#[cfg(unix)]
pub(crate) mod transfer;
#[cfg(unix)]
mod view;

use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{StatusCode, header::CACHE_CONTROL};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::CatalogRoutes;
use crate::store::Kind;
use crate::trunk::Trunk;
use std::sync::Arc;
use tokio::sync::RwLock;

pub const ROOT: &str = "browser-trial";

/// Only these gestures can cross from the phone into the browser container.
#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Gesture {
    ViewPresent,
    Picture {
        width: u32,
        height: u32,
        live: bool,
    },
    Tap {
        x: f64,
        y: f64,
        frame: u64,
    },
    Focus {
        x: f64,
        y: f64,
        frame: u64,
        field: u64,
    },
    Scroll {
        delta: i32,
    },
    Text {
        text: String,
        edit: u64,
    },
    Key {
        key: String,
        edit: Option<u64>,
    },
    Open {
        address: String,
    },
    OpenIdle {
        address: String,
    },
    InspectLibrary {
        origin: String,
        loan_path: String,
    },
    BookAt {
        address: String,
        title: String,
        #[serde(default)]
        fresh: bool,
    },
    RetireBook {
        address: String,
        title: String,
    },
    InspectBook {
        addresses: Vec<String>,
        title: String,
    },
    ReadContents {
        addresses: Vec<String>,
        title: String,
    },
    ChooseChapter {
        address: String,
        title: String,
        number: usize,
        label: String,
    },
    BookSpeed {
        addresses: Vec<String>,
        title: String,
        percent: Option<u16>,
    },
    SeekBook {
        addresses: Vec<String>,
        title: String,
        target: SeekTarget,
    },
    ControlBook {
        addresses: Vec<String>,
        title: String,
        cmd: BookCommand,
    },
    BookDetails {
        site: String,
        item: String,
        title: String,
    },
    CatalogOpen {
        address: String,
    },
    SavedBooks {
        id: String,
        #[serde(default)]
        scan: bool,
    },
    /// The rows of one page of a library that is shown in pages.
    ShelfPage {
        id: String,
        page: u16,
    },
    /// The covers of a few rows on one page, and whether others offer a single file.
    ShelfRows {
        id: String,
        page: u16,
        covers: Vec<String>,
        files: Vec<String>,
    },
    ReadTracks {
        address: String,
        title: String,
    },
    ChooseTrack {
        address: String,
        title: String,
        number: usize,
        item: String,
    },
    MusicControl {
        address: String,
        title: String,
        control: MusicControl,
    },
    /// The logo of whichever of these libraries the page showing is about.
    LibraryArt {
        origin: String,
        path: String,
        libraries: Vec<String>,
    },
    CatalogRead {
        origin: String,
        routes: CatalogRoutes,
        count: Option<usize>,
        #[serde(default)]
        libraries: std::collections::BTreeMap<String, usize>,
    },
    Back,
    Reload,
    Fixture,
    Wipe,
    /// Bring one of the browser's tabs to the front, by the number the tab list gave it.
    ShowTab {
        tab: u64,
    },
    CloseTab {
        tab: u64,
    },
    /// What a screen reader would be told about the page that is showing. It changes nothing.
    Outline,
    /// One step of fetching a purchased file in a tab of its own.
    Transfer {
        step: TransferStep,
        selection: crate::purchases::Selection,
        link: Option<String>,
    },
}

/// What a purchased file's tab is asked to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TransferStep {
    /// Open the library page and read the edition's file link.
    Offer,
    /// Hand that link to the browser.
    Start,
    /// Keep the browser awake while the file arrives.
    Hold,
    /// Check in the browser's own list where the file came from, and forget the entry.
    Receipt,
    /// Stop a file that is still arriving, and close the tab.
    Cancel,
    Done,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BookCommand {
    Play,
    Pause,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MusicControl {
    Previous,
    Next,
    Shuffle,
    Repeat,
}

#[derive(Clone)]
struct Door {
    trunk: Trunk,
    sockets: Sockets,
    /// The lane whose tab the door acts in.
    root: String,
    /// The root whose integration and loans the door reads and saves. A sync may act in a lane
    /// other than its own (`trunk/chores.rs`).
    home: String,
    socket: Arc<str>,
    navigation: Arc<RwLock<()>>,
    filling: filling::Filling,
    shelf: shelf::Shelf,
}

pub(crate) fn routes(trunk: Trunk, sockets: Sockets) -> Router {
    let door = Door::primary(trunk, sockets);
    Router::new()
        .route("/api/browser", post(gesture))
        .route("/api/browser/address", axum::routing::put(address))
        .merge(library::routes())
        .merge(sites::routes())
        .merge(catalog::routes())
        .merge(saved_books::routes())
        .layer(axum::middleware::from_fn(crate::api::require_principal))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(door)
}

async fn address(
    State(door): State<Door>,
    axum::Extension(principal): axum::Extension<crate::auth::Principal>,
    session: SessionQuery,
    _: crate::api::Body<serde_json::Map<String, Value>>,
) -> Result<impl IntoResponse, crate::api::Problem> {
    let door = door.for_session(&session)?;
    crate::auth::scope::require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(door.trunk.browser_address(session.root())?)))
}

async fn gesture(
    State(door): State<Door>,
    axum::Extension(principal): axum::Extension<crate::auth::Principal>,
    session: SessionQuery,
    Json(action): Json<Gesture>,
) -> Response {
    if let Err(problem) = crate::auth::scope::require_manage_browser(&principal, door.trunk.db(), session.root()) {
        return problem.into_response();
    }
    let Ok(door) = door.for_session(&session) else { return StatusCode::NOT_FOUND.into_response() };
    if matches!(action, Gesture::Wipe) && !principal.is_super_admin() {
        let primary = primary_root_of(&door.root).unwrap_or_default();
        if !door.trunk.db().groups_for_browser(&primary).is_ok_and(|groups| groups.len() == 1) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let editing = matches!(action, Gesture::Focus { .. } | Gesture::Text { .. } | Gesture::Key { edit: Some(_), .. });
    if !door.sockets.may_operate(&door.root, &principal, editing) {
        return StatusCode::LOCKED.into_response();
    }
    if matches!(
        action,
        Gesture::BookAt { .. }
            | Gesture::InspectBook { .. }
            | Gesture::RetireBook { .. }
            | Gesture::ReadContents { .. }
            | Gesture::ChooseChapter { .. }
            | Gesture::BookSpeed { .. }
            | Gesture::SeekBook { .. }
            | Gesture::ControlBook { .. }
            | Gesture::BookDetails { .. }
            | Gesture::OpenIdle { .. }
            | Gesture::InspectLibrary { .. }
            | Gesture::CatalogOpen { .. }
            | Gesture::LibraryArt { .. }
            | Gesture::CatalogRead { .. }
            | Gesture::SavedBooks { .. }
            | Gesture::ShelfPage { .. }
            | Gesture::ShelfRows { .. }
            | Gesture::ReadTracks { .. }
            | Gesture::ChooseTrack { .. }
            | Gesture::MusicControl { .. }
            | Gesture::Transfer { .. }
    ) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    door.shelf.viewed(&door.root, door.trunk.now());
    let Ok(_navigation) = door.navigation.try_read() else {
        return StatusCode::CONFLICT.into_response();
    };
    // Looking at a tab, or picking one from the list, changes no page. Anything else waits while a title plays in this session.
    let looks = matches!(action, Gesture::Picture { .. } | Gesture::ViewPresent | Gesture::Outline | Gesture::ShowTab { .. } | Gesture::CloseTab { .. });
    if door.trunk.book_in_use(&door.root) && !looks {
        return StatusCode::CONFLICT.into_response();
    }
    let enabled = door.trunk.snapshot().roots.iter().any(|r| r.id == door.root && r.kind == Kind::Browser && r.enabled);
    let answer = if enabled { forward(&door.socket, &action).await } else { Err(StatusCode::NOT_FOUND) };
    if !principal.feed_access_current(door.trunk.db()) || !crate::auth::scope::can_manage_browser(&principal, door.trunk.db(), &door.root) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !door.sockets.may_operate(&door.root, &principal, false) {
        return StatusCode::LOCKED.into_response();
    }
    if matches!(action, Gesture::Wipe) && answer.as_ref().is_ok_and(|v| v["ok"] == true) {
        door.trunk.direct_sessions().purchased.invalidate(None);
    }
    let mut response = match answer {
        Ok(value) => Json(value).into_response(),
        Err(status) => status.into_response(),
    };
    response.headers_mut().insert(CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    response
}

#[cfg(unix)]
async fn forward(socket: &str, action: &Gesture) -> Result<Value, StatusCode> {
    // The agent starts one tab at a time, so that each tab's sound can be told apart. It says
    // "waiting" while another session's tab is starting, and the same thing is asked again shortly.
    for _ in 0..30 {
        let result = link::request(socket, &serde_json::json!({"view": action})).await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        match result.get("ok").and_then(Value::as_bool) {
            Some(true) if result["waiting"] == true => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
            Some(true) => return Ok(result),
            _ => return Err(StatusCode::CONFLICT),
        }
    }
    Err(StatusCode::CONFLICT)
}

#[cfg(not(unix))]
async fn forward(_: &str, _: &Gesture) -> Result<Value, StatusCode> {
    Err(StatusCode::SERVICE_UNAVAILABLE)
}

#[cfg(unix)]
pub use agent::serve;
#[cfg(unix)]
pub use agent::watch_playback;
#[cfg(unix)]
pub use link::supervise;
