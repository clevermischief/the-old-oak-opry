//! The household's titles for the pages, and the cover of each.
use crate::{
    api::Problem,
    auth::{Principal, scope::can_see_branch},
    trunk::Error,
};
use axum::{
    Extension, Json, Router,
    extract::Path,
    http::{Uri, header::CACHE_CONTROL},
    response::IntoResponse,
    routing::get,
};

fn cover(trunk: &crate::trunk::Trunk, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<impl IntoResponse + use<>, Problem> {
    use axum::http::header::{CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
    let picture = Some(&id).filter(|id| can_see_branch(&principal, trunk, id)).and_then(|id| trunk.cover_image(id));
    let picture = picture.ok_or_else(|| Error::NotFound("No cover is available.".into()))?;
    let headers = [(CONTENT_TYPE, "image/jpeg"), (X_CONTENT_TYPE_OPTIONS, "nosniff"), (CACHE_CONTROL, "private, max-age=31536000, immutable")];
    Ok((headers, picture))
}

pub(crate) fn collection_route(trunk: crate::trunk::Trunk) -> Router {
    let covers = trunk.clone();
    // Asked for `covers=links`, each cover is an address instead of being part of the list.
    let list = move |Extension(principal): Extension<Principal>, uri: Uri| async move {
        ([(CACHE_CONTROL, "no-store")], Json(trunk.collection_for(&principal, uri.query() == Some("covers=links"))))
    };
    Router::new()
        .route("/api/collection", get(list))
        .route("/api/collection/{id}/cover", get(move |principal, id| async move { cover(&covers, principal, id) }))
        .layer(axum::middleware::from_fn(crate::api::require_principal))
}
