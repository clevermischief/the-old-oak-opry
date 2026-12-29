//! The private door: for the opry command, for Opry's own pages when they exist, and for
//! any controller the household chooses to connect.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Request, State};
use axum::http::StatusCode;
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, WWW_AUTHENTICATE};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use futures_util::stream::{self, Stream};
use serde::{Deserialize, Serialize};

use crate::frontdoor::Principal;
use crate::request_id::{self, RateLimiter};
use crate::store::Kind;
use crate::trunk::{ActivityView, BranchView, Command, Error, Hint, RootView, Snapshot, Trunk};
use crate::{encode, pcm};

const BODY_LIMIT: usize = 64 * 1024;
/// What Opry calls itself, to a parent and to a program that asks.
pub const NAME: &str = "The Old Oak Opry";

/// What the private door needs.
pub struct Door {
    pub trunk: Trunk,
    pub version: String,
    pub public_url: String,
    /// How often an idle event stream gets a comment line.
    pub keep_alive: Duration,
}

/// What `GET /v1/info` returns.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Info {
    pub name: String,
    pub version: String,
    /// Build revision (Git commit SHA embedded at compile time).
    #[serde(default)]
    pub revision: String,
    pub public_url: String,
    /// Whether Opry's pages require per-device sign-in.
    #[serde(default)]
    pub sign_in: bool,
    pub kinds: Vec<Kind>,
    pub format: Format,
}

/// The stream format every speaker is sent until it has been checked.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Format {
    pub content_type: String,
    pub rate: u32,
    pub channels: u32,
    pub bit_rate_kbps: u32,
}

/// Returns the private door. Every call needs the key as a bearer token. The catalog door for
/// connected apps is on the same listener and takes only an app's own key.
pub fn router(door: Door) -> Router {
    router_with(door, crate::browser::Controls::default())
}

#[derive(Clone)]
struct PrivateAuth {
    door: Arc<Door>,
    failed_attempts: RateLimiter,
    front_sign_in: bool,
}

/// The private door, with the household browser that a connected app's speed command reaches.
pub(crate) fn router_with(door: Door, browser: crate::browser::Controls) -> Router {
    router_with_sign_in(door, browser, false)
}

/// The private door, recording whether front-door page sign-in is active for `/v1/info`.
pub(crate) fn router_with_sign_in(door: Door, browser: crate::browser::Controls, front_sign_in: bool) -> Router {
    let door = Arc::new(door);
    let apps = crate::appdoor::router(door.trunk.clone(), browser);
    let guard = PrivateAuth { door: door.clone(), failed_attempts: RateLimiter::new(20, Duration::from_secs(60)), front_sign_in };
    let fallback_guard = guard.clone();
    let guarded = routes(door).layer(middleware::from_fn_with_state(guard, auth));
    // A path that is no call still asks for the key, so the door says nothing about itself.
    guarded
        .merge(apps)
        .fallback(move |request: Request| async move {
            if admitted(&fallback_guard.door, &request) { StatusCode::NOT_FOUND.into_response() } else { refused_for(&fallback_guard, &request) }
        })
        .layer(middleware::from_fn(request_id::attach))
}

/// Returns the calls, guarded so any mounting without an auth boundary fails closed.
pub fn routes(door: Arc<Door>) -> Router {
    Router::new()
        .route("/v1/info", get(info))
        .merge(crate::trunk::addresses::routes())
        .route("/v1/roots", get(list_roots).post(add_root))
        .route("/v1/roots/{id}", delete(remove_root).patch(update_root))
        .route("/v1/roots/{id}/branches", post(add_branch))
        .route("/v1/roots/{id}/command", post(command))
        .route("/v1/branches/{id}", delete(remove_branch))
        .route("/v1/branches/{id}/listening", put(listening))
        .route("/v1/events", get(events))
        .route("/v1/activity", get(activity).put(keep_activity))
        .route("/v1/streams", get(streams).put(limit_streams))
        .route("/v1/direct/sync", post(sync_direct))
        .merge(crate::soundcheck::routes())
        .merge(crate::speaker_list::routes())
        .merge(crate::controllers::routes())
        .merge(crate::apps::routes())
        .layer(middleware::from_fn(require_principal))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::map_response(request_id::api_headers))
        .with_state(door)
}

