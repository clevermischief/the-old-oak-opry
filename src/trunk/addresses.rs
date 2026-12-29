//! Withdrawing an issued playback address is independent of deleting an app or account.
//! A chapter uses the same key as the recording. The sound check also accepts a remote alias.
use super::{Error, State, Trunk};
use crate::{
    api::{Body, Door, Problem},
    auth::{Principal, scope::require_super_admin, session::hash_token},
    lock,
    secret::Key,
};
use axum::{
    Extension, Json, Router,
    extract::State as App,
    http::{StatusCode, header::CACHE_CONTROL},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::watch;

pub(crate) fn routes() -> Router<Arc<Door>> {
    Router::new().route("/v1/addresses", get(list).post(replace))
}

async fn list(App(door): App<Arc<Door>>, Extension(caller): Extension<Principal>) -> Result<impl IntoResponse, Problem> {
    require_super_admin(&caller)?;
    let st = lock(&door.trunk.inner.state);
    let rows = st.addresses().into_iter().map(|(target, details)| target.row(&st, details)).collect::<Vec<_>>();
    Ok(([(CACHE_CONTROL, "no-store")], Json(rows)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    id: String,
    confirm: bool,
    #[serde(default)]
    shared: bool,
    #[serde(default)]
    aliases: bool,
}

async fn replace(App(door): App<Arc<Door>>, Extension(caller): Extension<Principal>, Body(input): Body<Replacement>) -> Result<StatusCode, Problem> {
    require_super_admin(&caller)?;
    if !caller.feed_access_current(door.trunk.db()) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "Sign in again."));
    }
    door.trunk.replace_address(input)?;
    Ok(StatusCode::NO_CONTENT)
}

enum Target {
    Branch(String),
    Recording(String, Option<String>),
    Remote,
    Check,
}

struct Details<'a> {
    key: &'a Key,
    label: &'a str,
    listener: Option<&'a str>,
    chapters: usize,
}

fn stale() -> Error {
    Error::Cannot("The address changed. Refresh the list and check the affected listeners.".into())
}

fn random() -> Result<Key, Error> {
    Key::generate().map_err(|_| Error::Internal("Could not create an address.".into()))
}

impl Target {
    fn shared(&self) -> bool {
        !matches!(self, Self::Recording(_, Some(_)))
    }

    fn aliases(&self) -> bool {
        matches!(self, Self::Check | Self::Remote)
    }

    fn row(&self, st: &State, d: Details<'_>) -> Value {
        let kind = match self {
            Self::Branch(_) => "branch",
            Self::Recording(_, None) => "recording",
            Self::Recording(_, Some(_)) => "personal",
            Self::Remote => "remote",
            Self::Check => "check",
        };
        let mut active = st.active(d.key);
        if matches!(self, Self::Check) {
            active += st.active(&st.remote_key);
        }
        json!({"id":self.preview(st, &d), "kind":kind, "label":d.label, "listener":d.listener, "chapters":d.chapters,
            "shared":self.shared(), "aliases":self.aliases(), "active":active})
    }

    fn preview(&self, st: &State, d: &Details<'_>) -> String {
        let alias = if matches!(self, Self::Check) { st.remote_key.reveal() } else { "" };
        let alias_active = if matches!(self, Self::Check) { st.active(&st.remote_key) } else { 0 };
        hash_token(&format!("{}:{alias}:{alias_active}:{}:{}", d.key.reveal(), d.chapters, st.active(d.key)))
    }

    /// The branch key index is derived. Keep it in sync on both save and rollback.
    fn swap(&self, st: &mut State, replacement: Key) -> Result<Key, Error> {
        let entry = match self {
            Self::Branch(id) => {
                let key = &mut st.branches.get_mut(id).ok_or_else(stale)?.def.key;
                st.keys.remove(key.reveal());
                st.keys.insert(replacement.reveal().to_owned(), id.clone());
                key
            }
            Self::Recording(id, account) => {
                let book = st.direct.books.get_mut(id).ok_or_else(stale)?;
                match account {
                    Some(account) => book.personal.get_mut(account).ok_or_else(stale)?,
                    None => &mut book.key,
                }
            }
            Self::Remote => &mut st.remote_key,
            Self::Check => &mut st.check_key,
        };
        Ok(std::mem::replace(entry, replacement))
    }
}

