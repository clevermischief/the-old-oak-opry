//! The agent and the Docker health check share a read-only readiness probe. The pages also ask
//! here which listening sessions are in use and which tabs the browser has open.
use super::{Sockets, sessions::SessionQuery};
use crate::{
    api::Problem,
    auth::{Principal, scope},
    trunk::Trunk,
};
use axum::{Extension, Json, Router, http::header::CACHE_CONTROL, routing::get};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Window {
    Closed,
    Opening,
    Open,
    Closing,
    Failed,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Service {
    Unconfigured,
    Healthy,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Status {
    service: Service,
    browser: Window,
}

#[cfg(unix)]
impl Status {
    pub(super) fn new(available: bool, browser: Window) -> Self {
        Self { service: if available && browser != Window::Failed { Service::Healthy } else { Service::Failed }, browser }
    }
}

async fn probe(path: &str) -> Status {
    if path.is_empty() {
        return Status { service: Service::Unconfigured, browser: Window::Unknown };
    }
    #[cfg(unix)]
    if let Ok(Ok(reply)) = tokio::time::timeout(std::time::Duration::from_secs(3), super::link::request(path, &json!({"health":true}))).await
        && let Ok(status) = serde_json::from_value(reply)
    {
        return status;
    }
    Status { service: Service::Failed, browser: Window::Unknown }
}

#[cfg(unix)]
pub async fn check() -> bool {
    probe(super::agent::SOCKET).await.service == Service::Healthy
}

/// The lanes in use, each with the title that holds it.
fn sessions(sockets: &Sockets, trunk: &Trunk, principal: &Principal) -> Vec<Value> {
    let allowed = scope::visible_browsers(principal, trunk.db());
    let visible = |id: &String| allowed.as_ref().is_none_or(|roots| super::primary_root_of(id).is_some_and(|root| roots.contains(&root)));
    let snapshot = trunk.snapshot();
    let titles = trunk.lane_titles();
    let mut found = Vec::new();
    for (number, id) in sockets.ids().filter(visible).enumerate() {
        let Some(root) = snapshot.roots.iter().find(|root| root.id == id) else { continue };
        let title = titles.iter().find(|held| held.lane == id);
        if title.is_none() && !root.branches.iter().any(|branch| branch.listener) {
            continue;
        }
        found.push(json!({"id":id,"name":format!("Stream {}", number + 1),"connected":root.connected,"enabled":root.enabled,
            "playing":root.state == crate::trunk::RootState::Playing,"title_id":title.map(|held| &held.id),"label":title.map(|held| &held.label)}));
    }
    found
}

#[cfg(unix)]
async fn agent_tabs(sockets: &Sockets, root: &str) -> Option<Value> {
    let socket = sockets.get(root)?;
    tokio::time::timeout(std::time::Duration::from_secs(3), super::link::request(&socket, &json!({"tabs":true}))).await.ok()?.ok()
}

#[cfg(not(unix))]
async fn agent_tabs(_: &Sockets, _: &str) -> Option<Value> {
    None
}

fn valid_tabs(found: &Value, pool: &str, sockets: &Sockets) -> bool {
    let Some(tabs) = found["tabs"].as_array() else { return false };
    found["ok"] == true
        && tabs.len() <= 256
        && tabs.iter().all(|tab| {
            let Some(row) = tab.as_object() else { return false };
            let lane = &tab["lane"];
            row.keys().all(|k| matches!(k.as_str(), "id" | "lane" | "title" | "audible" | "memory_mb" | "showing" | "placed"))
                && tab["id"].is_u64()
                && tab["title"].as_str().is_some_and(|t| t.len() <= 4096)
                && ["audible", "showing", "placed"].iter().all(|k| tab[*k].is_boolean())
                && (tab["memory_mb"].is_null() || tab["memory_mb"].is_u64())
                && (lane.is_null() || lane.as_str().is_some_and(|id| super::pool_of_root(id).as_deref() == Some(pool) && sockets.get(id).is_some()))
        })
}

/// Every open tab, the title each lane's tab plays, the stream limit and the browser's memory.
async fn tabs(sockets: &Sockets, trunk: &Trunk, root: &str) -> Value {
    let pool = super::pool_of_root(root).unwrap_or_default();
    let mut reply = json!({"streams":trunk.streams_for(&pool),"tabs":[],"memory":null});
    let Some(mut found) = agent_tabs(sockets, root).await else { return reply };
    if !valid_tabs(&found, &pool, sockets) {
        return reply;
    }
    let titles = trunk.lane_titles();
    for tab in found["tabs"].as_array_mut().into_iter().flatten() {
        let held =
            tab["lane"].as_str().filter(|lane| super::pool_of_root(lane).as_ref() == Some(&pool)).and_then(|lane| titles.iter().find(|held| held.lane == lane));
        if let Some(held) = held {
            (tab["title_id"], tab["label"]) = (json!(held.id), json!(held.label));
        }
    }
    (reply["tabs"], reply["memory"]) = (found["tabs"].take(), found["memory"].take());
    reply
}

pub(crate) fn route(sockets: Sockets, trunk: Trunk) -> Router {
    let (first, second) = ((sockets.clone(), trunk.clone()), (sockets.clone(), trunk.clone()));
    Router::new()
        .route(
            "/api/browser/status",
            get(move |Extension(principal): Extension<Principal>, session: SessionQuery| async move {
                scope::require_see_browser(&principal, trunk.db(), session.root())?;
                let socket = sockets.get(session.root()).unwrap_or_default();
                Ok::<_, Problem>(([(CACHE_CONTROL, "no-store")], Json(probe(&socket).await)))
            }),
        )
        .route("/api/browser/sessions", get(move |Extension(principal): Extension<Principal>| async move {
            ([(CACHE_CONTROL, "no-store")], Json(sessions(&first.0, &first.1, &principal)))
        }))
        .route("/api/browser/tabs", get(move |Extension(principal): Extension<Principal>, session: SessionQuery| async move {
            scope::require_manage_browser(&principal, second.1.db(), session.root())?;
            if !second.0.may_operate(session.root(), &principal, false) {
                return Err(Problem::new(axum::http::StatusCode::LOCKED, "Another phone is entering details."));
            }
            let current = tabs(&second.0, &second.1, session.root()).await;
            scope::require_manage_browser(&principal, second.1.db(), session.root())?;
            if !principal.feed_access_current(second.1.db()) || !second.0.may_operate(session.root(), &principal, false) {
                return Err(Problem::new(axum::http::StatusCode::FORBIDDEN, "Refresh browser access."));
            }
            Ok::<_, Problem>(([(CACHE_CONTROL, "no-store")], Json(current)))
        }))
        .layer(axum::middleware::from_fn(crate::api::require_principal))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_replies_cannot_switch_pools_or_supply_catalog_fields() {
        let sockets = Sockets::new(Some("/test".into()), 2);
        let mut reply = json!({"ok":true,"tabs":[{"id":1,"title":"Test","lane":"browser-2","audible":false,"showing":true,"placed":false}]});
        assert!(valid_tabs(&reply, "default", &sockets));
        reply["tabs"][0]["lane"] = json!("browser-kids");
        assert!(!valid_tabs(&reply, "default", &sockets));
        reply["tabs"][0]["lane"] = Value::Null;
        reply["tabs"][0]["title_id"] = json!("extra");
        assert!(!valid_tabs(&reply, "default", &sockets));
    }
}
