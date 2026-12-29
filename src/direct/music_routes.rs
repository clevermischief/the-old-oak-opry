use super::client::{Item, Library, invalid};
use crate::{
    api::{Body, Problem},
    auth::Principal,
    auth::scope::require_manage_direct_account,
    store::direct::Protocol,
    trunk::{Error, Trunk},
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn router() -> Router<Trunk> {
    Router::new().route("/api/direct/accounts/{id}/browse", post(browse)).route("/api/direct/accounts/{id}/select", post(select))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Browse {
    kind: String,
    offset: usize,
}
async fn browse(
    State(t): State<Trunk>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(b): Body<Browse>,
) -> Result<Json<Value>, Problem> {
    require_manage_direct_account(&principal, t.db(), &id)?;
    let a = t.direct_account(&id)?;
    if a.protocol != Protocol::Music {
        return Err(invalid().into());
    }
    let rows = Library::account(&a)?.browse(&b.kind, b.offset).await?;
    let entries: Vec<_> = rows.into_iter().map(|(id, name)| json!({"selected":a.selected.contains(&id),"id":id,"name":name})).collect();
    Ok(Json(json!({"items":entries})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Select {
    item: String,
    #[serde(default)]
    remove: bool,
}
async fn select(
    State(t): State<Trunk>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(s): Body<Select>,
) -> Result<Json<Value>, Problem> {
    require_manage_direct_account(&principal, t.db(), &id)?;
    let _sync = t.direct_sessions().inventory.lock().await;
    let a = t.direct_account(&id)?;
    if a.protocol != Protocol::Music {
        return Err(invalid().into());
    }
    if s.remove {
        let count = t.direct_change(|lib| {
            let account = lib.accounts.get_mut(&id).ok_or_else(invalid)?;
            account.selected.remove(&s.item);
            account.items.remove(&s.item);
            Ok(account.items.len())
        })?;
        t.direct_sessions().end_selection(&id, &s.item);
        return Ok(Json(json!({"count":count})));
    }
    let item = Library::account(&a)?.selection(&s.item).await?.item;
    let count = t.direct_sync(&id, &a, vec![item], true)?;
    Ok(Json(json!({"count":count})))
}
pub(super) async fn refresh_selected(lib: &Library, selected: &BTreeSet<String>) -> Result<Vec<Item>, Error> {
    let mut rows = Vec::new();
    for item in selected {
        match lib.selection(item).await {
            Ok(selection) => rows.push(selection.item),
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(rows)
}
