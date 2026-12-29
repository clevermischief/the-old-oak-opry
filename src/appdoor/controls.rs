//! Commands to what is playing: the playback-sessions profile's `rate` and `transport`
//! features (`contracts/playback-sessions/README.md`). A connected app a parent allows plays,
//! pauses, skips, moves a chapter or song, or sets the speed of a session it can see. Each is
//! sent as the phone's own controls send it, and answered once the player has taken it.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Extension, Json, Router};
use serde_json::{Value, json};

use super::{INVALID, NOT_GRANTED, Refusal};
use crate::browser::{Controls, Offered, Rated};
use crate::trunk::apps::{Command, Driver, Grant, Refused};
use crate::trunk::{Error, Trunk};

/// The speeds Opry plays a title read straight from a library server at, as the phone offers them.
const DIRECT: (f64, f64) = (0.5, 2.0);
/// The skips every player takes: the book sheet's own buttons.
const SKIPS: [i32; 2] = [-30, 30];

const NOT_OFFERED: Refusal = Refusal { status: StatusCode::CONFLICT, error: "not_offered", message: "This session does not take that command now." };
const UNSUPPORTED: Refusal = Refusal { status: StatusCode::UNPROCESSABLE_ENTITY, error: "rate_unsupported", message: "The player does not offer that speed." };
const SKIP_UNSUPPORTED: Refusal =
    Refusal { status: StatusCode::UNPROCESSABLE_ENTITY, error: "skip_unsupported", message: "Skips are 30 seconds forward or back." };

pub(super) fn routes() -> Router<Trunk> {
    Router::new().route("/sessions/{id}/{control}", post(command))
}

/// What a control asks, once its body is read.
enum Wanted {
    Rate(f64),
    Media(Command),
}

fn wanted(control: &str, body: &Value) -> Result<Wanted, Refusal> {
    let fields = body.as_object().ok_or(INVALID)?;
    let only = |name: &str| fields.len() == 1 && fields.contains_key(name);
    Ok(match control {
        "rate" if only("rate") => Wanted::Rate(body["rate"].as_f64().filter(|rate| rate.is_finite() && *rate > 0.0).ok_or(INVALID)?),
        "skip" if only("seconds") => {
            let seconds = body["seconds"].as_i64().and_then(|n| i32::try_from(n).ok()).ok_or(INVALID)?;
            if !SKIPS.contains(&seconds) {
                return Err(SKIP_UNSUPPORTED);
            }
            Wanted::Media(Command::Skip(seconds))
        }
        "play" | "pause" | "previous" | "next" if fields.is_empty() => Wanted::Media(match control {
            "play" => Command::Play,
            "pause" => Command::Pause,
            "previous" => Command::Previous,
            _ => Command::Next,
        }),
        "rate" | "skip" | "play" | "pause" | "previous" | "next" => return Err(INVALID),
        _ => return Err(Refused::NotFound.into()),
    })
}