pub(crate) async fn require_principal(request: Request, next: Next) -> Response {
    if request.extensions().get::<Principal>().is_none() {
        tracing::warn!("an API route was invoked without a boundary Principal");
        return refused();
    }
    next.run(request).await
}

async fn auth(State(guard): State<PrivateAuth>, mut request: Request, next: Next) -> Response {
    if !admitted(&guard.door, &request) {
        return refused_for(&guard, &request);
    }
    request.extensions_mut().insert(Principal::PrivateApi { front_sign_in: guard.front_sign_in });
    next.run(request).await
}

fn admitted(door: &Door, request: &Request) -> bool {
    let token = request.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    token.is_some_and(|t| door.trunk.check_api_key(t))
}

fn refused_for(guard: &PrivateAuth, request: &Request) -> Response {
    let caller = request_id::peer_ip(request);
    if !guard.failed_attempts.allow(caller, Instant::now()) {
        tracing::warn!(peer = %caller, "private-door authentication rate limit exceeded");
        return Problem::new(StatusCode::TOO_MANY_REQUESTS, "too many authentication attempts").into_response();
    }
    refused()
}

fn refused() -> Response {
    let problem = Problem::new(StatusCode::UNAUTHORIZED, "the key is missing or wrong");
    ([(WWW_AUTHENTICATE, "Bearer")], problem).into_response()
}

