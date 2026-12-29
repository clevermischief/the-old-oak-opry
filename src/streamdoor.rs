//! The door speakers use: `/s/<key>`. The older long form, `/s/<key>/1.mp3`, still works.
//! A book on the household's library server also answers `/s/<key>/chapter-<n>.mp3`, one
//! address for each chapter: it starts that chapter, or carries on when the listener is in it.
//!
//! Every caller is sent MP3 unless a parent has checked that speaker or chosen for it.
//! Such a speaker gets the same sound and the same spoken introductions in its own format.

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, FORWARDED, HeaderName, USER_AGENT, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{StreamExt, stream};
use tokio::sync::Semaphore;

use crate::browser::{SeekTarget, Sockets};
use crate::direct::Request;
use crate::encode::Format;
use crate::guesses::Guesses;
use crate::homenet::Policy;
use crate::net::Peer;
use crate::remote_stream::raw;
use crate::trunk::{Arrival, Delivery, Error, Fallback, Guest, IntroKind, Trunk};
use crate::{soundcheck, transcode};

/// How many speakers may be sent a format of their own at once. Each has its own encoder; one
/// more than this is sent the stream every speaker plays.
const MOST_OWN: usize = 8;

struct Door {
    sockets: Sockets,
    voice: Arc<crate::guidance::Voice>,
    trunk: Trunk,
    home: Policy,
    guesses: Guesses,
    own: Arc<Semaphore>,
}

/// Returns the door. It serves stream addresses to callers inside the home; `GET` also
/// answers `HEAD`.
pub fn router(trunk: Trunk, home: Policy) -> Router {
    with_browser(trunk, home, Sockets::default()).0
}
pub(crate) fn with_browser(trunk: Trunk, home: Policy, sockets: Sockets) -> (Router, Router) {
    let voice = crate::guidance::Voice::new();
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(voice.clone().warm(trunk.clone()));
    }
    let door = Arc::new(Door { sockets, voice, trunk, home, guesses: Guesses::default(), own: Arc::new(Semaphore::new(MOST_OWN)) });
    let streams = Router::new().route("/s/{key}", get(serve_short)).route("/s/{key}/{file}", get(serve_long)).with_state(door.clone());
    let phone = Router::new().route("/api/listen/{key}", get(phone)).with_state(door);
    (streams, phone)
}

/// Only mounted on the authenticated parent listener. Privacy belongs to this single
/// request, never to the saved branch, speaker, listener account or another tab.
async fn phone(
    State(door): State<Arc<Door>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    axum::Extension(principal): axum::Extension<crate::auth::Principal>,
    Path(key): Path<String>,
    request: axum::extract::Request,
) -> Response {
    if !door.trunk.phone_access(&principal, &key) {
        return StatusCode::NOT_FOUND.into_response();
    }
    serve(&door, peer, (request.method(), true), Address::Branch(key), request.headers())
}

async fn serve_short(
    State(door): State<Arc<Door>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    method: Method,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    serve(&door, peer, (&method, false), Address::Branch(key), &headers)
}

/// A legacy title address, the household's remote stream or its sound check.
async fn serve_long(
    State(door): State<Arc<Door>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    method: Method,
    Path((key, file)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let address = match file.as_str() {
        "1.mp3" => Address::Branch(key),
        "resume.mp3" => Address::Remote(key),
        "check.mp3" => Address::Check(key),
        _ if let Some(number) = chapter(&file) => Address::Chapter(key, number),
        _ => SeekTarget::track(&file).map_or(Address::Unknown, |seek| Address::Seek(key, seek)),
    };
    serve(&door, peer, (&method, false), address, &headers)
}

/// The chapter a `chapter-<n>.mp3` address names, counted from one, written with no leading zero.
fn chapter(file: &str) -> Option<u32> {
    let digits = file.strip_prefix("chapter-")?.strip_suffix(".mp3")?;
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n > 0)
}

enum Address {
    Branch(String),
    Chapter(String, u32),
    Remote(String),
    Seek(String, SeekTarget),
    Check(String),
    Unknown,
}

/// Who is asking, once the door has let them in.
struct Caller<'a> {
    private: bool,
    addr: IpAddr,
    /// How the caller named itself. Opry reads nothing into it; it only tells one device from another.
    said: &'a str,
    head: bool,
}

