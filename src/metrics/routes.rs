//! SuperAdmin-only system usage stats routes: `GET /api/v1/stats?window=24h|7d|30d` reads them,
//! and `PUT /api/v1/stats` turns sampling on or off.

use std::sync::Arc;

use axum::extract::State;
use axum::http::header::CACHE_CONTROL;
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Extension, Json, Router};

use super::{Collector, StatsWindow, build_report};
use crate::api::{Body, Problem};
use crate::auth::Principal;
use crate::auth::scope::require_super_admin;
use crate::stamp::Stamp;
use crate::trunk::Trunk;

#[derive(Clone)]
struct StatsState {
    trunk: Trunk,
    collector: Collector,
}

/// Mounts `/v1/stats` under `/api` (guarded by `require_principal`).
pub fn routes(trunk: Trunk, collector: Collector) -> Router {
    Router::new().route("/v1/stats", get(stats).put(choose)).with_state(Arc::new(StatsState { trunk, collector }))
}

async fn stats(State(state): State<Arc<StatsState>>, Extension(principal): Extension<Principal>, uri: Uri) -> Result<impl IntoResponse, Problem> {
    require_super_admin(&principal)?;
    let raw = uri.query().unwrap_or_default().split('&').find_map(|pair| pair.strip_prefix("window="));
    let window = match raw {
        None | Some("") => StatsWindow::Hours24,
        Some(v) => StatsWindow::parse(v).ok_or_else(|| Problem::new(StatusCode::BAD_REQUEST, "window must be 24h, 7d, or 30d"))?,
    };
    let report = build_report(state.trunk.db(), state.collector.enabled(), window, Stamp::now());
    Ok(([(CACHE_CONTROL, "no-store")], Json(report)))
}

/// A super admin's choice on the Settings page.
#[derive(serde::Deserialize)]
struct Choice {
    enabled: bool,
}

/// Turns sampling on or off. Off erases what was kept.
async fn choose(
    State(state): State<Arc<StatsState>>,
    Extension(principal): Extension<Principal>,
    Body(choice): Body<Choice>,
) -> Result<impl IntoResponse, Problem> {
    require_super_admin(&principal)?;
    super::choose(state.trunk.db(), &state.collector, choice.enabled)
        .map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "Opry could not save that."))?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(serde_json::json!({ "enabled": state.collector.enabled() }))))
}
