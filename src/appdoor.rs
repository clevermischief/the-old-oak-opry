//! The catalog door: `/apps/v1/...` on the private listener, for the programs a parent let
//! read the collection. It answers the media-catalog contract, whose copy is in
//! `contracts/media-catalog`.
//!
//! With a grant of its own an app may also read what is playing now, the
//! playback-sessions contract's one fixed call, and with another control a session:
//! play, pause, skip, move a chapter or song, and set its speed.
//!
//! An app's key opens this door and no other, and the private door's own key does not open
//! it. No call here starts a source. No key, address or title reaches a log line.

use std::time::{Duration, Instant};

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, REFERRER_POLICY, WWW_AUTHENTICATE, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::request_id::{self, RateLimiter};
use crate::trunk::Trunk;
use crate::trunk::apps::{Cover, Grant, PER_PART, Refused};

mod controls;
mod files;
mod listening;

/// Where the door is, under the private listener's address.
pub const PATH: &str = "/apps/v1";
const BODY_LIMIT: usize = 4 * 1024;
/// The picture types the contract allows.
const PICTURES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];

#[derive(Clone)]
struct AppAuth {
    trunk: Trunk,
    failed_attempts: RateLimiter,
}

/// Returns the catalog door. Every call needs an app's key as a bearer token.
pub(crate) fn router(trunk: Trunk, browser: crate::browser::Controls) -> Router {
    let guard = AppAuth { trunk: trunk.clone(), failed_attempts: RateLimiter::new(20, Duration::from_secs(60)) };
    let calls = Router::new()
        .route("/connection", get(connection))
        .route("/sources", get(sources))
        .route("/sources/{id}/icon", get(icon))
        .route("/items", get(items))
        .route("/items/{id}", get(item))
        .route("/items/{id}/cover", get(cover))
        .route("/items/{id}/streams", post(streams))
        .route("/streams", get(addresses))
        .route("/sessions", get(sessions))
        .merge(files::routes())
        .merge(listening::routes())
        .merge(controls::routes())
        // A path that is no call still asks for an app's key before it says so.
        .fallback(|| async { Refusal::from(Refused::NotFound) })
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::from_fn_with_state(guard, auth))
        .layer(Extension(browser))
        .layer(middleware::map_response(unkept))
        .with_state(trunk);
    Router::new().nest(PATH, calls)
}

/// Nothing this door says is to be kept by anything between it and the caller.
async fn unkept(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.entry(X_CONTENT_TYPE_OPTIONS).or_insert_with(|| HeaderValue::from_static("nosniff"));
    headers.entry(REFERRER_POLICY).or_insert_with(|| HeaderValue::from_static("no-referrer"));
    response
}

async fn auth(State(guard): State<AppAuth>, mut request: Request, next: Next) -> Response {
    let token = request.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let Some(grant) = token.and_then(|token| guard.trunk.grant_for(token)) else {
        let caller = request_id::peer_ip(&request);
        if !guard.failed_attempts.allow(caller, Instant::now()) {
            tracing::warn!(peer = %caller, "catalog-door authentication rate limit exceeded");
            return Refusal { status: StatusCode::TOO_MANY_REQUESTS, error: "rate_limited", message: "Too many authentication attempts." }.into_response();
        }
        let refusal = Refusal { status: StatusCode::UNAUTHORIZED, error: "key_invalid", message: "The key is missing, wrong or withdrawn." };
        return ([(WWW_AUTHENTICATE, "Bearer")], refusal).into_response();
    };
    request.extensions_mut().insert(grant);
    next.run(request).await
}

/// A refusal in the contract's shape: a code a program reads, and a few plain words.
struct Refusal {
    status: StatusCode,
    error: &'static str,
    message: &'static str,
}

const NOT_GRANTED: Refusal = Refusal { status: StatusCode::FORBIDDEN, error: "not_granted", message: "The key is good but does not allow this." };
const INVALID: Refusal = Refusal { status: StatusCode::BAD_REQUEST, error: "invalid", message: "The call is not one this title takes." };

impl From<Refused> for Refusal {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::NotFound => Self { status: StatusCode::NOT_FOUND, error: "not_found", message: "There is nothing by that name for this key." },
            Refused::Listener => Self { status: StatusCode::CONFLICT, error: "listener_unavailable", message: "That listener cannot play that title." },
            Refused::Unavailable => Self { status: StatusCode::SERVICE_UNAVAILABLE, error: "unavailable", message: "The service cannot answer now." },
        }
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        if self.status.is_server_error() {
            tracing::warn!(status = self.status.as_u16(), code = self.error, "catalog door returned server error");
        }
        (self.status, Json(json!({ "error": self.error, "message": self.message }))).into_response()
    }
}

async fn connection(Extension(grant): Extension<Grant>) -> Json<Value> {
    let granted = [(true, "catalog"), (grant.sessions, "sessions"), (grant.files, "files"), (grant.listening, "listening"), (grant.controls, "controls")];
    let grants: Vec<&str> = granted.into_iter().filter_map(|(on, name)| on.then_some(name)).collect();
    Json(json!({
        "format": "media-connection",
        "version": 1,
        "name": crate::api::NAME,
        "profiles": [
            { "id": "media-catalog", "major": 1, "features": ["covers", "listeners", "source-icons", "per-part", "files"] },
            { "id": "playback-sessions", "major": 1, "features": ["rate", "transport"] },
            { "id": "listening-reports", "major": 1, "features": [] },
        ],
        "grants": grants,
    }))
}

