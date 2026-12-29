use super::{Error, Trunk};
use crate::direct::{Item, Sessions, Target};
use crate::{
    lock,
    secret::{self, Key},
    store::direct::Protocol,
    store::direct::{Account, DirectLibrary, Recording},
};
use serde_json::{Value, json};
use std::net::IpAddr;
fn collision(_: std::io::Error) -> Error {
    Error::Internal("Could not issue an address.".into())
}

impl DirectLibrary {
    pub(crate) fn collection_scoped(&self, base: &str, allowed_accounts: Option<&std::collections::BTreeSet<String>>) -> Vec<Value> {
        let mut titles = Vec::with_capacity(self.books.len());
        for (id, book) in &self.books {
            let mut accounts = Vec::new();
            let mut copies = Vec::new();
            for (account_id, account) in &self.accounts {
                if allowed_accounts.is_some_and(|allowed| !allowed.contains(account_id)) {
                    continue;
                }
                if account.protocol == book.protocol && account.server == book.server && account.items.contains(&book.item) {
                    accounts.push(json!({"id":account_id,"label":account.label}));
                    copies.push(json!({"source":book.protocol.integration().name,"library":account.label,"saved":true}));
                }
            }
            if allowed_accounts.is_some() && accounts.is_empty() {
                continue;
            }
            let edition = json!({"source":book.protocol.integration().name,"integration":book.protocol.integration().id,"installed":true,"music":book.protocol == Protocol::Music,"details":book.details,"copies":copies});
            titles.push(json!({
                "id":id,"root_id":"direct","direct_api":true,"has_art":book.has_art,"integration":book.protocol.integration().id,"accounts":accounts,
                "title":book.title,"added_at":book.details.added_at,"address":format!("{base}/s/{}",book.key.reveal()),"editions":[edition]
            }));
        }
        titles
    }
    pub(super) fn lookup(&self, key: &str) -> Option<(&str, &Recording, Option<&str>)> {
        self.books.iter().find_map(|(id, b)| {
            if b.key.matches(key) {
                return Some((id.as_str(), b, None));
            }
            b.personal.iter().find(|(_, k)| k.matches(key)).map(|(a, _)| (id.as_str(), b, Some(a.as_str())))
        })
    }
}
impl Trunk {
    pub(crate) fn direct_profile(&self, addr: IpAddr, said: &str, format: crate::encode::Format) -> (u32, u8) {
        let st = lock(&self.inner.state);
        if matches!(format, crate::encode::Format::Flac | crate::encode::Format::Wav) && !st.known.name_for(Some(addr), said).is_empty() {
            st.direct.profiles.get(&addr).filter(|p| p.format == format).map(|p| (p.rate, p.bits)).unwrap_or((44100, 16))
        } else {
            (44100, 16)
        }
    }
    pub(crate) fn has_direct_accounts(&self, source: &str, allowed: Option<&std::collections::BTreeSet<String>>) -> bool {
        lock(&self.inner.state).direct.accounts.iter().any(|(id, a)| allowed.is_none_or(|set| set.contains(id)) && a.protocol.integration().id == source)
    }
    pub(crate) fn direct_sessions(&self) -> &Sessions {
        &self.inner.direct_sessions
    }
    pub(crate) fn direct_change<R>(&self, f: impl FnOnce(&mut DirectLibrary) -> Result<R, Error>) -> Result<R, Error> {
        let mut st = lock(&self.inner.state);
        let mut next = st.direct.clone();
        let result = f(&mut next)?;
        let old = std::mem::replace(&mut st.direct, next);
        if let Err(e) = self.inner.save(&st) {
            st.direct = old;
            return Err(e);
        }
        self.inner.notify();
        Ok(result)
    }
    pub(crate) fn direct_settings_scoped(&self, allowed: Option<&std::collections::BTreeSet<String>>) -> Value {
        let st = lock(&self.inner.state);
        let lib = &st.direct;
        let rows: Vec<_> = lib
            .accounts
            .iter()
            .filter(|(id, _)| allowed.is_none_or(|set| set.contains(*id)))
            .map(|(id, a)| (id.clone(), a.protocol, a.server.clone(), a.label.clone(), a.items.len()))
            .collect();
        let mut settings = json!({
            "default":lib.default_account,
            "speakers":lib.speakers,
            "profiles":lib.profiles,
            "music_assignments":lib.music_assignments,
            "sync_minutes":lib.sync_minutes
        });
        // last_sync needs the state lock too. Only carry display fields across this boundary.
        drop(st);
        settings["accounts"] = Value::Array(rows.into_iter().map(|(id,protocol,server,label,books)| {
            let groups = self.inner.db.groups_for_direct_account(&id).unwrap_or_default();
            let sync = self.last_sync(&super::synced::account(&id));
            json!({"id":id,"protocol":protocol,"server":server,"label":label,"books":books,"issue":self.direct_sessions().issue(&id),"sync":sync,"groups":groups})
        }).collect());
        settings
    }

