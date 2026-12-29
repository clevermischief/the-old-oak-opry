//! The private door's calls for connected apps: list them, add one, change what one may
//! see, remove one. A parent does this on the Settings page. An app's key is given once, in
//! the answer that adds it, and never again.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::{Body, Door, Problem};
use crate::auth::Principal;
use crate::auth::scope::require_super_admin;
use crate::trunk::apps::{AppView, Grant, Switches};

/// The calls, for the private door to merge.
pub fn routes() -> Router<Arc<Door>> {
    Router::new().route("/v1/apps", get(list).post(add)).route("/v1/apps/{id}", put(change).delete(remove))
}

/// A source a parent can let an app see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

/// What the Settings page shows: the apps, the sources to choose from, and where an app calls.
#[derive(Serialize, Deserialize)]
pub struct Listing {
    pub apps: Vec<AppView>,
    pub sources: Vec<Choice>,
    /// The catalog door's path on the private listener.
    pub path: String,
}

/// What adding an app answers: the app, and its key this once.
#[derive(Serialize, Deserialize)]
pub struct Added {
    pub app: AppView,
    pub key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    label: String,
    /// The sources it may see. Left out or null: every source.
    #[serde(default)]
    sources: Option<Vec<String>>,
    /// Whether it may see what is playing now. Left out: as it was, and not for a new app.
    #[serde(default)]
    sessions: Option<bool>,
    /// Whether it may copy files. Left out: as it was, and not for a new app.
    #[serde(default)]
    files: Option<bool>,
    /// Whether it may report listening. Left out: as it was, and not for a new app.
    #[serde(default)]
    listening: Option<bool>,
    /// Whether it may control what is playing. Left out: as it was, and not for a new app.
    #[serde(default)]
    controls: Option<bool>,
}

impl Wanted {
    fn switches(&self) -> Switches {
        Switches { sessions: self.sessions, files: self.files, listening: self.listening, controls: self.controls }
    }
}

async fn list(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> Result<Json<Listing>, Problem> {
    require_super_admin(&principal)?;
    let sources = door.trunk.catalog_sources(&Grant::everything()).into_iter().map(|source| Choice { id: source.id, name: source.name }).collect();
    Ok(Json(Listing { apps: door.trunk.apps(), sources, path: crate::appdoor::PATH.to_owned() }))
}

async fn add(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Body(wanted): Body<Wanted>,
) -> Result<(StatusCode, Json<Added>), Problem> {
    require_super_admin(&principal)?;
    let switches = wanted.switches();
    let (mut app, key) = door.trunk.add_app(&wanted.label, wanted.sources)?;
    if switches != Switches::default() {
        app = door.trunk.change_app(&app.id, &app.label, app.sources.clone(), switches)?;
    }
    Ok((StatusCode::CREATED, Json(Added { app, key: key.reveal().to_owned() })))
}

async fn change(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(wanted): Body<Wanted>,
) -> Result<Json<AppView>, Problem> {
    require_super_admin(&principal)?;
    let switches = wanted.switches();
    Ok(Json(door.trunk.change_app(&id, &wanted.label, wanted.sources, switches)?))
}

async fn remove(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    require_super_admin(&principal)?;
    door.trunk.remove_app(&id)?;
    Ok(StatusCode::NO_CONTENT)
}
