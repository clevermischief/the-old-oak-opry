//! WebRTC signaling. The worker never gets a cookie or access to another route.
use super::{AuthBoundary, CallerAddr, Policy, Principal, RateLimiter, Writes, authenticate, guard_mutations, home_only};
use crate::net::Peer;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Router};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tower::ServiceExt;

#[derive(Clone)]
pub(super) struct Tls;

/// Constructible only here, after the peer delivered a command over DTLS.
#[derive(Clone)]
pub(super) struct Connected(());

// Explicit home proxy configuration. The HTTPS terminator remains trusted
// for the page, session cookie and signaling, never for a TLS marker.
#[derive(Clone)]
struct Terminator {
    proxy: Ipv4Addr,
    origin: String,
}

impl Terminator {
    fn configured() -> Option<Self> {
        let env = |name| std::env::var(name).ok();
        let proxy = env("OPRY_WEBRTC_HTTP_PROXY")?.parse::<Ipv4Addr>().ok()?;
        let origin = env("OPRY_PUBLIC_URL")?;
        if !(proxy.is_private() || proxy.is_loopback()) || env("OPRY_ENV")? != "home" || env("OPRY_TRANSPORT").is_some() || !origin.starts_with("https://") {
            return None;
        }
        Some(Self { proxy, origin })
    }

    fn allows(&self, request: &Request) -> bool {
        let headers = request.headers();
        let ext = request.extensions();
        let single = |name: &'static str| {
            let mut values = headers.get_all(name).iter();
            let first = values.next()?.to_str().ok()?;
            values.next().is_none().then_some(first)
        };
        matches!(ext.get::<ConnectInfo<Peer>>(), Some(ConnectInfo(Peer(peer))) if peer.ip().to_canonical() == self.proxy)
            && matches!(ext.get::<crate::auth::session::PhoneHttps>(), Some(crate::auth::session::PhoneHttps(true)))
            && single("host") == self.origin.strip_prefix("https://")
            && single("x-forwarded-proto") == Some("https")
            && !headers.contains_key("forwarded")
            && matches!(ext.get::<CallerAddr>(), Some(CallerAddr(ip)) if single("x-forwarded-for").and_then(|v| v.parse().ok()) == Some(*ip))
            && (request.method() != axum::http::Method::POST || single("origin") == Some(self.origin.as_str()))
    }
}

#[derive(Clone)]
struct Service {
    api: Router,
    bind: SocketAddrV4,
    slots: [Arc<Semaphore>; 2],
    starts: RateLimiter,
}

pub(super) fn attach(api: Router, home: Arc<Policy>, auth: Arc<AuthBoundary>, writes: Writes) -> Router {
    let Some(bind) = std::env::var("OPRY_WEBRTC_UDP").ok().and_then(|v| v.parse::<SocketAddrV4>().ok()) else { return api };
    if !(bind.ip().is_private() || bind.ip().is_loopback()) || !(1024..65535).contains(&bind.port()) {
        return api;
    }
    let service = Service {
        api: api
            .clone()
            .layer(middleware::from_fn(session))
            .layer(middleware::from_fn_with_state(auth, authenticate))
            .layer(middleware::from_fn_with_state(home, home_only)),
        bind,
        slots: std::array::from_fn(|_| Arc::new(Semaphore::new(1))),
        starts: RateLimiter::new(6, Duration::from_secs(60)),
    };
    let routes = Router::new()
        .route("/api/browser/offer", post(offer))
        .with_state(service)
        .layer(DefaultBodyLimit::max(16384))
        .layer(middleware::from_fn_with_state(writes, guard_mutations))
        .layer(middleware::from_fn(session))
        .layer(middleware::from_fn_with_state(Terminator::configured(), transport));
    api.merge(routes)
}