    pub(crate) fn direct_sync_minutes(&self) -> u32 {
        let default = self.inner.direct_sessions.default_sync_minutes.load(std::sync::atomic::Ordering::Relaxed);
        lock(&self.inner.state).direct.sync_minutes.unwrap_or(default)
    }

    pub(crate) fn set_default_direct_sync_minutes(&self, minutes: u32) {
        self.inner.direct_sessions.default_sync_minutes.store(minutes, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn set_direct_sync_minutes(&self, minutes: u32) -> Result<u32, Error> {
        if minutes > crate::config::MAX_DIRECT_SYNC_MINUTES {
            return Err(Error::Invalid("Auto-sync interval must be between 0 and 1440 minutes.".into()));
        }
        self.direct_change(|lib| {
            lib.sync_minutes = Some(minutes);
            Ok(minutes)
        })
    }

    pub(crate) fn direct_book_accounts(&self, book_id: &str) -> Vec<String> {
        let st = lock(&self.inner.state);
        let Some(book) = st.direct.books.get(book_id) else { return Vec::new() };
        st.direct
            .accounts
            .iter()
            .filter(|(_, a)| a.protocol == book.protocol && a.server == book.server && a.items.contains(&book.item))
            .map(|(id, _)| id.clone())
            .collect()
    }
    pub(crate) fn direct_account(&self, id: &str) -> Result<Account, Error> {
        lock(&self.inner.state).direct.accounts.get(id).cloned().ok_or_else(|| Error::NotFound("Unknown library account.".into()))
    }
    /// Every connected library account, by id. Each carries its key: never log one.
    pub(crate) fn direct_accounts(&self) -> Vec<(String, Account)> {
        lock(&self.inner.state).direct.accounts.iter().map(|(id, a)| (id.clone(), a.clone())).collect()
    }
    /// How many titles of one kind the library servers have given Opry.
    pub(crate) fn direct_book_count(&self, protocol: Protocol) -> usize {
        lock(&self.inner.state).direct.books.values().filter(|b| b.protocol == protocol).count()
    }
    pub(crate) fn direct_item(&self, id: &str, listener: Option<&str>) -> Result<(Account, String), Error> {
        let st = lock(&self.inner.state);
        let b = st.direct.books.get(id).ok_or_else(|| Error::NotFound("Unknown book.".into()))?;
        let a = st
            .direct
            .accounts
            .iter()
            .find(|(id, a)| listener.is_none_or(|who| who == id.as_str()) && a.protocol == b.protocol && a.server == b.server && a.items.contains(&b.item))
            .map(|(_, a)| a)
            .ok_or_else(|| Error::Cannot("No connected account has this recording.".into()))?;
        Ok((a.clone(), b.item.clone()))
    }
    pub(crate) fn direct_sync(&self, id: &str, account: &Account, rows: Vec<Item>, adding: bool) -> Result<usize, Error> {
        self.direct_change(|lib| {
            let a = lib
                .accounts
                .get_mut(id)
                .filter(|a| a.key.matches(account.key.reveal()))
                .ok_or_else(|| Error::Cannot("The account changed during sync.".into()))?;
            if adding {
                for row in &rows {
                    a.selected.insert(row.id.clone());
                    if row.playable {
                        a.items.insert(row.id.clone());
                    } else {
                        a.items.remove(&row.id);
                    }
                }
            } else {
                a.items = rows.iter().filter(|r| r.playable).map(|r| r.id.clone()).collect();
            }
            let count = a.items.len();
            let mut known: std::collections::HashMap<_, _> =
                lib.books.iter().filter(|(_, b)| b.protocol == a.protocol && b.server == a.server).map(|(id, b)| (b.item.clone(), id.clone())).collect();
            for item in rows {
                if let Some(b) = known.get(&item.id).and_then(|id| lib.books.get_mut(id)) {
                    b.title = item.title;
                    b.details = item.details;
                    b.has_art = item.has_art;
                } else {
                    let id = loop {
                        let id = format!("d{}", secret::branch_id().map_err(collision)?);
                        if !lib.books.contains_key(&id) {
                            break id;
                        }
                    };
                    known.insert(item.id.clone(), id.clone());
                    lib.books.insert(
                        id,
                        Recording {
                            server: a.server.clone(),
                            protocol: a.protocol,
                            has_art: item.has_art,
                            item: item.id,
                            title: item.title,
                            details: item.details,
                            key: Key::generate().map_err(collision)?,
                            personal: Default::default(),
                            parts: None,
                        },
                    );
                }
            }
            Ok(count)
        })
    }
    /// Keeps what the server last said about an account's right to download. Saved only
    /// when it changed, and only for the account as it was read.
    pub(crate) fn direct_downloads(&self, id: &str, account: &Account, downloads: bool) -> Result<(), Error> {
        let unchanged = lock(&self.inner.state).direct.accounts.get(id).is_none_or(|a| a.downloads == downloads || !a.key.matches(account.key.reveal()));
        if unchanged {
            return Ok(());
        }
        self.direct_change(|lib| {
            if let Some(a) = lib.accounts.get_mut(id).filter(|a| a.key.matches(account.key.reveal())) {
                a.downloads = downloads;
            }
            Ok(())
        })
    }
    /// A title on a library or music server, with every account that holds it, by id.
    /// Each account carries its key: never log one.
    pub(crate) fn direct_holders(&self, id: &str) -> Option<(Recording, Vec<(String, Account)>)> {
        let st = lock(&self.inner.state);
        let book = st.direct.books.get(id)?;
        let holds = |a: &Account| a.protocol == book.protocol && a.server == book.server && a.items.contains(&book.item);
        let holders = st.direct.accounts.iter().filter(|(_, a)| holds(a)).map(|(id, a)| (id.clone(), a.clone())).collect();
        Some((book.clone(), holders))
    }
    pub(crate) fn direct_has(&self, key: &str) -> bool {
        lock(&self.inner.state).direct.lookup(key).is_some()
    }
    /// Whether this key is a book's on the household's library server, which has chapters.
    pub(crate) fn direct_has_book(&self, key: &str) -> bool {
        lock(&self.inner.state).direct.lookup(key).is_some_and(|(_, b, _)| b.protocol == Protocol::Books)
    }
    pub(crate) fn direct_target(&self, key: &str, addr: IpAddr, said: &str, remembered: Option<&str>) -> Result<Target, Error> {
        let st = lock(&self.inner.state);
        let lib = &st.direct;
        let (book_id, book, tag) = lib.lookup(key).ok_or_else(|| Error::NotFound("Unknown book.".into()))?;
        let known = !st.known.name_for(Some(addr), said).is_empty();
        let (default, speakers) = match book.protocol {
            Protocol::Books => (lib.default_account.as_ref(), Some(&lib.speakers)),
            Protocol::Music => {
                let set = lib.music_assignments.get(&book.server);
                (set.and_then(|s| s.default_account.as_ref()), set.map(|s| &s.speakers))
            }
        };
        let speaker = speakers.filter(|_| known).and_then(|s| s.get(&addr));
        let mut same_server = lib.accounts.iter().filter(|(_, a)| a.protocol == book.protocol && a.server == book.server);
        let single = same_server.next().filter(|_| same_server.next().is_none()).map(|(id, _)| id.as_str());
        let id = tag
            .or(remembered)
            .or(speaker.map(String::as_str))
            .or(default.map(String::as_str))
            .or(single)
            .ok_or_else(|| Error::Cannot("Choose a listener for this speaker or copy a personal address.".into()))?;
        let account = lib
            .accounts
            .get(id)
            .filter(|a| a.protocol == book.protocol && a.server == book.server && a.items.contains(&book.item))
            .ok_or_else(|| Error::Cannot("This listener cannot play that recording.".into()))?;
        Ok(Target { account_id: id.into(), book_id: book_id.into(), account: account.clone(), item: book.item.clone(), title: book.title.clone() })
    }
    pub(crate) fn direct_link(&self, book: &str, account: &str) -> Result<String, Error> {
        let base = &self.inner.public_url;
        self.direct_change(|lib| {
            let b = lib.books.get_mut(book).ok_or_else(|| Error::NotFound("Unknown recording.".into()))?;
            if !lib.accounts.get(account).is_some_and(|a| a.protocol == b.protocol && a.server == b.server && a.items.contains(&b.item)) {
                return Err(Error::Cannot("That account cannot play this book.".into()));
            }
            if !b.personal.contains_key(account) {
                b.personal.insert(account.into(), Key::generate().map_err(collision)?);
            }
            Ok(format!("{base}/s/{}", b.personal[account].reveal()))
        })
    }
}
