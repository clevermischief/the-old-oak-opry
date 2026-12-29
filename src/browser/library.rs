//! Phone actions for one installed integration on the existing household browser.
use super::{Door, Gesture, Sockets, forward, sessions::SessionQuery};
use crate::api::{Body, Problem};
use crate::store::{Kind, LibrarySetup};
use crate::trunk::{Error, RootState};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{StatusCode, header::CACHE_CONTROL},
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;

use crate::auth::Principal;
use crate::auth::scope::{can_manage_browser, can_see_browser, require_manage_browser, require_see_browser};

pub(super) fn routes() -> Router<Door> {
    Router::new().route("/api/library", get(installed).put(install)).route("/api/library/action", post(action)).route("/api/integrations/{id}", post(set_up))
}

/// What Opry ships, and what this household has set up. It is there with or without a browser,
/// so the page can say which of them an installation without one cannot use.
pub(crate) fn integrations_route(trunk: crate::trunk::Trunk, browser: bool, sockets: Sockets) -> Router {
    let list = move |Extension(principal): Extension<Principal>, session: SessionQuery| async move {
        let db = trunk.db();
        let pools: Vec<_> = sockets
            .pools()
            .iter()
            .filter(|p| can_see_browser(&principal, db, &p.primary_root()))
            .map(|p| {
                let root_id = p.primary_root();
                let can_manage = can_manage_browser(&principal, db, &root_id);
                let capacity = can_manage.then(|| trunk.streams_for(&p.id).limit);
                json!({ "id": p.id, "root_id": root_id, "can_manage": can_manage, "capacity": capacity })
            })
            .collect();
        let requested = session.root();
        if session.selected() && (sockets.get(requested).is_none() || !can_see_browser(&principal, db, requested)) {
            return Err(StatusCode::NOT_FOUND);
        }
        let root = if can_see_browser(&principal, db, requested) {
            requested.to_owned()
        } else {
            pools.first().and_then(|p| p["root_id"].as_str()).unwrap_or(super::ROOT).to_owned()
        };
        let browser = can_see_browser(&principal, db, &root) && if root == super::ROOT { browser } else { sockets.get(&root).is_some() };
        let installed = if can_see_browser(&principal, db, &root) { trunk.library_setup_for(&root) } else { None };
        let ours = installed.as_ref().and_then(crate::integrations::of).map(|(built, _)| built.id);
        let accounts = crate::auth::scope::visible_direct_accounts(&principal, db);
        let available: Vec<_> = crate::integrations::built_in()
            .iter()
            .map(|built| {
                let last = if built.direct_api {
                    trunk.accounts_sync(built.id, accounts.as_ref())
                } else if can_see_browser(&principal, db, &root) {
                    trunk.shelf_sync(&root, built.id, ours == Some(built.id))
                } else {
                    Default::default()
                };
                json!({"id":built.id,"revision":built.revision,"name":built.name,"category":built.category,"about":built.about,"last":last,
                "stores":built.stores(),"store":if can_see_browser(&principal, db, &root) { trunk.store_of(&root, built.id) } else { None },
                "direct_api":built.direct_api,"saved_books":built.saved_books,"installed":ours == Some(built.id) || (can_see_browser(&principal, db, &root) && trunk.books_installed_for(&root, built.id)) || (built.direct_api && trunk.has_direct_accounts(built.id, accounts.as_ref()))})
            })
            .collect();
        let own = installed.filter(|_| ours.is_none()).map(|setup| setup.name);
        Ok((
            [(CACHE_CONTROL, "no-store")],
            Json(
                json!({"integration_set":crate::integrations::SET_REVISION,"browser":browser,"browser_pools":pools,"active_root":root,"available":available,"own":own,"book_page_issues":trunk.book_page_issues(&principal)}),
            ),
        ))
    };
    Router::new().route("/api/integrations", get(list)).layer(axum::middleware::from_fn(crate::api::require_principal))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetUp {
    /// The country's store the household's account belongs to, for a site that has several.
    store: Option<String>,
}

/// Sets up an integration Opry ships: the household chooses it, and needs no file.
async fn set_up(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Path(id): Path<String>,
    Body(chosen): Body<SetUp>,
) -> Result<StatusCode, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    let built = crate::integrations::find(&id).ok_or_else(|| Error::NotFound("Opry has no such integration.".into()))?;
    if built.books().is_some() {
        if door.socket.is_empty() {
            return Err(Error::Cannot("This installation needs the household browser.".into()).into());
        }
        let stores = built.stores();
        let store = stores.iter().find(|store| Some(&store.id) == chosen.store.as_ref());
        if store.is_none() && (!stores.is_empty() || chosen.store.is_some()) {
            return Err(Error::Invalid(format!("Choose the {} store your account belongs to.", built.name)).into());
        }
        door.trunk.install_books_for(&door.root, &id)?;
        if let Some(store) = store {
            door.trunk.choose_store(&door.root, &id, &store.id)?;
        }
    } else {
        door.trunk.install_library_for(&door.root, built.setup().ok_or_else(|| Error::NotFound("Opry has no such integration.".into()))?)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn installed(State(door): State<Door>, Extension(principal): Extension<Principal>, session: SessionQuery) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_see_browser(&principal, door.trunk.db(), &door.root)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(door.trunk.library_setup_for(&door.root))))
}

async fn install(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Body(setup): Body<LibrarySetup>,
) -> Result<StatusCode, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    door.trunk.install_library_for(&door.root, setup)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Welcome,
    Libraries,
    Inspect,
}

async fn action(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Body(action): Body<Action>,
) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    let _navigation = door.navigation.try_read().map_err(|_| Error::Cannot("A loan sync is in progress.".into()))?;
    // The integration is installed on the first lane. A session names the tab to look at: a title's own, where it plays.
    let installed = door.trunk.library_setup_for(&door.root).or_else(|| {
        let primary = super::primary_root_of(&door.root)?;
        door.trunk.library_setup_for(&primary)
    });
    let setup = installed.ok_or_else(|| Error::NotFound("Install a library integration first.".into()))?;
    let root = door
        .trunk
        .snapshot()
        .roots
        .into_iter()
        .find(|r| r.id == door.root && r.kind == Kind::Browser && r.enabled && r.connected)
        .ok_or_else(|| Error::Cannot("The browser source must be connected and enabled.".into()))?;
    let request = match action {
        Action::Inspect => Gesture::InspectLibrary { origin: setup.origin()?, loan_path: setup.loan_path },
        _ if root.state == RootState::Playing || root.branches.iter().any(|b| b.listener) => {
            return Err(Error::Cannot("The source is in use. Open this page after listening finishes.".into()).into());
        }
        Action::Welcome => Gesture::OpenIdle { address: setup.welcome },
        Action::Libraries => Gesture::OpenIdle { address: setup.libraries },
    };
    let result = forward(&door.socket, &request).await.map_err(|_| match action {
        Action::Inspect => Error::Cannot("The current page could not be read. Let it finish loading and check again.".into()),
        _ => Error::Cannot("The browser could not open the page. Check the source and try again after listening.".into()),
    })?;
    if result.get("unsupported") == Some(&json!(true)) {
        return Err(Error::Cannot("Checking a library page requires the display-driven browser.".into()).into());
    }
    Ok(([(CACHE_CONTROL, "no-store")], Json(result)))
}
