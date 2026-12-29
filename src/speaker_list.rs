//! The private door's calls for the speakers Opry has seen: list them, grant them to
//! household groups, name or rename one, choose its format, answer "Is this still ...?", forget
//! one, and end a listener's stream.
//!
//! A speaker's name is never logged. What a page sends is the speaker's address on the home
//! network, which the logs already carry.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::{Body, Door, Problem};
use crate::auth::Principal;
use crate::auth::scope::{can_see_playing_item, can_see_speaker, require_super_admin};
use crate::encode::Format;
use crate::trunk::{SpeakerView, Trunk};

/// The calls, for the private door to merge.
pub fn routes() -> Router<Arc<Door>> {
    Router::new()
        .route("/v1/speakers", get(list))
        .route("/v1/speakers/{addr}", put(change).delete(forget))
        .route("/v1/speakers/{addr}/grants", get(get_grants).put(set_grants))
        .route("/v1/speakers/{addr}/browser-delay", put(browser_delay))
        .route("/v1/speakers/{addr}/same", post(same))
        .route("/v1/listeners/{id}/disconnect", post(disconnect))
}

/// One format, as a menu shows it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FormatChoice {
    pub id: Format,
    pub name: String,
}

/// Every format, best first, with the name a parent reads.
pub fn formats() -> Vec<FormatChoice> {
    Format::LADDER.into_iter().map(|id| FormatChoice { id, name: id.name().to_owned() }).collect()
}

/// What the Speakers page shows.
#[derive(Serialize)]
struct Page {
    speakers: Vec<SpeakerView>,
    formats: Vec<FormatChoice>,
    /// What the home's own name server calls each address, where it has a name.
    hosts: serde_json::Value,
    /// Per-speaker granted group IDs (`SuperAdmin` view only).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    grants: BTreeMap<String, Vec<String>>,
    /// Per-speaker occupancy status (`idle`, `playing`, or `in_use` for another group's active stream).
    occupancy: BTreeMap<String, &'static str>,
}

async fn page(trunk: &Trunk, principal: &Principal, all_speakers: Vec<SpeakerView>) -> Json<Page> {
    let db = trunk.db();
    let speakers: Vec<SpeakerView> = all_speakers.into_iter().filter(|s| can_see_speaker(principal, db, &s.addr)).collect();
    let addresses = speakers.iter().map(|s| s.addr.clone()).collect();
    let hosts = serde_json::json!(crate::hostnames::names(addresses).await);
    let mut grants = BTreeMap::new();
    if principal.is_super_admin() {
        let map = db.all_speaker_grants().unwrap_or_default();
        for s in &speakers {
            let list: Vec<String> = map.get(&s.addr).map(|set| set.iter().cloned().collect()).unwrap_or_default();
            grants.insert(s.addr.clone(), list);
        }
    }
    let occupancy = speaker_occupancy(trunk, principal, &speakers);
    Json(Page { speakers, formats: formats(), hosts, grants, occupancy })
}

fn speaker_occupancy(trunk: &Trunk, principal: &Principal, speakers: &[SpeakerView]) -> BTreeMap<String, &'static str> {
    let activity = trunk.activity();
    let mut active_by_addr: BTreeMap<String, BTreeSet<bool>> = BTreeMap::new();
    for item in &activity.now {
        if !item.from.is_empty() {
            active_by_addr.entry(item.from.clone()).or_default().insert(can_see_playing_item(principal, trunk, &item.branch_id));
        }
    }
    let mut out = BTreeMap::new();
    for s in speakers {
        let status = match active_by_addr.get(&s.addr) {
            None => "idle",
            Some(visible) if visible.contains(&true) => "playing",
            Some(_) => "in_use",
        };
        out.insert(s.addr.clone(), status);
    }
    out
}

fn speaker(addr: &str) -> Result<IpAddr, Problem> {
    addr.parse().map_err(|_| Problem::new(StatusCode::BAD_REQUEST, "that is not a speaker's address"))
}

async fn list(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> Json<Page> {
    page(&door.trunk, &principal, door.trunk.speakers()).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    format: Option<Format>,
}

/// A super admin names or renames a speaker, picks its format, or both. An empty name clears it.
async fn change(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(addr): Path<String>,
    Body(change): Body<Change>,
) -> Result<Json<Page>, Problem> {
    require_super_admin(&principal)?;
    let addr = speaker(&addr)?;
    let mut speakers = None;
    if let Some(name) = change.name {
        speakers = Some(door.trunk.name_speaker(addr, &name)?);
    }
    if let Some(format) = change.format {
        speakers = Some(door.trunk.choose_format(addr, format)?);
    }
    let speakers = speakers.ok_or_else(|| Problem::new(StatusCode::BAD_REQUEST, "send a name, a format or both"))?;
    Ok(page(&door.trunk, &principal, speakers).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantsInput {
    groups: Vec<String>,
}

async fn get_grants(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(addr): Path<String>,
) -> Result<Json<serde_json::Value>, Problem> {
    require_super_admin(&principal)?;
    let ip = speaker(&addr)?.to_string();
    let groups = door.trunk.db().groups_for_speaker(&ip).unwrap_or_default();
    Ok(Json(serde_json::json!({ "addr": ip, "groups": groups })))
}

async fn set_grants(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(addr): Path<String>,
    Body(input): Body<GrantsInput>,
) -> Result<Json<serde_json::Value>, Problem> {
    require_super_admin(&principal)?;
    let ip = speaker(&addr)?.to_string();
    for gid in &input.groups {
        if door.trunk.db().group_by_id(gid).ok().flatten().is_none() {
            return Err(Problem::new(StatusCode::NOT_FOUND, "Unknown household group."));
        }
    }
    door.trunk.db().set_speaker_grants(&ip, &input.groups).map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Could not update speaker grants."))?;
    let groups = door.trunk.db().groups_for_speaker(&ip).unwrap_or_default();
    Ok(Json(serde_json::json!({ "addr": ip, "groups": groups })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Same {
    same: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserDelay {
    shorten: bool,
}

async fn browser_delay(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(addr): Path<String>,
    Body(choice): Body<BrowserDelay>,
) -> Result<Json<Page>, Problem> {
    require_super_admin(&principal)?;
    Ok(page(&door.trunk, &principal, door.trunk.shorten_browser_delay(speaker(&addr)?, choice.shorten)?).await)
}

/// A super admin answers "Is this still ...?" for an address.
async fn same(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(addr): Path<String>,
    Body(answer): Body<Same>,
) -> Result<Json<Page>, Problem> {
    require_super_admin(&principal)?;
    Ok(page(&door.trunk, &principal, door.trunk.same_speaker(speaker(&addr)?, answer.same)?).await)
}

async fn forget(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(addr): Path<String>) -> Result<Json<Page>, Problem> {
    require_super_admin(&principal)?;
    let ip = speaker(&addr)?;
    let speakers = door.trunk.forget_speaker(ip)?;
    let _ = door.trunk.db().forget_speaker_grants(&ip.to_string());
    Ok(page(&door.trunk, &principal, speakers).await)
}

/// Ends one speaker's stream now. Only a super admin may disconnect another listener's speaker.
async fn disconnect(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<u64>) -> Result<StatusCode, Problem> {
    require_super_admin(&principal)?;
    door.trunk.disconnect(id)?;
    Ok(StatusCode::NO_CONTENT)
}
