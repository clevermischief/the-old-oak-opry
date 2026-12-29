//! The private door's calls for speaker controllers: add one, list its speakers, pick a
//! speaker for an address, and start or stop that speaker.
//!
//! The controller is called here, never under the trunk's lock. Neither the controller's key
//! nor a stream address goes into an answer's error words or a log line.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::{Body, Door, Problem};
use crate::auth::Principal;
use crate::auth::scope::{can_see_branch, can_see_speaker, require_super_admin};
use crate::speakers::{self, Refusal, SpeakerView};
use crate::store::SpeakerPick;
use crate::trunk::{BranchView, ControllerView, Trunk};

/// The calls, for the private door to merge.
pub fn routes() -> Router<Arc<Door>> {
    Router::new()
        .route("/v1/controllers", get(list).post(add))
        .route("/v1/controllers/{id}", delete(remove))
        .route("/v1/controllers/{id}/speakers", get(speakers_of))
        .route("/v1/branches/{id}/speaker", put(pick).delete(unpick))
        .route("/v1/branches/{id}/speaker/play", post(play))
        .route("/v1/branches/{id}/speaker/stop", post(stop))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewController {
    name: String,
    base: String,
    key: String,
}

/// What adding a controller answers: the controller, and the speakers Opry may use there.
#[derive(Serialize, Deserialize)]
pub struct Added {
    pub controller: ControllerView,
    pub speakers: Vec<SpeakerView>,
}

async fn list(State(door): State<Arc<Door>>) -> Json<Vec<ControllerView>> {
    Json(door.trunk.controllers())
}

/// Adds a controller only once it has answered with its speakers, so a mistyped address or
/// key is found while the parent is still on the page.
async fn add(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Body(new): Body<NewController>,
) -> Result<(StatusCode, Json<Added>), Problem> {
    require_super_admin(&principal)?;
    let (name, base, key) = crate::trunk::checked_controller(&new.name, &new.base, &new.key)?;
    let found = speakers::list(&base, &crate::secret::Key::from_value(key.as_str())).await.map_err(refused)?;
    let controller = door.trunk.add_controller(&name, &base, &key)?;
    Ok((StatusCode::CREATED, Json(Added { controller, speakers: views(&door.trunk, found) })))
}

async fn remove(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    require_super_admin(&principal)?;
    door.trunk.remove_controller(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn speakers_of(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<Vec<SpeakerView>>, Problem> {
    let (base, key) = door.trunk.controller_contact(&id)?;
    let found = speakers::list(&base, &key).await.map_err(refused)?;
    let db = door.trunk.db();
    let visible: Vec<speakers::Speaker> = found.into_iter().filter(|s| can_see_speaker(&principal, db, &format!("ctrl:{id}:{}", s.id))).collect();
    Ok(Json(views(&door.trunk, visible)))
}

async fn pick(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(pick): Body<SpeakerPick>,
) -> Result<Json<BranchView>, Problem> {
    if !can_see_branch(&principal, &door.trunk, &id) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot change speakers for that title."));
    }
    Ok(Json(door.trunk.pick_speaker(&id, Some(pick))?))
}

async fn unpick(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<Json<BranchView>, Problem> {
    if !can_see_branch(&principal, &door.trunk, &id) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot change speakers for that title."));
    }
    Ok(Json(door.trunk.pick_speaker(&id, None)?))
}

/// Starts the picked speaker on the branch's address, over whatever it is playing.
async fn play(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    if !can_see_branch(&principal, &door.trunk, &id) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot play that title."));
    }
    let contact = door.trunk.branch_contact(&id)?;
    let speaker_key = format!("ctrl:{}:{}", contact.speaker.controller, contact.speaker.id);
    if !can_see_speaker(&principal, door.trunk.db(), &speaker_key) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Your group does not have access to that speaker."));
    }
    speakers::play(&contact.base, &contact.key, &contact.speaker.id, &contact.address).await.map_err(refused)?;
    tracing::info!(branch = %id, controller = %contact.speaker.controller, "a speaker was asked to play an address");
    Ok(StatusCode::NO_CONTENT)
}

/// Stops the picked speaker, but only while it still plays one of Opry's addresses.
async fn stop(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    if !can_see_branch(&principal, &door.trunk, &id) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot stop that title."));
    }
    let contact = door.trunk.branch_contact(&id)?;
    let found = speakers::list(&contact.base, &contact.key).await.map_err(refused)?;
    let speaker = found
        .iter()
        .find(|s| s.id == contact.speaker.id)
        .ok_or_else(|| Problem::new(StatusCode::CONFLICT, "the speaker controller no longer lists that speaker"))?;
    if !speaker.stream_url.as_deref().is_some_and(|url| door.trunk.owns_address(url)) {
        return Err(Problem::new(StatusCode::CONFLICT, "that speaker is not playing Opry, so Opry left it alone"));
    }
    speakers::stop(&contact.base, &contact.key, &contact.speaker.id).await.map_err(refused)?;
    tracing::info!(branch = %id, controller = %contact.speaker.controller, "a speaker was asked to stop");
    Ok(StatusCode::NO_CONTENT)
}

fn views(trunk: &Trunk, found: Vec<speakers::Speaker>) -> Vec<SpeakerView> {
    found
        .into_iter()
        .map(|s| SpeakerView {
            ours: s.stream_url.as_deref().is_some_and(|url| trunk.owns_address(url)),
            name: if s.name.trim().is_empty() { s.id.clone() } else { s.name },
            id: s.id,
            online: s.online,
            playing: s.playing,
        })
        .collect()
}

/// A controller that did not answer is a bad gateway; one that said no is a conflict.
fn refused(refusal: Refusal) -> Problem {
    let status = if refusal == Refusal::Unreachable { StatusCode::BAD_GATEWAY } else { StatusCode::CONFLICT };
    Problem::new(status, &refusal.words())
}
