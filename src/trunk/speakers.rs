//! Speaker controllers: the programs a parent added that can start speakers, and the
//! speaker a parent picked for each address. The trunk only keeps them. The calls to a
//! controller are made by the doors, outside the trunk's lock.

use axum::http::Uri;
use serde::{Deserialize, Serialize};

use super::admin::no_branch;
use super::{BranchView, Error, Trunk};
use crate::lock;
use crate::secret::Key;
use crate::store::{Controller, SpeakerPick};

const MAX_NAME: usize = 80;
const MAX_BASE: usize = 200;
const MAX_KEY: usize = 512;
const MAX_SPEAKER_ID: usize = 200;
const MAX_CONTROLLERS: usize = 8;

/// A controller as the pages see it. Never its key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerView {
    pub id: String,
    pub name: String,
    pub base: String,
}

/// What a door needs to ask a controller about one address's speaker.
#[derive(Clone, Debug)]
pub struct Contact {
    pub base: String,
    pub key: Key,
    pub speaker: SpeakerPick,
    /// The whole stream address the speaker is to play. It carries the branch's key.
    pub address: String,
}

impl From<&Controller> for ControllerView {
    fn from(c: &Controller) -> Self {
        Self { id: c.id.clone(), name: c.name.clone(), base: c.base.clone() }
    }
}

impl Trunk {
    /// The controllers a parent added, oldest first.
    pub fn controllers(&self) -> Vec<ControllerView> {
        let st = lock(&self.inner.state);
        let mut all: Vec<&Controller> = st.controllers.values().collect();
        all.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        all.into_iter().map(ControllerView::from).collect()
    }

    /// Adds a controller. The door checks that it answers before calling this.
    pub fn add_controller(&self, name: &str, base: &str, key: &str) -> Result<ControllerView, Error> {
        let (name, base, key) = checked_controller(name, base, key)?;
        let id = format!("c{:08x}", getrandom::u32().map_err(|e| Error::Internal(e.to_string()))?);
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        if st.controllers.len() >= MAX_CONTROLLERS {
            return Err(Error::Invalid(format!("Opry takes at most {MAX_CONTROLLERS} speaker controllers")));
        }
        let def = Controller { id: id.clone(), name, base, key: Key::from_value(key), created_at: inner.clock.wall() };
        let view = ControllerView::from(&def);
        st.controllers.insert(id.clone(), def);
        if let Err(e) = inner.save(&st) {
            st.controllers.remove(&id);
            return Err(e);
        }
        tracing::info!(controller = %id, "speaker controller added");
        inner.notify();
        Ok(view)
    }

    /// Removes a controller and every speaker picked from it.
    pub fn remove_controller(&self, id: &str) -> Result<(), Error> {
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let def = st.controllers.remove(id).ok_or_else(|| no_controller(id))?;
        let mut cleared = Vec::new();
        for branch in st.branches.values_mut() {
            if branch.def.speaker.as_ref().is_some_and(|pick| pick.controller == id) {
                cleared.push((branch.def.id.clone(), branch.def.speaker.take()));
            }
        }
        if let Err(e) = inner.save(&st) {
            st.controllers.insert(id.to_owned(), def);
            for (branch_id, pick) in cleared {
                if let Some(branch) = st.branches.get_mut(&branch_id) {
                    branch.def.speaker = pick;
                }
            }
            return Err(e);
        }
        tracing::info!(controller = id, addresses = cleared.len(), "speaker controller removed");
        inner.notify();
        Ok(())
    }

    /// Where a controller answers, and the key it gave Opry.
    pub fn controller_contact(&self, id: &str) -> Result<(String, Key), Error> {
        let st = lock(&self.inner.state);
        let def = st.controllers.get(id).ok_or_else(|| no_controller(id))?;
        Ok((def.base.clone(), def.key.clone()))
    }

    /// Sets or clears the speaker that plays a branch.
    pub fn pick_speaker(&self, branch_id: &str, pick: Option<SpeakerPick>) -> Result<BranchView, Error> {
        let pick = pick.map(checked_pick).transpose()?;
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        if let Some(pick) = &pick
            && !st.controllers.contains_key(&pick.controller)
        {
            return Err(no_controller(&pick.controller));
        }
        let branch = st.branches.get_mut(branch_id).ok_or_else(|| no_branch(branch_id))?;
        let old = std::mem::replace(&mut branch.def.speaker, pick);
        if let Err(e) = inner.save(&st) {
            if let Some(branch) = st.branches.get_mut(branch_id) {
                branch.def.speaker = old;
            }
            return Err(e);
        }
        tracing::info!(branch = branch_id, "speaker picked for an address");
        inner.notify();
        st.branches.get(branch_id).map(|b| inner.branch_view(b)).ok_or_else(|| no_branch(branch_id))
    }