async fn info(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> Json<Info> {
    Json(Info {
        name: NAME.to_owned(),
        version: door.version.clone(),
        revision: crate::cli::REVISION.to_owned(),
        public_url: door.public_url.clone(),
        sign_in: principal.sign_in_active(),
        kinds: vec![Kind::Receiver, Kind::Browser, Kind::Tone],
        format: Format {
            content_type: encode::Format::DEFAULT.content_type().to_owned(),
            rate: pcm::RATE,
            channels: pcm::CHANNELS,
            bit_rate_kbps: encode::BIT_RATE_KBPS,
        },
    })
}

/// Who is listening now, and who has listened in the days the household keeps. Each listener's
/// address comes with what the home's own name server calls it, where it has a name there.
/// Scoped to the caller's household groups; cross-group speakers show `"In use"` without titles.
async fn activity(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> Json<serde_json::Value> {
    let view = scope_activity(door.trunk.activity(), &door.trunk, &principal);
    let playing = view.playing.iter().flat_map(|source| source.speakers.iter().map(|s| s.from.clone()));
    let addresses: Vec<String> = view.now.iter().map(|l| l.from.clone()).chain(playing).chain(view.past.iter().map(|v| v.from.clone())).collect();
    let hosts = crate::hostnames::names(addresses).await;
    let mut answer = serde_json::to_value(&view).unwrap_or_default();
    if let Some(fields) = answer.as_object_mut() {
        fields.insert("hosts".to_owned(), serde_json::json!(hosts));
        if principal.is_super_admin() {
            let requests = door.trunk.direct_notices();
            if !requests.is_empty() {
                fields.insert("requests".into(), serde_json::json!(requests));
            }
        }
        fields.insert("formats".to_owned(), serde_json::json!(crate::speaker_list::formats()));
    }
    Json(answer)
}

fn scope_activity(mut view: ActivityView, trunk: &Trunk, principal: &Principal) -> ActivityView {
    use crate::auth::scope::{can_see_playing_item, can_see_speaker};
    if principal.is_super_admin() {
        return view;
    }
    let db = trunk.db();
    view.now = view
        .now
        .into_iter()
        .filter_map(|mut item| {
            if can_see_playing_item(principal, trunk, &item.branch_id) {
                Some(item)
            } else if !item.from.is_empty() && can_see_speaker(principal, db, &item.from) {
                item.branch_id = String::new();
                item.label = "In use".to_owned();
                item.source = "Another group".to_owned();
                Some(item)
            } else {
                None
            }
        })
        .collect();
    let mut scoped_playing = Vec::new();
    for mut src in view.playing {
        let mut kept_speakers = Vec::new();
        let mut any_foreign = false;
        for mut sp in src.speakers {
            sp.listener = None; // Only SuperAdmin may disconnect speakers.
            if src.kind == "check" || can_see_playing_item(principal, trunk, &sp.branch_id) {
                kept_speakers.push(sp);
            } else if !sp.from.is_empty() && can_see_speaker(principal, db, &sp.from) {
                sp.branch_id = String::new();
                sp.label = "In use".to_owned();
                any_foreign = true;
                kept_speakers.push(sp);
            }
        }
        if !kept_speakers.is_empty() {
            if any_foreign {
                src.title = "In use".to_owned();
                src.artist = String::new();
                src.name = "In use".to_owned();
                src.root_id = String::new();
            }
            src.speakers = kept_speakers;
            scoped_playing.push(src);
        }
    }
    view.playing = scoped_playing;
    view.past.retain(|visit| can_see_playing_item(principal, trunk, &visit.branch_id));
    view.downloads.retain(|download| can_see_playing_item(principal, trunk, &download.item));
    view
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keep {
    days: u32,
}

/// A parent's choice, on the Settings page, of how many days of visits are kept.
async fn keep_activity(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Body(keep): Body<Keep>,
) -> Result<Json<ActivityView>, Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    Ok(Json(door.trunk.keep_activity(keep.days)?))
}

/// How many recordings the browser may play at once, and how many it is playing.
async fn streams(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> Result<Json<crate::trunk::StreamsView>, Problem> {
    crate::auth::scope::require_see_browser(&principal, door.trunk.db(), crate::browser::ROOT)?;
    Ok(Json(door.trunk.streams()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    limit: u32,
}

/// A parent's choice of that limit on the Settings page.
async fn limit_streams(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Body(chosen): Body<Limit>,
) -> Result<Json<crate::trunk::StreamsView>, Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    Ok(Json(door.trunk.limit_streams(chosen.limit)?))
}

fn scope_snapshot(mut snapshot: Snapshot, trunk: &Trunk, principal: &Principal) -> Snapshot {
    if principal.is_super_admin() {
        return snapshot;
    }
    let db = trunk.db();
    snapshot.roots.retain(|r| r.kind == Kind::Browser && crate::auth::scope::can_see_browser(principal, db, &r.id));
    for root in &mut snapshot.roots {
        if !crate::auth::scope::can_manage_browser(principal, db, &root.id) {
            root.branches.retain(|branch| !branch.direct);
            root.title.clear();
            root.artist.clear();
        }
    }
    snapshot
}

async fn list_roots(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> Json<Snapshot> {
    Json(scope_snapshot(door.trunk.snapshot(), &door.trunk, &principal))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRoot {
    name: String,
    kind: Kind,
    #[serde(default)]
    id: Option<String>,
}

async fn add_root(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Body(new): Body<NewRoot>,
) -> Result<(StatusCode, Json<RootView>), Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    let view = door.trunk.add_root(&new.name, new.kind, new.id.as_deref())?;
    Ok((StatusCode::CREATED, Json(view)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RootChange {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn update_root(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(change): Body<RootChange>,
) -> Result<Json<RootView>, Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    Ok(Json(door.trunk.update_root(&id, change.name.as_deref(), change.enabled)?))
}

async fn remove_root(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    door.trunk.remove_root(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewBranch {
    #[serde(default)]
    label: String,
}

async fn add_branch(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(new): Body<NewBranch>,
) -> Result<(StatusCode, Json<BranchView>), Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    let view = door.trunk.add_branch(&id, &new.label)?;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn remove_branch(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<StatusCode, Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    door.trunk.remove_branch(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sync_direct(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> Result<Json<serde_json::Value>, Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    let (synced, failed) = crate::direct::sync_all_direct(&door.trunk).await;
    Ok(Json(serde_json::json!({ "synced": synced, "failed": failed })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Button {
    cmd: Command,
}

async fn command(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(button): Body<Button>,
) -> Result<StatusCode, Problem> {
    if !principal.is_super_admin() && !crate::auth::scope::can_see_browser(&principal, door.trunk.db(), &id) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot control that source."));
    }
    door.trunk.command(&id, button.cmd)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HintBody {
    state: Hint,
    #[serde(default)]
    speaker: String,
}

async fn listening(
    State(door): State<Arc<Door>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(hint): Body<HintBody>,
) -> Result<StatusCode, Problem> {
    crate::auth::scope::require_super_admin(&principal)?;
    door.trunk.set_listening(&id, hint.state, &hint.speaker)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Streams the live state: once at the start, then after every change.
async fn events(State(door): State<Arc<Door>>, Extension(principal): Extension<Principal>) -> impl IntoResponse {
    let changes = door.trunk.subscribe();
    let states = stream::unfold((changes, door.trunk.clone(), principal, true), |(mut changes, trunk, principal, first)| async move {
        if !first && changes.changed().await.is_err() {
            return None;
        }
        if trunk.is_closed() || !principal.feed_access_current(trunk.db()) {
            return None;
        }
        let snap = scope_snapshot(trunk.snapshot(), &trunk, &principal);
        let event = Event::default().event("state").json_data(snap).ok()?;
        Some((Ok::<_, Infallible>(event), (changes, trunk, principal, false)))
    });
    ([(CACHE_CONTROL, "no-store")], sse(states, door.keep_alive))
}

fn sse(states: impl Stream<Item = Result<Event, Infallible>> + Send + 'static, keep_alive: Duration) -> impl IntoResponse {
    Sse::new(states).keep_alive(KeepAlive::new().interval(keep_alive).text("keep-alive"))
}

/// A refusal, as the door writes it: a status and a few plain words.
#[derive(Debug)]
pub struct Problem {
    status: StatusCode,
    error: String,
    internal: Option<String>,
}

impl Problem {
    pub(crate) fn new(status: StatusCode, error: &str) -> Self {
        Self { status, error: error.to_owned(), internal: None }
    }
}

impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        match e {
            Error::NotFound(_) => Self { status: StatusCode::NOT_FOUND, error: e.to_string(), internal: None },
            Error::Invalid(_) => Self { status: StatusCode::BAD_REQUEST, error: e.to_string(), internal: None },
            Error::Cannot(_) => Self { status: StatusCode::CONFLICT, error: e.to_string(), internal: None },
            Error::Closed => Self { status: StatusCode::SERVICE_UNAVAILABLE, error: e.to_string(), internal: None },
            Error::Internal(detail) => {
                Self { status: StatusCode::INTERNAL_SERVER_ERROR, error: "an internal error occurred".to_owned(), internal: Some(detail) }
            }
        }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        if self.status.is_server_error() {
            tracing::warn!(status = self.status.as_u16(), detail = self.internal.as_deref().unwrap_or(""), "private API returned server error");
        }
        (self.status, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({ "error": self.error }))).into_response()
    }
}

/// A small JSON body. It answers the caller itself when the body is bad.
pub(crate) struct Body<T>(pub(crate) T);

impl<S: Send + Sync, T> FromRequest<S> for Body<T>
where
    Json<T>: FromRequest<S, Rejection = JsonRejection>,
{
    type Rejection = Problem;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(JsonRejection::MissingJsonContentType(_)) => Err(Problem::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "send JSON")),
            Err(_) => Err(Problem::new(StatusCode::BAD_REQUEST, "the body is not the JSON this call takes")),
        }
    }
}
