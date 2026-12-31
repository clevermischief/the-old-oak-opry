//! The front door: the one port a proxy needs. It carries the stream addresses speakers
//! fetch, Opry's own pages, and the calls those pages make.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, FORWARDED, HOST, LOCATION, ORIGIN, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};

use crate::auth::AuthService;
pub use crate::auth::Principal;
use crate::auth::session::{PhoneHttps, is_https};
use crate::config::RuntimeEnv;
use crate::homenet::Policy;
use crate::net::Peer;
use crate::request_id::{self, RateLimiter};
use crate::secret::Key;
use crate::trunk::Trunk;
use crate::{api, pages, streamdoor};

#[cfg(feature = "webrtc")]
mod rtc;

/// Boundary authentication policy for parent pages and `/api` routes.
#[derive(Clone)]
pub enum AuthPolicy {
    LocalOwner,
    Required(Key),
    RequiredWithService { api_key: Key, auth: Arc<AuthService> },
}

/// Resolved home client IP (accounting for trusted reverse proxies) passed from `home_only` to `authenticate`.
#[derive(Clone, Copy, Debug)]
struct CallerAddr(IpAddr);

#[derive(Clone)]
struct AuthBoundary {
    policy: AuthModeInner,
    failed_attempts: RateLimiter,
}

#[derive(Clone)]
enum AuthModeInner {
    LocalOwner,
    Required { api_key: Key, auth: Arc<AuthService> },
}

/// Returns the front door. Everything on it is for callers inside the home.
///
/// Parent routes pass through a single boundary `AuthPolicy` middleware that injects a
/// `Principal` (or refuses unauthenticated requests in `AuthPolicy::Required` mode).
pub fn router(trunk: Trunk, home: Policy, door: api::Door) -> Router {
    with_browser(trunk, home, door, None)
}

pub fn with_browser(trunk: Trunk, home: Policy, door: api::Door, socket: Option<String>) -> Router {
    with_sessions(trunk, home, door, crate::browser::Sockets::new(socket, 1))
}

/// Returns the front door with an explicit boundary `AuthPolicy` (used for full-auth mode and tests).
pub fn with_auth(trunk: Trunk, home: Policy, door: api::Door, socket: Option<String>, auth: AuthPolicy) -> Router {
    with_sessions_auth(trunk, home, door, crate::browser::Sockets::new(socket, 1), auth)
}

pub(crate) fn with_sessions(trunk: Trunk, home: Policy, door: api::Door, sockets: crate::browser::Sockets) -> Router {
    with_sessions_auth(trunk, home, door, sockets, AuthPolicy::LocalOwner)
}

pub(crate) fn with_sessions_auth(trunk: Trunk, home: Policy, door: api::Door, sockets: crate::browser::Sockets, auth: AuthPolicy) -> Router {
    with_sessions_auth_metrics(trunk, home, door, sockets, (auth, crate::metrics::Collector::default())).0
}

pub(crate) fn with_sessions_auth_metrics(
    trunk: Trunk,
    home: Policy,
    door: api::Door,
    sockets: crate::browser::Sockets,
    (auth, collector): (AuthPolicy, crate::metrics::Collector),
) -> (Router, Router) {
    let (streams, phone_streams) = streamdoor::with_browser(trunk.clone(), home.clone(), sockets.clone());
    let guard = Arc::new(home.clone());
    let (policy, auth_svc, sign_in_required) = match auth {
        AuthPolicy::LocalOwner => {
            let svc = Arc::new(AuthService::new(trunk.db().clone(), RuntimeEnv::Development, home.trusted.clone(), None, None));
            (AuthModeInner::LocalOwner, svc, false)
        }
        AuthPolicy::Required(api_key) => {
            let svc = Arc::new(AuthService::new(trunk.db().clone(), RuntimeEnv::Development, home.trusted.clone(), None, None));
            (AuthModeInner::Required { api_key, auth: svc.clone() }, svc, true)
        }
        AuthPolicy::RequiredWithService { api_key, auth } => (AuthModeInner::Required { api_key, auth: auth.clone() }, auth, true),
    };
    let boundary = Arc::new(AuthBoundary { policy, failed_attempts: RateLimiter::new(20, Duration::from_secs(60)) });
    let writes = Writes { changes: RateLimiter::new(120, Duration::from_secs(60)), view: RateLimiter::new(VIEW_PER_MINUTE, Duration::from_secs(60)) };
    let browser = !sockets.pools().is_empty() || trunk.library_setup().is_some();
    let api_router = api::routes(Arc::new(door))
        .merge(crate::auth::routes::me_routes(auth_svc.clone()))
        .merge(crate::auth::admin_routes::routes(auth_svc.clone()))
        .merge(crate::metrics::routes::routes(trunk.clone(), collector.clone()));
    let mut apis = crate::browser::collection_route(trunk.clone()).nest("/api", api_router);
    apis = apis.merge(crate::browser::integrations_route(trunk.clone(), browser, sockets.clone()));
    if browser {
        apis = apis.merge(crate::browser::routes(trunk.clone(), sockets.clone()));
    }
    let apis = apis
        .merge(crate::browser::status_route(sockets.clone(), trunk.clone()))
        .merge(crate::direct::routes(trunk.clone()))
        .layer(middleware::from_fn_with_state(writes.clone(), guard_mutations))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::map_response(request_id::api_headers));
    #[cfg(feature = "webrtc")]
    let apis = rtc::attach(apis, guard.clone(), boundary.clone(), writes.clone());
    let auth_public = crate::auth::routes::public_routes(auth_svc, sign_in_required)
        .layer(axum::Extension(trunk.clone()))
        .layer(middleware::from_fn_with_state(writes, guard_mutations))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::map_response(request_id::api_headers));
    let parents = pages::router().merge(apis).merge(phone_streams).layer(middleware::from_fn_with_state(boundary, authenticate));
    let for_parents = auth_public.merge(parents).layer(middleware::from_fn_with_state(guard, home_only));
    let front =
        streams.clone().merge(for_parents).layer(middleware::from_fn_with_state(collector, observe_http)).layer(middleware::from_fn(request_id::attach));
    (front, streams)
}