impl State {
    fn active(&self, key: &Key) -> usize {
        self.stream_lives.get(&hash_token(key.reveal())).map_or(0, watch::Sender::receiver_count)
    }

    fn addresses(&self) -> Vec<(Target, Details<'_>)> {
        let mut rows = vec![];
        for (id, branch) in &self.branches {
            let b = &branch.def;
            rows.push((Target::Branch(id.clone()), Details { key: &b.key, label: &b.label, listener: None, chapters: 0 }));
        }
        for (id, book) in &self.direct.books {
            let parts = book.parts.as_ref();
            let chapters = parts.filter(|p| p.plain).map_or(0, |p| p.titles.len());
            rows.push((Target::Recording(id.clone(), None), Details { key: &book.key, label: &book.title, listener: None, chapters }));
            for (account, key) in &book.personal {
                let chapters = parts.filter(|p| p.listeners.contains(account)).map_or(0, |p| p.titles.len());
                let listener = self.direct.accounts.get(account).map(|a| a.label.as_str());
                rows.push((Target::Recording(id.clone(), Some(account.clone())), Details { key, label: &book.title, listener, chapters }));
            }
        }
        rows.push((Target::Remote, Details { key: &self.remote_key, label: "Remote and seek controls", listener: None, chapters: 0 }));
        rows.push((Target::Check, Details { key: &self.check_key, label: "Sound check and remote", listener: None, chapters: 0 }));
        rows
    }
}

impl Trunk {
    pub(crate) fn phone_access(&self, principal: &Principal, key: &str) -> bool {
        use crate::auth::scope;
        let st = lock(&self.inner.state);
        if let Some(id) = st.keys.get(key).cloned() {
            drop(st);
            return scope::can_see_branch(principal, self, &id);
        }
        let Some((book, _, account)) = st.direct.lookup(key) else { return false };
        let book = book.to_owned();
        let account = account.map(str::to_owned);
        drop(st);
        scope::can_see_direct_book(principal, self, &book) && account.is_none_or(|a| scope::can_see_direct_account(principal, self.db(), &a))
    }

    /// A body holds only a cancellation signal. Dropping its sender ends every form of this address.
    pub(crate) fn stream_life(&self, key: &str) -> Option<watch::Receiver<()>> {
        let mut st = lock(&self.inner.state);
        if !st.keys.contains_key(key) && !st.remote_key.matches(key) && !st.check_key.matches(key) && st.direct.lookup(key).is_none() {
            return None;
        }
        st.stream_lives.retain(|_, live| live.receiver_count() > 0);
        Some(st.stream_lives.entry(hash_token(key)).or_insert_with(|| watch::channel(()).0).subscribe())
    }

    fn replace_address(&self, input: Replacement) -> Result<(), Error> {
        let mut st = lock(&self.inner.state);
        let target = st.addresses().into_iter().find(|(t, d)| t.preview(&st, d) == input.id).ok_or_else(stale)?.0;
        if !input.confirm || input.shared != target.shared() || input.aliases != target.aliases() {
            return Err(Error::Invalid("Confirm all shared addresses and aliases affected.".into()));
        }
        let replacement =
            if matches!(target, Target::Branch(_)) { Key::short().map_err(|_| Error::Internal("Could not create an address.".into()))? } else { random()? };
        if st.keys.contains_key(replacement.reveal()) || st.direct.lookup(replacement.reveal()).is_some() {
            return Err(stale());
        }
        // Retiring a check must also retire the old remote alias while keeping the new check key working.
        let alias = matches!(target, Target::Check).then(random).transpose()?;
        let old = target.swap(&mut st, replacement)?;
        let prior = alias.map(|key| std::mem::replace(&mut st.remote_key, key));
        if let Err(e) = self.inner.save(&st) {
            target.swap(&mut st, old)?;
            if let Some(key) = prior {
                st.remote_key = key;
            }
            return Err(e);
        }
        for key in [Some(old), prior].into_iter().flatten() {
            st.stream_lives.remove(&hash_token(key.reveal()));
        }
        self.inner.notify();
        Ok(())
    }
}
