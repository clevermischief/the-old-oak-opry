//! Parent actions for an integration that lists saved books in its browser.
use super::{Door, Gesture, forward, sessions::SessionQuery};
use crate::api::{Body, Problem};
use crate::auth::Principal;
use crate::auth::scope::require_manage_browser;
use crate::integrations::SavedBooks;
use crate::trunk::Error;
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::header::CACHE_CONTROL,
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

const PLAYER_OPENING: Duration = Duration::from_secs(15);

pub(super) fn routes() -> Router<Door> {
    Router::new()
        .route("/api/integrations/{id}/open", post(open))
        .route("/api/integrations/{id}/books", post(read))
        .route("/api/integrations/{id}/sync", get(progress).post(sync))
        .route("/api/integrations/{id}/books/{item}", post(add))
}

fn installed(door: &Door, id: &str) -> Result<SavedBooks, Error> {
    crate::integrations::find(id)
        .and_then(|built| built.books())
        .filter(|_| door.trunk.books_installed_for(&door.root, id))
        .ok_or_else(|| Error::NotFound("Set up the integration first.".into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    item: Option<String>,
}

async fn open(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Path(id): Path<String>,
    Body(input): Body<Open>,
) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    let setup = installed(&door, &id)?;
    let address = match input.item {
        Some(item) => setup.saved_address(&item).ok_or_else(|| Error::Invalid("Choose a saved book.".into()))?,
        None => setup.library_address(),
    };
    let _navigation = door.navigation.write().await;
    door.trunk.idle_library_token(&door.root)?;
    forward(&door.socket, &Gesture::OpenIdle { address }).await.map_err(|_| Error::Cannot("The browser could not open the site.".into()))?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn read(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    installed(&door, &id)?;
    let _navigation = door.navigation.write().await;
    let token = door.trunk.idle_library_token(&door.root)?;
    let reply = observe(&door, &id).await?;
    if door.trunk.idle_library_token(&door.root)? != token {
        return Err(Error::Cannot("The browser reconnected. Browse again.".into()).into());
    }
    Ok(([(CACHE_CONTROL, "no-store")], Json(reply)))
}

/// How the reading of a library goes, and when it last worked.
fn standing(door: &Door, id: &str) -> Result<impl IntoResponse + use<>, Problem> {
    let name = crate::trunk::synced::shelf(&door.home, id);
    let mut reply = serde_json::json!(door.shelf.progress(&name));
    reply["last"] = serde_json::json!(door.trunk.last_sync(&name));
    Ok(([(CACHE_CONTROL, "no-store")], Json(reply)))
}

async fn progress(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    installed(&door, &id)?;
    standing(&door, &id)
}

async fn sync(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    let setup = installed(&door, &id)?;
    super::shelf::begin(&door, &id, setup)?;
    standing(&door, &id)
}

fn inventory_ready(reply: &Value) -> bool {
    reply["books"].is_array() && reply["music"].is_array()
}

pub(super) async fn inventory(door: &Door, id: &str, welcome: String) -> Result<Value, Error> {
    let request = Gesture::SavedBooks { id: id.into(), scan: true };
    let started = tokio::time::Instant::now();
    match forward(&door.socket, &request).await {
        Ok(reply) if inventory_ready(&reply) => return Ok(reply),
        Ok(reply) if reply["unsupported"] == true => return Err(Error::Cannot("Sync needs the display-driven browser.".into())),
        Err(_) if started.elapsed() >= Duration::from_secs(115) => {
            return Err(Error::Cannot("Your Library took too long to read. Try syncing again.".into()));
        }
        _ => {}
    }
    forward(&door.socket, &Gesture::CatalogOpen { address: welcome })
        .await
        .map_err(|_| Error::Cannot("Could not open the signed-in site. Check the household browser and try again.".into()))?;
    let mut problem = "Your Library did not load. Open the site and check that the household browser is signed in.";
    let read = async {
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(400)).await;
            match forward(&door.socket, &request).await {
                Ok(reply) if reply["unsupported"] == true => return Err("Sync needs the display-driven browser."),
                Ok(reply) if inventory_ready(&reply) => return Ok(reply),
                Ok(_) => {}
                Err(_) => problem = "Could not read Your Library. Check how it looks in the household browser, then sync again.",
            }
        }
        Err(problem)
    };
    tokio::time::timeout(Duration::from_secs(124), read)
        .await
        .map_err(|_| Error::Cannot("Your Library took too long to read. Try syncing again.".into()))?
        .map_err(|message| Error::Cannot(message.into()))
}