    /// What a door needs to start or stop the speaker picked for a branch.
    pub fn branch_contact(&self, branch_id: &str) -> Result<Contact, Error> {
        let inner = &self.inner;
        if inner.public_url.is_empty() {
            return Err(Error::Cannot("Opry's own address is not set (OPRY_PUBLIC_URL), so a speaker could not reach it".to_owned()));
        }
        let st = lock(&inner.state);
        let branch = st.branches.get(branch_id).ok_or_else(|| no_branch(branch_id))?;
        let speaker = branch.def.speaker.clone().ok_or_else(|| Error::Cannot("no speaker is picked for this address".to_owned()))?;
        let def = st.controllers.get(&speaker.controller).ok_or_else(|| no_controller(&speaker.controller))?;
        Ok(Contact { base: def.base.clone(), key: def.key.clone(), speaker, address: inner.branch_view(branch).address })
    }

    /// Reports whether a stream address is one of this Opry's working addresses, in any of
    /// its forms. Opry stops a speaker only while it plays one of these.
    pub fn owns_address(&self, address: &str) -> bool {
        let public = &self.inner.public_url;
        let Some(rest) = address.strip_prefix(public.as_str()).and_then(|r| r.strip_prefix("/s/")).filter(|_| !public.is_empty()) else {
            return false;
        };
        let key = rest.split(['/', '?', '#']).next().unwrap_or_default();
        self.has_key(key)
    }
}

/// Checks what a parent typed to add a controller: its name, its address and its key.
pub fn checked_controller(name: &str, base: &str, key: &str) -> Result<(String, String, String), Error> {
    Ok((checked(name, MAX_NAME, "a controller needs a name")?, checked_base(base)?, checked(key, MAX_KEY, "a controller needs the key it gave Opry")?))
}

/// Checks where a controller answers: a plain `http://` address on the home network. An
/// address typed without its scheme gets `http://`.
///
/// Opry speaks plain HTTP to a home controller and rejects metadata, unspecified,
/// multicast or Opry-internal loopback targets.
pub fn checked_base(base: &str) -> Result<String, Error> {
    let base = base.trim();
    let base = if base.contains("://") { base.to_owned() } else { format!("http://{base}") };
    let base = base.trim_end_matches('/');
    let bad = || Error::Invalid("a controller's address looks like http://192.168.1.10:8080/api, without a query".to_owned());
    if base.len() > MAX_BASE {
        return Err(bad());
    }
    if base.starts_with("https://") {
        return Err(Error::Invalid("Opry calls a controller over plain HTTP on the home network: use its http:// address".to_owned()));
    }
    let uri: Uri = base.parse().map_err(|_| bad())?;
    let plain = uri.scheme_str() == Some("http") && uri.query().is_none() && !base.contains(['@', '#', ' ']);
    let Some(host) = uri.host().filter(|h| !h.is_empty()) else {
        return Err(bad());
    };
    if !plain {
        return Err(bad());
    }
    let blocked = crate::homenet::internal_ports();
    crate::homenet::check_outbound_target(host, uri.port_u16().or(Some(80)), &blocked).map_err(|msg| Error::Invalid(msg.to_owned()))?;
    Ok(base.to_owned())
}

fn checked(value: &str, max: usize, empty: &str) -> Result<String, Error> {
    let value = value.trim();
    if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(Error::Invalid(format!("{empty}, at most {max} characters")));
    }
    Ok(value.to_owned())
}

fn checked_pick(pick: SpeakerPick) -> Result<SpeakerPick, Error> {
    Ok(SpeakerPick {
        controller: pick.controller,
        id: checked(&pick.id, MAX_SPEAKER_ID, "a speaker needs its controller's id")?,
        name: checked(&pick.name, MAX_NAME, "a speaker needs a name")?,
    })
}

fn no_controller(id: &str) -> Error {
    Error::NotFound(format!("no speaker controller called {id:?}"))
}

#[cfg(test)]
mod tests {
    use super::checked_base;

    #[test]
    fn a_controller_address_is_plain_http_without_extras() {
        assert_eq!(checked_base(" http://10.0.0.2:8080/api/v1/ ").unwrap(), "http://10.0.0.2:8080/api/v1");
        assert_eq!(checked_base("controller.home:8080/api").unwrap(), "http://controller.home:8080/api");
        for bad in ["https://controller.home/api", "ftp://x", "http://", "/api", "http://a/b?c=d", "http://user:pw@a/b", "http://a/b#c", ""] {
            assert!(checked_base(bad).is_err(), "{bad:?} was taken");
        }
    }
}
