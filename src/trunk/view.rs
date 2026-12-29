//! The live state, as the private door gives it.

use serde::{Deserialize, Serialize};

use super::{Branch, Command, ControllerView, Hint, Inner, Root, RootState, State, Trunk};
use crate::lock;
use crate::stamp::Stamp;
use crate::store::{Kind, SpeakerPick};

/// What a root needs from a parent, if anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Needs {
    /// The add-on is not connected.
    NotRunning,
    /// The add-on is there but has nothing ready.
    NothingToPlay,
}

/// The whole live state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub roots: Vec<RootView>,
    /// The speaker controllers a parent added. Never their keys.
    #[serde(default)]
    pub controllers: Vec<ControllerView>,
}

/// One root with its live state. Title and artist are live only: they are never saved and
/// never logged.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RootView {
    pub id: String,
    pub name: String,
    /// One of the browser's lanes after the first. The pages show the browser once.
    #[serde(default)]
    pub further_lane: bool,
    pub kind: Kind,
    pub enabled: bool,
    pub connected: bool,
    pub can: Vec<Command>,
    pub state: RootState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Needs>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    pub branches: Vec<BranchView>,
}

/// One stream address. `address` carries the key, so it goes only through the private door.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BranchView {
    pub id: String,
    pub root_id: String,
    pub label: String,
    pub address: String,
    /// This address plays the root directly, including when a website is open in the browser.
    #[serde(default)]
    pub direct: bool,
    pub listener: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener_since: Option<Stamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<ReportView>,
    /// The speaker a parent picked to play this address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<SpeakerPick>,
}

/// A controller's latest hint about a branch's speaker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReportView {
    pub state: Hint,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub speaker: String,
    pub at: Stamp,
}

impl Trunk {
    /// Returns the live state.
    pub fn snapshot(&self) -> Snapshot {
        let roots = {
            let st = lock(&self.inner.state);
            let mut roots: Vec<&Root> = st.roots.values().collect();
            roots.sort_by(|a, b| (a.def.created_at, &a.def.id).cmp(&(b.def.created_at, &b.def.id)));
            roots.into_iter().map(|r| self.inner.root_view(&st, r)).collect()
        };
        Snapshot { roots, controllers: self.controllers() }
    }
}

impl Inner {
    pub(super) fn root_view(&self, st: &State, root: &Root) -> RootView {
        let needs = match (&root.link, root.state) {
            _ if !root.def.enabled => None,
            (None, _) => Some(Needs::NotRunning),
            (Some(_), RootState::Nothing) => Some(Needs::NothingToPlay),
            _ => None,
        };
        let can = root.link.as_ref().map_or_else(Vec::new, |link| Command::ALL.into_iter().filter(|c| link.can.contains(c)).collect());
        let mut branches: Vec<&Branch> = st.branches.values().filter(|b| b.def.root_id == root.def.id || b.root_id() == root.def.id).collect();
        branches.sort_by(|a, b| (a.def.created_at, &a.def.id).cmp(&(b.def.created_at, &b.def.id)));
        RootView {
            id: root.def.id.clone(),
            name: root.def.name.clone(),
            further_lane: root.def.kind == crate::store::Kind::Browser && crate::browser::further_lane(&root.def.id),
            kind: root.def.kind,
            enabled: root.def.enabled,
            connected: root.link.is_some(),
            can,
            state: root.state,
            needs,
            title: root.title.clone(),
            artist: root.artist.clone(),
            branches: branches.into_iter().map(|b| self.branch_view(b)).collect(),
        }
    }

    pub(super) fn branch_view(&self, branch: &Branch) -> BranchView {
        let since = branch.session.as_ref().and_then(session_since);
        BranchView {
            id: branch.def.id.clone(),
            root_id: branch.def.root_id.clone(),
            label: branch.def.label.clone(),
            address: format!("{}/s/{}", self.public_url, branch.def.key.reveal()),
            direct: branch.def.book.is_none(),
            listener: since.is_some(),
            listener_since: since,
            report: branch.report.as_ref().map(|r| ReportView { state: r.hint, speaker: r.speaker.clone(), at: r.wall }),
            speaker: branch.def.speaker.clone(),
        }
    }
}

fn session_since(session: &super::session::Session) -> Option<Stamp> {
    session.listener_since()
}