async fn command(
    State(trunk): State<Trunk>,
    Extension(grant): Extension<Grant>,
    Extension(controls): Extension<Controls>,
    Path((id, control)): Path<(String, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, Refusal> {
    if !grant.controls {
        return Err(NOT_GRANTED);
    }
    let Ok(Json(body)) = body else { return Err(INVALID) };
    let wanted = wanted(&control, &body)?;
    let playing = trunk.catalog_sessions(&grant).into_iter().find(|playing| playing.id == id).ok_or(Refused::NotFound)?;
    let driver = playing.driver.filter(|driver| driver.offered().contains(&control.as_str())).ok_or(NOT_OFFERED)?;
    let answer = match wanted {
        Wanted::Rate(rate) => set_rate(&trunk, &controls, driver, rate).await?,
        Wanted::Media(command) => {
            match driver {
                Driver::Direct { id, music } => trunk.direct_sessions().command(&id, music, command).map_err(refusal)?,
                Driver::Browser { lane, token, .. } => controls.command(&lane, token, command).await.map_err(refusal)?,
            }
            json!({ "done": true })
        }
    };
    tracing::info!(app = %grant.app, control = %control, "a connected app sent a session a command");
    Ok(Json(answer))
}

async fn set_rate(trunk: &Trunk, controls: &Controls, driver: Driver, rate: f64) -> Result<Value, Refusal> {
    match driver {
        Driver::Direct { id, .. } => {
            if !(DIRECT.0..=DIRECT.1).contains(&rate) {
                return Err(UNSUPPORTED);
            }
            trunk.direct_sessions().set_speed(&id, rate).map_err(refusal)?;
            Ok(json!({ "rate": rate, "range": { "min": DIRECT.0, "max": DIRECT.1 } }))
        }
        Driver::Browser { lane, token, .. } => match controls.rate(&lane, token, percent(rate).ok_or(UNSUPPORTED)?).await.map_err(refusal)? {
            Rated::Outside => Err(UNSUPPORTED),
            Rated::Set { percent, offered } => Ok(confirmed(percent, &offered)),
        },
    }
}

/// A speed in whole percent, as a player in the browser takes it.
fn percent(rate: f64) -> Option<u16> {
    let n = (rate * 100.0).round();
    ((n / 100.0 - rate).abs() < 1e-9 && (10.0..=1000.0).contains(&n)).then_some(n as u16)
}

fn confirmed(percent: u16, offered: &Offered) -> Value {
    let rate = |n: u16| f64::from(n) / 100.0;
    let mut answer = json!({ "rate": rate(percent) });
    match offered {
        Offered::Range { min, max, step } => answer["range"] = json!({ "min": rate(*min), "max": rate(*max), "step": rate(*step) }),
        Offered::Choices(all) => answer["rates"] = json!(all.iter().map(|n| rate(*n)).collect::<Vec<_>>()),
        Offered::Unsaid => {}
    }
    answer
}

fn refusal(error: Error) -> Refusal {
    match error {
        Error::NotFound(_) => Refused::NotFound.into(),
        _ => Refused::Unavailable.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_speed_for_the_browser_is_whole_percent() {
        assert_eq!(percent(1.25), Some(125));
        assert_eq!(percent(0.6), Some(60));
        assert_eq!(percent(1.255), None, "the player takes whole percent");
        assert_eq!(percent(20.0), None);
    }

    #[test]
    fn the_answer_says_what_the_player_offers() {
        assert_eq!(confirmed(125, &Offered::Range { min: 60, max: 300, step: 5 }), json!({"rate": 1.25, "range": {"min": 0.6, "max": 3.0, "step": 0.05}}));
        assert_eq!(confirmed(150, &Offered::Choices(vec![100, 150])), json!({"rate": 1.5, "rates": [1.0, 1.5]}));
        assert_eq!(confirmed(100, &Offered::Unsaid), json!({"rate": 1.0}));
    }

    #[test]
    fn each_control_takes_its_own_body_and_nothing_more() {
        let read = |control: &str, body: Value| wanted(control, &body).map_err(|refusal| refusal.error);
        assert!(matches!(read("pause", json!({})), Ok(Wanted::Media(Command::Pause))));
        assert!(matches!(read("next", json!({})), Ok(Wanted::Media(Command::Next))));
        assert!(matches!(read("skip", json!({"seconds": -30})), Ok(Wanted::Media(Command::Skip(-30)))));
        assert!(matches!(read("rate", json!({"rate": 1.5})), Ok(Wanted::Rate(_))));
        assert_eq!(read("skip", json!({"seconds": 45})).err(), Some("skip_unsupported"));
        for (control, body) in [("play", json!({"now": true})), ("skip", json!({})), ("skip", json!({"seconds": 1.5})), ("rate", json!({"rate": 0}))] {
            assert_eq!(read(control, body.clone()).err(), Some("invalid"), "{control} {body}");
        }
        assert_eq!(read("eject", json!({})).err(), Some("not_found"));
        assert_eq!(read("pause", json!([])).err(), Some("invalid"));
    }
}