async fn transport(State(terminator): State<Option<Terminator>>, request: Request, next: Next) -> Response {
    if request.extensions().get::<Tls>().is_none() && !terminator.is_some_and(|e| e.allows(&request)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

async fn session(request: Request, next: Next) -> Response {
    if !matches!(request.extensions().get::<Principal>(), Some(Principal::User(user)) if user.session_hash.is_some()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !request.extensions().get::<Principal>().is_some_and(Principal::can_manage_any_integrations) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

struct Dispatch {
    api: Router,
    peer: ConnectInfo<Peer>,
    headers: HeaderMap,
}

async fn offer(
    State(service): State<Service>,
    peer: ConnectInfo<Peer>,
    Extension(CallerAddr(ip)): Extension<CallerAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<axum::Json<serde_json::Value>, StatusCode> {
    let std::net::IpAddr::V4(phone) = ip.to_canonical() else { return Err(StatusCode::FORBIDDEN) };
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if origins.next().is_none()
        || origins.next().is_some()
        || !(phone.is_private() || phone.is_loopback())
        || phone.is_loopback() != service.bind.ip().is_loopback()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let offers: Vec<serde_json::Value> = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if offers.len() != 6 || offers.iter().any(|o| o["type"] != "offer" || o["sdp"].as_str().is_none_or(|s| s.contains("a=candidate:"))) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !service.starts.allow(ip, Instant::now()) {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let (index, permit) =
        service.slots.iter().enumerate().find_map(|(i, s)| s.clone().try_acquire_owned().ok().map(|p| (i, p))).ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    let address = SocketAddrV4::new(*service.bind.ip(), service.bind.port() + index as u16);
    let mut selected = HeaderMap::new();
    for key in
        [header::COOKIE, header::ORIGIN, header::HOST, header::HeaderName::from_static("x-forwarded-for"), header::HeaderName::from_static("x-forwarded-proto")]
    {
        for value in headers.get_all(&key) {
            selected.append(key.clone(), value.clone());
        }
    }
    let dispatch = Dispatch { api: service.api, peer, headers: selected };
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _slot = permit;
        let _ = serve(dispatch, (address, phone, offers), tx).await;
    });
    let answer = timeout(Duration::from_secs(4), rx).await.map_err(|_| StatusCode::GATEWAY_TIMEOUT)?.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(axum::Json(answer))
}

type Setup = (SocketAddrV4, Ipv4Addr, Vec<serde_json::Value>);

async fn serve(dispatch: Dispatch, setup: Setup, tx: tokio::sync::oneshot::Sender<serde_json::Value>) -> io::Result<()> {
    let path = std::env::current_exe()?.with_file_name("opry-rtc");
    let mut child = Command::new(path).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
    let mut input = child.stdin.take().ok_or_else(invalid)?;
    let mut output = child.stdout.take().ok_or_else(invalid)?;
    write_packet(&mut input, &serde_json::to_vec(&setup)?).await?;
    let answer = timeout(Duration::from_secs(4), packet(&mut output)).await.map_err(|_| invalid())??;
    tx.send(serde_json::from_slice(&answer)?).map_err(|_| invalid())?;
    loop {
        let bytes = timeout(Duration::from_secs(45), packet(&mut output)).await.map_err(|_| invalid())??;
        let (status, data) = timeout(Duration::from_secs(6), dispatch.call(bytes)).await.map_err(|_| invalid())??;
        input.write_u16(status.as_u16()).await?;
        write_packet(&mut input, &data).await?;
        if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Ok(());
        }
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

async fn packet(output: &mut ChildStdout) -> io::Result<Vec<u8>> {
    let size = output.read_u32().await? as usize;
    if size > 32768 {
        return Err(invalid());
    }
    let mut bytes = vec![0; size];
    output.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn write_packet(input: &mut ChildStdin, bytes: &[u8]) -> io::Result<()> {
    input.write_u32(bytes.len() as u32).await?;
    input.write_all(bytes).await
}

impl Dispatch {
    async fn call(&self, bytes: Vec<u8>) -> io::Result<(StatusCode, Bytes)> {
        let (lane, action): (Option<String>, serde_json::Value) = serde_json::from_slice(&bytes)?;
        let mut path = String::from("/api/browser");
        if let Some(lane) = lane {
            if lane.len() > 256 || !lane.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
                return Err(invalid());
            }
            path.push_str("?session=");
            path.push_str(&lane);
        }
        let mut request =
            Request::post(path).header(header::CONTENT_TYPE, "application/json").body(Body::from(serde_json::to_vec(&action)?)).map_err(|_| invalid())?;
        request.headers_mut().extend(self.headers.clone());
        request.extensions_mut().insert(self.peer);
        request.extensions_mut().insert(Connected(()));
        // This is a local call from an established WebRTC session. Recheck
        // the original caller, cookie and privileges on every command.
        let reply = self.api.clone().oneshot(request).await.map_err(|_| invalid())?;
        Ok((reply.status(), to_bytes(reply.into_body(), 4 << 20).await.map_err(|_| invalid())?))
    }
}
