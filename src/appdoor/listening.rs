//! The catalog door's listening reports, the proposed `listening-reports` profile
//! (`contracts/listening-reports/README.md`): a connected app a parent allows says what was
//! heard of a title, and Opry writes it at the title's own server. Each report id is written
//! once; a repeat answers 200 and does nothing.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use super::{INVALID, NOT_GRANTED, Refusal};
use crate::direct::{Report, Taken};
use crate::stamp::Stamp;
use crate::trunk::Trunk;
use crate::trunk::apps::{Grant, Refused};

/// How far past a title's end a position may be, for a length the server rounded.
const SLACK: f64 = 5.0;

pub(super) fn routes() -> Router<Trunk> {
    Router::new().route("/items/{id}/listening", post(report))
}

#[derive(Deserialize)]
struct Wire {
    id: String,
    #[serde(default)]
    listener: Option<String>,
    started_at: String,
    ended_at: String,
    from_seconds: f64,
    to_seconds: f64,
    heard_seconds: f64,
    #[serde(default)]
    finished_parts: Vec<usize>,
    #[serde(default)]
    finished: bool,
    #[serde(default)]
    inferred: bool,
}

/// A time in UTC, `YYYY-MM-DDTHH:MM:SSZ`; a fraction of a second is let go.
fn moment(text: &str) -> Option<Stamp> {
    let whole = match text.split_once('.') {
        Some((head, tail)) if tail.ends_with('Z') && tail[..tail.len() - 1].bytes().all(|b| b.is_ascii_digit()) => format!("{head}Z"),
        _ => text.to_owned(),
    };
    Stamp::parse(&whole)
}

impl Wire {
    /// The report, if its times are in order and its positions on the title (`length`, when known).
    fn checked(self, length: Option<f64>) -> Option<Report> {
        let safe = !self.id.is_empty() && self.id.len() <= 128 && self.id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b));
        let (started, ended) = (moment(&self.started_at)?, moment(&self.ended_at)?);
        let numbers = [self.from_seconds, self.to_seconds, self.heard_seconds];
        let sane = numbers.iter().all(|n| n.is_finite() && *n >= 0.0) && self.from_seconds <= self.to_seconds;
        let inside = length.is_none_or(|length| self.to_seconds <= length + SLACK);
        let parts = self.finished_parts.iter().all(|n| (1..=100_000).contains(n)) && self.finished_parts.len() <= 1000;
        // Heard at normal speed it cannot be much longer than the time it took.
        let heard = self.heard_seconds <= (ended.0 - started.0) as f64 * 2.0 + SLACK;
        (safe && started <= ended && sane && inside && parts && heard).then_some(Report {
            id: self.id,
            started,
            ended,
            from: self.from_seconds,
            to: self.to_seconds,
            heard: self.heard_seconds,
            finished_parts: self.finished_parts,
            finished: self.finished,
            inferred: self.inferred,
        })
    }
}

async fn report(
    State(trunk): State<Trunk>,
    Extension(grant): Extension<Grant>,
    Path(id): Path<String>,
    body: Result<Json<Wire>, JsonRejection>,
) -> Result<Response, Refusal> {
    if !grant.listening {
        return Err(NOT_GRANTED);
    }
    let detail = trunk.catalog_item(&grant, &id)?;
    let Ok(Json(wire)) = body else { return Err(INVALID) };
    let listeners = &detail.item.listeners;
    // A title nobody's account holds has nowhere to be recorded.
    let account = match wire.listener.as_deref() {
        Some(wanted) => listeners.iter().find(|l| l.id == wanted).ok_or(Refused::Listener)?.id.clone(),
        None if listeners.is_empty() => return Err(Refused::Listener.into()),
        None => return Err(INVALID),
    };
    let length = detail.item.duration_seconds.map(f64::from);
    let report = wire.checked(length).ok_or(INVALID)?;
    let taken = trunk.direct_sessions().reports.take(&trunk, (&grant.app, &id, &account), report).map_err(|()| Refusal::from(Refused::Unavailable))?;
    let status = match taken {
        Taken::Queued => StatusCode::ACCEPTED,
        Taken::Again => StatusCode::OK,
    };
    Ok((status, Json(json!({ "accepted": true }))).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(started: &str, ended: &str, from: f64, to: f64, heard: f64) -> Wire {
        let body =
            json!({"id": "rep-1", "listener": "l", "started_at": started, "ended_at": ended, "from_seconds": from, "to_seconds": to, "heard_seconds": heard});
        serde_json::from_value(body).unwrap()
    }

    #[test]
    fn a_report_s_times_are_in_order_and_its_positions_on_the_title() {
        let (a, b) = ("2026-12-05T18:02:11Z", "2026-12-05T18:31:40Z");
        assert!(wire(a, b, 11.6, 1781.1, 1769.5).checked(Some(5411.6)).is_some());
        assert!(wire("2026-12-05T18:02:11.250Z", b, 0.0, 10.0, 10.0).checked(None).is_some(), "a fraction of a second");
        assert!(wire(b, a, 0.0, 10.0, 10.0).checked(None).is_none(), "times out of order");
        assert!(wire(a, b, 20.0, 10.0, 10.0).checked(None).is_none(), "positions out of order");
        assert!(wire(a, b, 0.0, 6000.0, 10.0).checked(Some(5411.6)).is_none(), "past the end");
        assert!(wire(a, b, 0.0, 10.0, 99_999.0).checked(None).is_none(), "heard for longer than it took");
        assert!(wire("yesterday", b, 0.0, 10.0, 10.0).checked(None).is_none());
    }
}