async fn observe_http(State(collector): State<crate::metrics::Collector>, request: Request, next: Next) -> Response {
    let started = Instant::now();
    let response = next.run(request).await;
    collector.record_http(response.status().as_u16(), started.elapsed().as_secs_f64() * 1000.0);
    response
}

/// Static assets and sign-in/setup pages reachable before a browser holds a session cookie.
fn is_public_page_asset(path: &str) -> bool {
    matches!(
        path,
        "/signin"
            | "/setup"
            | "/app.css"
            | "/tokens.css"
            | "/theme.js"
            | "/signin.js"
            | "/passkeys.js"
            | "/setup.js"
            | "/icons.svg"
            | "/icon.svg"
            | "/icon-180.png"
            | "/icon-192.png"
            | "/icon-512.png"
            | "/manifest.webmanifest"
            | "/sw.js"
    )
}

/// Enforces boundary authentication and injects `Principal` for every parent route.
async fn authenticate(State(boundary): State<Arc<AuthBoundary>>, ConnectInfo(Peer(peer)): ConnectInfo<Peer>, mut request: Request, next: Next) -> Response {
    let caller_ip = request.extensions().get::<CallerAddr>().map_or_else(|| peer.ip().to_canonical(), |addr| addr.0);
    let path = request.uri().path().to_owned();
    let principal = match &boundary.policy {
        AuthModeInner::LocalOwner => Principal::LocalOwner,
        AuthModeInner::Required { api_key, auth } => {
            if is_public_page_asset(&path) {
                return next.run(request).await;
            }
            let bearer = request.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
            if bearer.is_some_and(|t| api_key.matches(t)) {
                Principal::Authenticated
            } else if let Some(user_principal) = auth.resolve_request(request.headers(), peer.ip()) {
                if !matches!(request.extensions().get::<PhoneHttps>(), Some(PhoneHttps(true)))
                    && let Some(id) = user_principal.user_id()
                    && !auth.db.mfa_factors_for_user(id).is_ok_and(|f| f.is_empty())
                {
                    return StatusCode::FORBIDDEN.into_response();
                }
                user_principal
            } else {
                return refuse_unauthenticated(&boundary, auth, caller_ip, &path);
            }
        }
    };
    request.extensions_mut().insert(principal);
    next.run(request).await
}

fn refuse_unauthenticated(boundary: &AuthBoundary, auth: &AuthService, caller_ip: IpAddr, path: &str) -> Response {
    if path.starts_with("/api/") || path == "/api" {
        if !boundary.failed_attempts.allow(caller_ip, Instant::now()) {
            tracing::warn!(caller = %caller_ip, "front-door authentication rate limit exceeded");
            return (StatusCode::TOO_MANY_REQUESTS, "too many authentication attempts").into_response();
        }
        tracing::info!(caller = %caller_ip, "an unauthenticated front-door request was refused");
        return ([(WWW_AUTHENTICATE, "Bearer")], StatusCode::UNAUTHORIZED).into_response();
    }
    let target = if auth.setup_required() { "/setup" } else { "/signin" };
    (StatusCode::SEE_OTHER, [(LOCATION, target)]).into_response()
}

/// Installed only on the TLS listener. A proxy must overwrite both headers and
/// connect from an explicit peer. Neither Origin nor the advertised URL is evidence.
pub(crate) fn protected(router: Router, home: Policy, proxy: bool) -> Router {
    router.layer(middleware::from_fn_with_state((Arc::new(home), proxy), check_transport))
}

