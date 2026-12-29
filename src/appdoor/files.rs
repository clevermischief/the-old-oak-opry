//! The catalog door's calls for copying a title's files, the `files` feature
//! of the media-catalog contract (`contracts/media-catalog/files.md`). Opry lists a title's
//! original files and passes each on unchanged, whole or one range of it; anything more is
//! the caller's work. A listing or a read opens no listening session, moves no bookmark and is
//! not a visit.

use axum::extract::{Path, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, RANGE, RETRY_AFTER, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::json;

use super::{NOT_GRANTED, Refusal, asked};
use crate::direct::files::{self, Range, Timeline};
use crate::trunk::Trunk;
use crate::trunk::apps::{Grant, Refused};
use crate::trunk::downloads::DownloadState;

/// What a source that is not copied answers.
const NOT_COPIED: &str = "This source's audio may not be copied.";

pub(super) fn routes() -> Router<Trunk> {
    Router::new().route("/items/{id}/files", get(list)).route("/items/{id}/files/{file}", get(read))
}

impl From<files::Refusal> for Refusal {
    fn from(refused: files::Refusal) -> Self {
        match refused {
            files::Refusal::Unavailable(message) => Self { status: StatusCode::CONFLICT, error: "files_unavailable", message },
            files::Refusal::Away => Refused::Unavailable.into(),
            files::Refusal::NotFound => Refused::NotFound.into(),
            files::Refusal::Range(_) => {
                Self { status: StatusCode::RANGE_NOT_SATISFIABLE, error: "range_not_satisfiable", message: "The file has no such range." }
            }
        }
    }
}

enum SourceFiles {
    Server(Box<Timeline>),
    Purchased(std::sync::Arc<crate::purchases::Purchase>),
}

impl SourceFiles {
    /// A server's list can be older than its files. A purchase was measured when it was acquired.
    async fn measure(&mut self, trunk: &Trunk) {
        if let Self::Server(timeline) = self {
            trunk.direct_sessions().copies.measure(timeline).await;
        }
    }

    fn timeline(&self) -> &Timeline {
        match self {
            Self::Server(t) => t,
            Self::Purchased(p) => &p.timeline,
        }
    }
}

/// A title whose files Opry is still getting: where it stands, and when to ask again.
fn waiting(trunk: &Trunk, grant: &Grant, id: String) -> Response {
    let standing = trunk.direct_sessions().purchased.standing(&(grant.app.clone(), id));
    let message = if standing.received_bytes.is_some() {
        "Opry is downloading this file now. Ask again shortly."
    } else {
        "Opry fetches one file at a time and this one is waiting its turn. Ask again shortly."
    };
    let refusal = Refusal::from(files::Refusal::Unavailable(message));
    let mut body = json!(standing);
    (body["error"], body["message"]) = (json!(refusal.error), json!(refusal.message));
    (refusal.status, [(RETRY_AFTER, "3")], Json(body)).into_response()
}

/// A title's files, as the named listener's account reads them. This is where each kind of
/// source gives its timeline; a source with none is not copied.
async fn timeline(trunk: &Trunk, grant: &Grant, id: &str, listener: Option<&str>) -> Result<Option<SourceFiles>, Refusal> {
    if !grant.files {
        return Err(NOT_GRANTED);
    }
    let detail = trunk.catalog_item(grant, id)?;
    if listener.is_some_and(|wanted| !detail.item.listeners.iter().any(|l| l.id == wanted)) {
        return Err(Refused::Listener.into());
    }
    if detail.ask_library {
        return Ok(Some(SourceFiles::Server(Box::new(files::library_timeline(trunk, id, listener).await?))));
    }
    if !detail.item.files {
        return Err(files::Refusal::Unavailable(NOT_COPIED).into());
    }
    let chapters: Vec<_> = detail.parts.into_iter().map(|p| p.title).collect();
    let holds = &trunk.direct_sessions().purchased;
    let key = (grant.app.clone(), id.to_owned());
    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(book) = holds.read(trunk, key.clone(), chapters.clone())? {
            return Ok(Some(SourceFiles::Purchased(book)));
        }
        if tokio::time::Instant::now() >= until {
            return Ok(None);
        }
        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
    }
}

async fn list(State(trunk): State<Trunk>, Extension(grant): Extension<Grant>, Path(id): Path<String>, uri: Uri) -> Result<Response, Refusal> {
    let Some(mut source) = timeline(&trunk, &grant, &id, asked(&uri, "listener")).await? else {
        return Ok(waiting(&trunk, &grant, id));
    };
    source.measure(&trunk).await;
    let timeline = source.timeline();
    tracing::info!(app = %grant.app, item = %id, files = timeline.files.len(), "a connected app read a title's files");
    Ok(Json(timeline.view()).into_response())
}

async fn read(
    State(trunk): State<Trunk>,
    Extension(grant): Extension<Grant>,
    Path((id, file)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, Refusal> {
    let Some(mut source) = timeline(&trunk, &grant, &id, asked(&uri, "listener")).await? else {
        return Ok(waiting(&trunk, &grant, id));
    };
    source.measure(&trunk).await;
    let timeline = source.timeline();
    let index = timeline.file(&file).ok_or(Refused::NotFound)?;
    // A range header Opry cannot read is a range it cannot meet.
    let range = headers.get(RANGE).map(|value| value.to_str().ok().and_then(Range::read).ok_or(files::Refusal::Range(timeline.files[index].size))).transpose();
    let sent = match range {
        Ok(range) => trunk.direct_sessions().copies.read(&grant.app, timeline, index, range).await,
        Err(refused) => Err(refused),
    };
    let sent = match sent {
        Ok(sent) => sent,
        Err(files::Refusal::Range(size)) => {
            let mut refused = Refusal::from(files::Refusal::Range(size)).into_response();
            refused.headers_mut().insert(CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{size}")).map_err(|_| Refusal::from(Refused::Unavailable))?);
            return Ok(refused);
        }
        Err(refused) => return Err(refused.into()),
    };
    tracing::info!(app = %grant.app, item = %id, file = index + 1, part = sent.range.is_some(), "a connected app copied a file");
    let (status, length) = match sent.range {
        Some((from, to)) => (StatusCode::PARTIAL_CONTENT, to - from + 1),
        None => (StatusCode::OK, sent.size),
    };
    let body = match source {
        SourceFiles::Server(_) => {
            // Each range of a file is a read of its own. The one that begins a file is the copy to note.
            if sent.range.is_none_or(|(from, _)| from == 0) {
                trunk.note_download(&grant.app, &id, DownloadState::Done);
            }
            sent.body
        }
        SourceFiles::Purchased(book) => {
            trunk.direct_sessions().purchased.body((trunk.clone(), (grant.app.clone(), id)), sent.range.unwrap_or((0, sent.size - 1)), book, sent.body)?
        }
    };
    let mut response = (status, body).into_response();
    let out = response.headers_mut();
    if let Ok(kind) = HeaderValue::from_str(&sent.content_type) {
        out.insert(CONTENT_TYPE, kind);
    }
    out.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    out.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    out.insert(CONTENT_LENGTH, HeaderValue::from(length));
    if let Ok(etag) = HeaderValue::from_str(&sent.etag) {
        out.insert(ETAG, etag);
    }
    if let Some((from, to)) = sent.range
        && let Ok(span) = HeaderValue::from_str(&format!("bytes {from}-{to}/{}", sent.size))
    {
        out.insert(CONTENT_RANGE, span);
    }
    Ok(response)
}