/// What is playing now. A read: it starts nothing, and it is not worth a log line each time.
async fn sessions(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>) -> Result<Json<Value>, Refusal> {
    if !grant.sessions {
        return Err(NOT_GRANTED);
    }
    Ok(Json(json!({ "sessions": trunk.catalog_sessions(&grant) })))
}

async fn sources(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>) -> Json<Value> {
    Json(json!({ "sources": trunk.catalog_sources(&grant) }))
}

async fn icon(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>, Path(id): Path<String>) -> Result<Response, Refusal> {
    let shown = trunk.catalog_sources(&grant).iter().any(|source| source.id == id);
    let bytes = crate::pages::integration_icon(&id).filter(|_| shown).ok_or(Refused::NotFound)?;
    Ok(picture("image/png", bytes.to_vec()))
}

async fn items(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>, uri: Uri) -> Json<Value> {
    let found = trunk.catalog_items(&grant, asked(&uri, "source"), asked(&uri, "kind"));
    // Opry answers the whole list at once. A caller still follows a cursor when one is given.
    Json(json!({ "items": found, "next_cursor": null }))
}

/// One query parameter, as it was written. Ids and kinds need no decoding.
fn asked<'a>(uri: &'a Uri, name: &str) -> Option<&'a str> {
    uri.query()?.split('&').filter_map(|pair| pair.split_once('=')).find(|(key, value)| *key == name && !value.is_empty()).map(|(_, value)| value)
}

async fn item(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>, Path(id): Path<String>) -> Result<Json<Value>, Refusal> {
    let mut detail = trunk.catalog_item(&grant, &id)?;
    // A book on the household's library server: that server has its chapters. Without an
    // answer the title is still given, with what Opry kept at the last sync.
    if detail.ask_library
        && let Ok(contents) = crate::direct::contents_of(&trunk, &id, None).await
    {
        if let Some(parts) = contents.tracks {
            detail.item.parts_count = Some(parts.len());
            detail.parts = parts;
        } else {
            detail = detail.with_chapters(&contents.chapters);
        }
        detail.description = contents.description.or(detail.description);
    }
    Ok(Json(json!(detail)))
}

async fn cover(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>, Path(id): Path<String>) -> Result<Response, Refusal> {
    match trunk.catalog_cover(&grant, &id)? {
        Cover::Picture(bytes) => Ok(picture("image/jpeg", bytes)),
        Cover::None => Err(Refused::NotFound.into()),
        Cover::Library => {
            let (kind, bytes) = crate::direct::cover_of(&trunk, &id).await.map_err(|_| Refused::NotFound)?;
            let kind = PICTURES.into_iter().find(|allowed| *allowed == kind).ok_or(Refused::NotFound)?;
            Ok(picture(kind, bytes))
        }
    }
}

fn picture(kind: &'static str, bytes: Vec<u8>) -> Response {
    ([(CONTENT_TYPE, kind), (X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response()
}

#[derive(Deserialize)]
struct Wanted {
    #[serde(default)]
    listener: Option<String>,
    #[serde(default)]
    layout: Option<String>,
}

async fn streams(
    State(trunk): State<Trunk>,
    Extension(grant): Extension<Grant>,
    Path(id): Path<String>,
    body: Result<Json<Wanted>, JsonRejection>,
) -> Result<Json<Value>, Refusal> {
    let Ok(Json(wanted)) = body else { return Err(INVALID) };
    let layout = wanted.layout.as_deref().unwrap_or("single");
    // A title outside the grant is not found before a layout it does not offer is refused.
    if !trunk.catalog_item(&grant, &id)?.item.layouts.contains(&layout) {
        return Err(INVALID);
    }
    let listener = wanted.listener.as_deref();
    if layout == PER_PART {
        return per_part(&trunk, &grant, &id, listener).await;
    }
    let stream = trunk.catalog_address(&grant, &id, listener)?;
    tracing::info!(app = %grant.app, item = %id, personal = stream.listener.is_some(), "a connected app asked for a title's address");
    Ok(Json(json!({ "streams": [stream] })))
}

/// One address for each chapter. The library server says what the chapters are, as the
/// listener would hear them; a book it gives no chapters for has no such addresses.
async fn per_part(trunk: &Trunk, grant: &Grant, id: &str, listener: Option<&str>) -> Result<Json<Value>, Refusal> {
    let listener_account = listener.filter(|wanted| trunk.catalog_item(grant, id).is_ok_and(|d| d.item.listeners.iter().any(|l| l.id == *wanted)));
    if listener.is_some() && listener_account.is_none() {
        return Err(Refused::Listener.into());
    }
    let contents = crate::direct::contents_of(trunk, id, listener_account).await.map_err(|_| Refused::Unavailable)?;
    let chapters: Vec<String> = contents.chapters.into_iter().map(|(title, _)| title).collect();
    if chapters.is_empty() {
        return Err(INVALID);
    }
    let streams = trunk.catalog_part_addresses(grant, id, listener, &chapters)?;
    tracing::info!(app = %grant.app, item = %id, personal = listener.is_some(), parts = streams.len(), "a connected app asked for a title's chapter addresses");
    Ok(Json(json!({ "streams": streams })))
}

async fn addresses(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>) -> Result<Json<Value>, Refusal> {
    Ok(Json(json!({ "streams": trunk.catalog_addresses(&grant)? })))
}