/// Apply the same caller and key checks to title and remote stream requests.
fn serve(door: &Door, Peer(peer): Peer, (method, private): (&Method, bool), address: Address, headers: &HeaderMap) -> Response {
    let forwarded_for: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
    let caller = door.home.caller(peer.ip(), &forwarded_for, headers.contains_key(FORWARDED));
    if !caller.home {
        // Worth a line: a proxy that is not listed as trusted is the usual reason a speaker
        // gets no sound. The path is never logged, because it carries the key.
        tracing::info!(peer = %peer.ip(), forwarded = !forwarded_for.is_empty(), "a caller from outside the home was refused");
        return StatusCode::NOT_FOUND.into_response();
    }
    // A caller from outside the home, a wrong key and a wrong chapter all get the same
    // answer. A caller that keeps guessing is turned away for a while, right or wrong.
    let who = caller.addr.unwrap_or(peer.ip());
    if door.guesses.blocked(who) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let known = match &address {
        Address::Branch(key) => door.trunk.has_key(key) || door.trunk.direct_has(key),
        Address::Chapter(key, _) => door.trunk.direct_has_book(key),
        Address::Remote(key) | Address::Seek(key, _) => door.trunk.remote_key_matches(key),
        Address::Check(key) => door.trunk.check_key_matches(key),
        Address::Unknown => false,
    };
    if !known {
        door.guesses.wrong(who);
        return StatusCode::NOT_FOUND.into_response();
    }
    let said = headers.get(USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let caller = Caller { addr: who, said, head: *method == Method::HEAD, private };
    if matches!(address, Address::Check(_)) {
        // Only a parent puts the sound check on a speaker: whoever asks for it is one.
        door.trunk.seen(who, said);
    }
    if caller.head {
        tracing::info!(from = %who, "a caller checked an address");
        if matches!(address, Address::Check(_)) {
            return check(door, &caller);
        }
        let format = door.trunk.offer(who, said).0;
        return unstarted(if door.own.available_permits() == 0 { Format::DEFAULT } else { format });
    }
    let key = match &address {
        Address::Branch(k) | Address::Chapter(k, _) | Address::Remote(k) | Address::Seek(k, _) | Address::Check(k) => k,
        Address::Unknown => return StatusCode::NOT_FOUND.into_response(),
    };
    let Some(mut life) = door.trunk.stream_life(key) else { return StatusCode::NOT_FOUND.into_response() };
    let (parts, body) = answer(door, address, &caller).into_parts();
    let live = body.into_data_stream().take_until(async move {
        let _ = life.changed().await;
    });
    let response = Response::from_parts(parts, Body::from_stream(live));
    if private { response } else { noted(door, &caller, response) }
}

/// A caller becomes a speaker the pages show once it stays. A check that hangs up within the
/// start wait leaves no speaker behind, as it leaves no lane and no visit.
fn noted(door: &Door, caller: &Caller<'_>, response: Response) -> Response {
    let alive = Arc::new(());
    let still = Arc::downgrade(&alive);
    let (trunk, who, said) = (door.trunk.clone(), caller.addr, caller.said.to_owned());
    tokio::spawn(async move {
        tokio::time::sleep(trunk.stay()).await;
        if still.upgrade().is_some() {
            trunk.seen(who, &said);
        }
    });
    let (parts, body) = response.into_parts();
    let body = Body::from_stream(body.into_data_stream().map(move |piece| {
        let _ = &alive; // dropped with the body, when the caller hangs up
        piece
    }));
    Response::from_parts(parts, body)
}

/// What a `GET` is sent.
fn answer(door: &Door, address: Address, caller: &Caller<'_>) -> Response {
    if matches!(address, Address::Check(_)) {
        return check(door, caller);
    }
    let (format, fallback) = door.trunk.offer(caller.addr, caller.said);
    if let Some(response) = serve_direct(door, &address, caller, Delivery::new(format, fallback)) {
        return response;
    }
    match own(door, address, caller, format) {
        Ok(response) => response,
        Err((address, why)) => shared(door, address, caller, Delivery::new(Format::DEFAULT, why.or(fallback)).private(caller.private)),
    }
}

/// A stream whose bytes are counted as the speaker reads them, so the pages can show how fast
/// each speaker takes its sound.
fn serve_direct(door: &Door, address: &Address, caller: &Caller<'_>, mut delivery: Delivery) -> Option<Response> {
    let choice = match address {
        Address::Branch(key) if door.trunk.direct_has(key) => (key.clone(), None, None, false),
        Address::Chapter(key, number) => (key.clone(), None, Some(Request::Chapter(*number)), false),
        Address::Seek(_, seek) => {
            let (key, a) = door.trunk.direct_choice(caller.addr, caller.said)?;
            (key, Some(a), Some(Request::Seek(*seek)), false)
        }
        Address::Remote(_) => {
            let (key, a) = door.trunk.direct_choice(caller.addr, caller.said)?;
            (key, Some(a), None, true)
        }
        _ => return None,
    };
    let (key, account, seek, resume) = choice;
    let mut slot = if delivery.format != Format::DEFAULT { door.own.clone().try_acquire_owned().ok() } else { None };
    let profile = door.trunk.direct_profile(caller.addr, caller.said, delivery.format);
    let mut encoder = None;
    if delivery.format != Format::DEFAULT {
        if slot.is_none() {
            delivery = Delivery::new(Format::DEFAULT, Some(Fallback::Busy));
        } else if resume {
            // Resumed streams speak 44.1 kHz stereo prompts first, so start their encoder now.
            // Direct title streams spawn their single shape-matched encoder (or pure-Rust WAV) on chunk 0.
            match crate::direct::encoder(delivery.format, profile) {
                Ok(child) => encoder = Some(child),
                Err(_) => {
                    slot = None;
                    delivery = Delivery::new(Format::DEFAULT, Some(Fallback::Failed));
                }
            }
        }
    }
    let format = delivery.format;
    let profile = if format == Format::DEFAULT { (44100, 16) } else { profile };
    let output = crate::direct::Output { format, profile, slot, resume, voice: door.voice.clone(), encoder };
    let target = match door.trunk.direct_target(&key, caller.addr, caller.said, account.as_deref()) {
        Ok(t) => t,
        Err(Error::Cannot(why)) => return Some((head(format), crate::direct::explanation(door.trunk.clone(), caller.addr, why, output)).into_response()),
        Err(e) => return Some(refused(&e)),
    };
    // A speaker that comes back to the title it was playing, on any of its addresses.
    let moving = account.is_none() && door.trunk.direct_moving(&target, caller.addr, caller.said);
    let sent = delivery.sent.clone();
    let mut pull = match door.trunk.direct_pull(&target, (caller.addr, caller.said), &key, (delivery.private(caller.private), profile)) {
        Ok(p) => p,
        Err(e) => return Some(refused(&e)),
    };
    pull.asked(seek, account.is_some(), moving);
    let body = crate::direct::stream(door.trunk.clone(), target, pull, output);
    Some((head(format), counted(body, sent)).into_response())
}

fn counted(body: Body, sent: Arc<AtomicU64>) -> Body {
    Body::from_stream(body.into_data_stream().map(move |piece| {
        if let Ok(bytes) = &piece {
            sent.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        }
        piece
    }))
}

fn head(format: Format) -> [(HeaderName, &'static str); 3] {
    [(CONTENT_TYPE, format.content_type()), (CACHE_CONTROL, "no-store"), (X_CONTENT_TYPE_OPTIONS, "nosniff")]
}

/// Answers `HEAD` at once and starts nothing. The headers must be the ones a GET would send:
/// no length, because the stream never ends. A length of 0 tells a speaker the stream is empty,
/// and it gives up without asking for it.
fn unstarted(format: Format) -> Response {
    let nothing = stream::empty::<Result<bytes::Bytes, Infallible>>();
    (head(format), Body::from_stream(nothing)).into_response()
}

fn refused(error: &Error) -> Response {
    match error {
        Error::NotFound(_) => StatusCode::NOT_FOUND.into_response(),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "the stream could not start").into_response(),
    }
}

/// The stream every speaker plays, from the encoder its address's listeners share.
fn shared(door: &Door, address: Address, caller: &Caller<'_>, delivery: Delivery) -> Response {
    let (head, sent) = (head(Format::DEFAULT), delivery.sent.clone());
    let (who, said) = (caller.addr, caller.said);
    let body = match address {
        Address::Remote(_) => {
            let target = door.trunk.remote_request(who, said).map(|target| target.delivered(delivery));
            crate::remote_stream::remote(target, door.voice.clone())
        }
        Address::Seek(_, seek) => {
            let target = door.trunk.remote_request(who, said).and_then(|target| {
                let socket = door.sockets.get(target.root())?;
                Some((target.delivered(delivery), socket))
            });
            crate::remote_stream::seek(target, seek)
        }
        Address::Branch(key) => {
            let intro = door.trunk.title_intro(&key);
            let from = who.to_string();
            match door.trunk.attach_guest(&key, Guest { from: &from, said, arrival: Arrival::Title, delivery }) {
                Ok(listener) if intro != IntroKind::None => crate::remote_stream::title(listener, intro),
                // The stream ends when the trunk lets the listener go. Dropping the body, as
                // happens when the speaker leaves, drops the listener.
                Ok(listener) => Body::from_stream(stream::unfold(listener, |mut listener| async move {
                    let chunk = listener.next().await?;
                    Some((Ok::<_, Infallible>(chunk), listener))
                })),
                Err(e) => return refused(&e),
            }
        }
        Address::Chapter(..) | Address::Check(_) | Address::Unknown => return StatusCode::NOT_FOUND.into_response(),
    };
    (head, counted(body, sent)).into_response()
}

/// The same sound and the same introductions for a speaker that is sent a format of its own,
/// through an encoder of its own. It hands the address back when the speaker is sent the
/// shared stream after all: it has no format of its own, or, with the reason, too many such
/// speakers are playing or its encoder would not start.
fn own(door: &Door, address: Address, caller: &Caller<'_>, format: Format) -> Result<Response, (Address, Option<Fallback>)> {
    if format == Format::DEFAULT {
        return Err((address, None));
    }
    let Ok(slot) = door.own.clone().try_acquire_owned() else { return Err((address, Some(Fallback::Busy))) };
    let encoder = match door.trunk.encoder(format) {
        Ok(encoder) => encoder,
        Err(e) => {
            tracing::warn!(err = %e, format = format.as_str(), "a speaker's own encoder could not start; it is sent the usual stream");
            return Err((address, Some(Fallback::Failed)));
        }
    };
    let (who, said, decode) = (caller.addr, caller.said, door.trunk.decoder());
    let delivery = Delivery::new(format, None).private(caller.private);
    let sent = delivery.sent.clone();
    let sound = match address {
        Address::Remote(_) => raw::remote(door.trunk.remote_request(who, said).map(|target| target.delivered(delivery)), door.voice.clone(), decode),
        Address::Seek(_, seek) => {
            let target = door.trunk.remote_request(who, said).and_then(|target| {
                let socket = door.sockets.get(target.root())?;
                Some((target.delivered(delivery), socket))
            });
            raw::seek(target, seek, decode)
        }
        Address::Branch(key) => {
            let intro = door.trunk.title_intro(&key);
            let from = who.to_string();
            match door.trunk.attach_guest(&key, Guest { from: &from, said, arrival: Arrival::Title, delivery }) {
                Ok(listener)
                    if intro != IntroKind::None
                        && let Some(tick) = door.trunk.countdown_tick_for(who, said, format) =>
                {
                    raw::paced_title(listener, intro, decode, tick)
                }
                Ok(listener) => raw::title(listener, intro, decode),
                Err(e) => return Ok(refused(&e)),
            }
        }
        Address::Chapter(..) | Address::Check(_) | Address::Unknown => return Err((address, None)),
    };
    Ok((head(format), counted(transcode::body(encoder, sound, slot), sent)).into_response())
}

/// The sound check: each fetch plays the next format this speaker has yet to be heard on.
fn check(door: &Door, caller: &Caller<'_>) -> Response {
    if caller.head {
        return unstarted(door.trunk.check_peek(caller.addr, caller.said));
    }
    let busy = || (StatusCode::SERVICE_UNAVAILABLE, "the sound check could not start").into_response();
    let Ok(slot) = door.own.clone().try_acquire_owned() else { return busy() };
    let turn = door.trunk.check_arrives(caller.addr, caller.said);
    let format = turn.format;
    match door.trunk.encoder(format) {
        Ok(encoder) => (head(format), transcode::body(encoder, soundcheck::sound(turn, door.voice.clone(), door.trunk.decoder()), slot)).into_response(),
        Err(_) => busy(),
    }
}

#[cfg(test)]
mod tests {
    use super::chapter;

    #[test]
    fn a_chapter_address_is_written_one_way() {
        assert_eq!((chapter("chapter-1.mp3"), chapter("chapter-21.mp3")), (Some(1), Some(21)));
        for wrong in [
            "chapter-0.mp3",
            "chapter-01.mp3",
            "chapter-.mp3",
            "chapter-1",
            "chapter--1.mp3",
            "chapter-1.flac",
            "chapter-+1.mp3",
            "1.mp3",
            "chapter-99999999999.mp3",
        ] {
            assert_eq!(chapter(wrong), None, "{wrong}");
        }
    }
}
