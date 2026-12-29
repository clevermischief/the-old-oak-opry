//! The commands that manage roots and branches through the private door.

use axum::http::Method;
use serde_json::json;

use super::client::{Api, keys, segment};
use super::{Env, Failure, say, tone};
use crate::store::Kind;
use crate::trunk::{BranchView, Command, Hint, Needs, RootState, RootView, Snapshot};

/// Prints every root, its state and its branches.
pub(super) async fn status(env: Env<'_>) -> Result<(), Failure> {
    let snapshot: Snapshot = Api::new(env)?.ask(Method::GET, "/v1/roots", None).await?;
    if snapshot.roots.is_empty() {
        say("No roots yet. Add one: opry root add tone \"Test tone\"");
    }
    for root in &snapshot.roots {
        print_root(root);
    }
    Ok(())
}

fn print_root(root: &RootView) {
    let mut line = format!("{}  ({}, {})  {}", root.id, root.name, root.kind.as_str(), root_words(root));
    if !root.title.is_empty() {
        line.push_str(&format!("  {:?}", format!("{} {}", root.title, root.artist).trim()));
    }
    say(&line);
    for branch in &root.branches {
        let who = if branch.listener { "a speaker is listening" } else { "nobody listening" };
        let word = branch.report.as_ref().map_or_else(String::new, |report| {
            let on = if report.speaker.is_empty() { String::new() } else { format!(" on {}", report.speaker) };
            format!("; hint: {}{on}", hint_word(report.state))
        });
        say(&format!("  {}  {:?}  {who}{word}\n      {}", branch.id, branch.label, branch.address));
    }
}

fn root_words(root: &RootView) -> &'static str {
    match (root.enabled, root.needs, root.state) {
        (false, _, _) => "off",
        (_, Some(Needs::NotRunning), _) => "needs you: it is not running",
        (_, Some(Needs::NothingToPlay), _) => "needs you: nothing is ready to play",
        (_, _, RootState::Playing) => "playing",
        (_, _, RootState::Paused) => "paused",
        (_, _, RootState::Nothing) => "nothing to play",
        (_, _, RootState::Unknown) => "unknown",
    }
}

fn hint_word(hint: Hint) -> &'static str {
    match hint {
        Hint::Playing => "playing",
        Hint::Paused => "paused",
        Hint::Gone => "gone",
    }
}

/// Shows both keys again. Nothing in the bridge is shown only once.
pub(super) fn key(env: Env<'_>) -> Result<(), Failure> {
    let keys = keys(env)?;
    say(&format!("private door:         {}\nadd-on port (roots):  {}", keys.api, keys.roots));
    Ok(())
}

pub(super) async fn root(env: Env<'_>, args: &[&str]) -> Result<(), Failure> {
    match args {
        ["run", "tone", id, flags @ ..] => tone::run(env, id, flags).await,
        ["add", kind, name @ ..] if !name.is_empty() => {
            let kind = Kind::parse(kind).ok_or_else(|| "a root's kind is receiver, browser or tone".to_owned())?;
            let body = json!({ "name": name.join(" "), "kind": kind });
            let made: RootView = Api::new(env)?.ask(Method::POST, "/v1/roots", Some(body)).await?;
            say(&format!("Added root {} ({}).", made.id, made.kind.as_str()));
            Ok(())
        }
        ["rm", id] => Ok(Api::new(env)?.tell(Method::DELETE, &root_path(id), None).await?),
        [switch @ ("on" | "off"), id] => {
            let body = json!({ "enabled": *switch == "on" });
            Ok(Api::new(env)?.tell(Method::PATCH, &root_path(id), Some(body)).await?)
        }
        ["rename", id, name @ ..] if !name.is_empty() => {
            let body = json!({ "name": name.join(" ") });
            Ok(Api::new(env)?.tell(Method::PATCH, &root_path(id), Some(body)).await?)
        }
        [button, id] => {
            let cmd = Command::parse(button).ok_or(Failure::Usage)?;
            let path = format!("{}/command", root_path(id));
            Ok(Api::new(env)?.tell(Method::POST, &path, Some(json!({ "cmd": cmd }))).await?)
        }
        _ => Err(Failure::Usage),
    }
}

pub(super) async fn branch(env: Env<'_>, args: &[&str]) -> Result<(), Failure> {
    match args {
        ["add", root_id, label @ ..] => {
            let path = format!("{}/branches", root_path(root_id));
            let made: BranchView = Api::new(env)?.ask(Method::POST, &path, Some(json!({ "label": label.join(" ") }))).await?;
            say(&format!("Added branch {}.\n{}", made.id, made.address));
            Ok(())
        }
        ["rm", id] => Ok(Api::new(env)?.tell(Method::DELETE, &format!("/v1/branches/{}", segment(id)), None).await?),
        ["listening", id, hint, speaker @ ..] => {
            let hint = Hint::parse(hint).ok_or_else(|| "a hint is playing, paused or gone".to_owned())?;
            let path = format!("/v1/branches/{}/listening", segment(id));
            let body = json!({ "state": hint, "speaker": speaker.join(" ") });
            Ok(Api::new(env)?.tell(Method::PUT, &path, Some(body)).await?)
        }
        _ => Err(Failure::Usage),
    }
}

fn root_path(id: &str) -> String {
    format!("/v1/roots/{}", segment(id))
}