async fn add(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Path((id, item)): Path<(String, String)>,
) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    let setup = installed(&door, &id)?;
    let address = setup.saved_address(&item).ok_or_else(|| Error::Invalid("Choose a saved audiobook.".into()))?;
    let _navigation = door.navigation.write().await;
    let token = door.trunk.idle_library_token(&door.root)?;
    let reply = observe(&door, &id).await?;
    let rows = if item.contains(':') { "music" } else { "books" };
    let title = reply[rows]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["item"] == item && row["address"] == address))
        .and_then(|row| row["title"].as_str())
        .ok_or_else(|| Error::Cannot("Scroll this book into view in Your Library, then try again.".into()))?;
    let branch = door.trunk.add_saved_book(&door.root, &id, (&item, title), token)?;
    // The address was committed even if the provider is slow or the browser is taken before the details paint.
    let refreshed = !item.contains(':') && super::catalog::refresh_details(&door, &branch, true).await.is_ok();
    Ok(([(CACHE_CONTROL, "no-store")], Json(serde_json::json!({"id":branch,"details_read":refreshed}))))
}

async fn observe(door: &Door, id: &str) -> Result<Value, Error> {
    let request = Gesture::SavedBooks { id: id.into(), scan: false };
    let failure = || Error::Cannot("Open the site in the household browser, sign in and show Your Library, then try again.".into());
    let reply = tokio::time::timeout(Duration::from_secs(15), forward(&door.socket, &request)).await.map_err(|_| failure())?.map_err(|_| failure())?;
    if reply["unsupported"] == true {
        return Err(Error::Cannot("Reading saved books requires the display-driven browser.".into()));
    }
    if reply["books"].is_array() { Ok(reply) } else { Err(failure()) }
}

pub(super) async fn read_tracks(door: &Door, id: &str) -> Result<Vec<crate::store::Track>, Error> {
    let token = door.trunk.idle_library_token(&door.root)?;
    let (_, _, title, address) = door.trunk.book_identity(id)?;
    let address = address.ok_or_else(|| Error::Cannot("The music page is unavailable.".into()))?;
    let problem = || Error::Cannot("Could not read every track. Check the open page in View browser and try again.".into());
    forward(&door.socket, &Gesture::CatalogOpen { address: address.clone() }).await.map_err(|_| problem())?;
    let request = Gesture::ReadTracks { title, address };
    let read = async {
        for _ in 0..7 {
            if super::catalog::listener_waiting(door) {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(450)).await;
            if let Ok(mut result) = forward(&door.socket, &request).await
                && let Ok(music) = serde_json::from_value::<crate::store::Music>(result["music"].take())
            {
                let seconds = result["seconds"].as_u64().and_then(|value| u32::try_from(value).ok());
                return Some((music, seconds));
            }
        }
        None
    };
    let (music, seconds) = tokio::time::timeout(Duration::from_secs(36), read).await.map_err(|_| problem())?.ok_or_else(problem)?;
    let tracks = music.tracks.clone();
    door.trunk.save_tracks(id, token, music, seconds)?;
    Ok(tracks)
}

/// This layout keeps bibliographic details and the contents picker on separate pages.
pub(super) async fn track_contents(door: &Door, address: String, title: String) -> Result<Vec<crate::store::ChapterEntry>, Error> {
    let problem = || Error::Cannot("The player did not show a complete track list.".into());
    forward(&door.socket, &Gesture::CatalogOpen { address: address.clone() }).await.map_err(|_| problem())?;
    let read = Gesture::ReadContents { addresses: vec![address], title };
    // A player can take several seconds to draw its controls from a cold start.
    let deadline = tokio::time::Instant::now() + PLAYER_OPENING;
    while tokio::time::Instant::now() < deadline {
        if super::catalog::listener_waiting(door) {
            return Err(Error::Cannot("A listener started; try reading contents again later.".into()));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        if let Ok(mut reply) = forward(&door.socket, &read).await
            && let Some(entries) = reply.as_object_mut().and_then(|o| o.remove("chapter_list"))
        {
            return serde_json::from_value(entries).map_err(|_| problem());
        }
    }
    Err(problem())
}