async fn check_transport(
    State((home, proxy)): State<(Arc<Policy>, bool)>,
    ConnectInfo(Peer(peer)): ConnectInfo<Peer>,
    mut request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let valid = if proxy {
        let single = |name| {
            let mut values = headers.get_all(name).iter();
            let first = values.next()?.to_str().ok()?;
            values.next().is_none().then_some(first)
        };
        home.trusted.iter().any(|p| p.contains(peer.ip()))
            && single("x-forwarded-proto") == Some("https")
            && single("x-forwarded-for").is_some_and(|ip| ip.parse::<IpAddr>().is_ok())
    } else {
        !headers.contains_key("x-forwarded-proto") && !headers.contains_key("x-forwarded-for")
    };
    if !valid || headers.contains_key(FORWARDED) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if headers.get_all(ORIGIN).iter().any(|origin| !origin.as_bytes().starts_with(b"https://")) && !matches!(*request.method(), Method::GET | Method::HEAD) {
        return StatusCode::FORBIDDEN.into_response();
    }
    request.extensions_mut().insert(PhoneHttps(true));
    #[cfg(feature = "webrtc")]
    request.extensions_mut().insert(rtc::Tls);
    next.run(request).await
}

/// The private door, for the home network and Opry's own machine only. Its keys are still asked for.
pub fn private_for_home(private: Router, home: &Policy) -> Router {
    private.layer(middleware::from_fn_with_state(Arc::new(home.with_loopback()), home_only))
}

/// Lets a request through only when it comes from inside the home.
async fn home_only(State(home): State<Arc<Policy>>, ConnectInfo(Peer(peer)): ConnectInfo<Peer>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    let forwarded_for: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
    let caller = home.caller(peer.ip(), &forwarded_for, headers.contains_key(FORWARDED));
    if !caller.home {
        tracing::info!(peer = %peer.ip(), forwarded = !forwarded_for.is_empty(), "a caller from outside the home was refused");
        return StatusCode::NOT_FOUND.into_response();
    }
    if request.extensions().get::<PhoneHttps>().is_none() {
        let secure = is_https(headers, peer.ip(), &home.trusted);
        request.extensions_mut().insert(PhoneHttps(secure));
    }
    if let Some(addr) = caller.addr {
        request.extensions_mut().insert(CallerAddr(addr));
    }
    next.run(request).await
}

/// The household browser's view asks for a picture several times a second and sends each key a parent types.
const VIEW_PER_MINUTE: usize = 1800;

/// What one device may send in a minute. The browser's view has a budget of its own, so that looking
/// at a page cannot use up what typing a password or saving a setting needs.
#[derive(Clone)]
struct Writes {
    changes: RateLimiter,
    view: RateLimiter,
}

/// Blocks cross-site mutations, enforces JSON content type on front-door POSTs, and rate-limits writes.
async fn guard_mutations(State(writes): State<Writes>, ConnectInfo(Peer(peer)): ConnectInfo<Peer>, request: Request, next: Next) -> Response {
    let method = request.method();
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(request).await;
    }
    if is_cross_site(request.headers()) {
        tracing::warn!("a cross-site front-door mutation was refused");
        return api::Problem::new(StatusCode::FORBIDDEN, "cross-site request refused").into_response();
    }
    if *method == Method::POST && request.uri().path() != "/auth/logout" && !has_json_content_type(request.headers()) {
        return api::Problem::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "send JSON").into_response();
    }
    let caller_ip = request.extensions().get::<CallerAddr>().map_or_else(|| peer.ip().to_canonical(), |addr| addr.0);
    let budget = if request.uri().path() == "/api/browser" { &writes.view } else { &writes.changes };
    if !budget.allow(caller_ip, Instant::now()) {
        tracing::warn!(caller = %caller_ip, "front-door write rate limit exceeded");
        return api::Problem::new(StatusCode::TOO_MANY_REQUESTS, "too many write requests").into_response();
    }
    // A cached page or a missing worker must never reopen the old command path.
    #[cfg(feature = "webrtc")]
    if request.uri().path() == "/api/browser" && request.extensions().get::<rtc::Connected>().is_none() {
        return api::Problem::new(StatusCode::FORBIDDEN, "browser commands require WebRTC").into_response();
    }
    next.run(request).await
}

fn is_cross_site(headers: &HeaderMap) -> bool {
    if headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("cross-site")) {
        return true;
    }
    let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(host) = headers.get(HOST).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    origin_authority(origin).is_none_or(|auth| !auth.eq_ignore_ascii_case(host.trim()))
}

fn origin_authority(origin: &str) -> Option<&str> {
    let trimmed = origin.trim();
    let rest = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://"))?;
    (!rest.is_empty() && !rest.contains(['/', '?', '#'])).then_some(rest)
}

fn has_json_content_type(headers: &HeaderMap) -> bool {
    let Some(raw) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    raw.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}
