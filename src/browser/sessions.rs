//! Browser pools and listening lanes.
//!
//! Each browser pool is one isolated `opry-browser` container reached over its own Unix socket.
//! Within a pool, every listening session is a lane (a root in the trunk and a tab with an output
//! of its own in that browser). Lanes in one pool never share tabs or chores with another pool.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::{StatusCode, request::Parts};

use super::{Door, ROOT};
use crate::trunk::{Error, Trunk};

/// The most lanes one browser pool can have.
pub const MOST_LANES: usize = 12;
pub const DEFAULT_LANES: usize = 4;
/// Pool name for the legacy single household browser (`OPRY_BROWSER_SOCKET`).
pub const DEFAULT_POOL: &str = "default";

/// Configuration for one isolated browser pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolConfig {
    pub id: String,
    pub socket: String,
    pub lanes: usize,
}

/// Validates a browser pool name (`default`, or `[a-z][a-z0-9_]{0,23}` except `trial`).
pub fn valid_pool_name(name: &str) -> bool {
    if name == DEFAULT_POOL {
        return true;
    }
    if name.is_empty() || name.len() > 24 || name == "trial" {
        return false;
    }
    let bytes = name.as_bytes();
    bytes[0].is_ascii_lowercase() && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// The primary root ID for a browser pool (`browser-trial` for `default`, `browser-<pool>` otherwise).
pub fn pool_primary_root(pool: &str) -> String {
    if pool == DEFAULT_POOL { ROOT.to_owned() } else { format!("browser-{pool}") }
}

/// The root ID for lane `number` (1-indexed) inside `pool`.
pub fn pool_lane_id(pool: &str, number: usize) -> String {
    if number <= 1 {
        pool_primary_root(pool)
    } else if pool == DEFAULT_POOL {
        format!("browser-{number}")
    } else {
        format!("browser-{pool}-{number}")
    }
}

/// Returns the browser pool name that owns `root_id`, or `None` if `root_id` is not a browser lane.
pub fn pool_of_root(root_id: &str) -> Option<String> {
    if root_id == ROOT {
        return Some(DEFAULT_POOL.to_owned());
    }
    let rest = root_id.strip_prefix("browser-")?;
    if rest.parse::<usize>().is_ok_and(|n| (2..=MOST_LANES).contains(&n)) {
        return Some(DEFAULT_POOL.to_owned());
    }
    if let Some((pool, num)) = rest.rsplit_once('-')
        && pool != DEFAULT_POOL
        && valid_pool_name(pool)
        && num.parse::<usize>().is_ok_and(|n| (2..=MOST_LANES).contains(&n))
    {
        return Some(pool.to_owned());
    }
    if rest != DEFAULT_POOL && valid_pool_name(rest) {
        return Some(rest.to_owned());
    }
    None
}

/// Returns the primary root ID of the browser pool that owns `root_id`.
pub fn primary_root_of(root_id: &str) -> Option<String> {
    pool_of_root(root_id).map(|pool| pool_primary_root(&pool))
}

/// Whether `root_id` is a non-primary lane of any browser pool (2..=MOST_LANES).
pub(crate) fn further_lane(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("browser-") else { return false };
    if rest.parse::<usize>().is_ok_and(|n| (2..=MOST_LANES).contains(&n)) {
        return true;
    }
    rest.rsplit_once('-')
        .is_some_and(|(pool, num)| pool != DEFAULT_POOL && valid_pool_name(pool) && num.parse::<usize>().is_ok_and(|n| (2..=MOST_LANES).contains(&n)))
}

#[derive(Clone, Debug)]
pub(crate) struct PoolSocket {
    pub id: String,
    pub path: Arc<str>,
    pub lanes: usize,
}

impl PoolSocket {
    pub(crate) fn primary_root(&self) -> String {
        pool_primary_root(&self.id)
    }

    pub(crate) fn lane_ids(&self) -> impl Iterator<Item = String> + '_ {
        (1..=self.lanes).map(|n| pool_lane_id(&self.id, n))
    }
}

#[derive(Clone, Default)]
pub(crate) struct Sockets {
    pools: Vec<PoolSocket>,
    editors: Arc<std::sync::Mutex<std::collections::BTreeMap<String, Editor>>>,
    /// The syncs under way and the books being read, the same for the pages and for what Opry does by itself.
    pub(super) shelf: super::shelf::Shelf,
    pub(super) filling: super::filling::Filling,
}

struct Editor {
    session: String,
    until: tokio::time::Instant,
}

impl Sockets {
    /// Once a manager focuses an input, other phones lose both the picture and input.
    /// All lanes of this browser show the same desktop. Viewing alone never extends a lease.
    pub(super) fn may_operate(&self, root: &str, principal: &crate::auth::Principal, editing: bool) -> bool {
        let Some(pool) = primary_root_of(root) else { return false };
        let mut editors = crate::lock(&self.editors);
        let now = tokio::time::Instant::now();
        editors.retain(|_, e| e.until > now);
        let session = match principal {
            crate::auth::Principal::User(user) => user.session_hash.as_deref().unwrap_or(&user.user_id),
            crate::auth::Principal::LocalOwner => "local-owner",
            _ => "service",
        };
        if editors.get(&pool).is_some_and(|e| e.session != session) {
            return false;
        }
        if editing {
            editors.insert(pool, Editor { session: session.to_owned(), until: now + std::time::Duration::from_secs(90) });
        }
        true
    }

    pub(crate) fn new(path: Option<String>, lanes: usize) -> Self {
        let Some(path) = path else { return Self::default() };
        Self { pools: vec![PoolSocket { id: DEFAULT_POOL.to_owned(), path: path.into(), lanes: lanes.clamp(1, MOST_LANES) }], ..Self::default() }
    }

    pub(crate) fn from_pools(configs: &[PoolConfig]) -> Self {
        let pools = configs
            .iter()
            .filter(|cfg| valid_pool_name(&cfg.id) && !cfg.socket.is_empty())
            .map(|cfg| PoolSocket { id: cfg.id.clone(), path: cfg.socket.clone().into(), lanes: cfg.lanes.clamp(1, MOST_LANES) })
            .collect();
        Self { pools, ..Self::default() }
    }

    pub(crate) fn pools(&self) -> &[PoolSocket] {
        &self.pools
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = String> + '_ {
        self.pools.iter().flat_map(PoolSocket::lane_ids)
    }

    /// Where a lane's requests go: its pool agent's socket, then the lane's root name.
    pub(crate) fn get(&self, root: &str) -> Option<Arc<str>> {
        let pool_name = pool_of_root(root)?;
        let pool = self.pools.iter().find(|p| p.id == pool_name)?;
        pool.lane_ids().any(|id| id == root).then(|| format!("{}|{root}", pool.path).into())
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (String, Arc<str>)> + '_ {
        self.ids().filter_map(|id| {
            let socket = self.get(&id)?;
            Some((id, socket))
        })
    }
}

#[derive(Default)]
pub(super) struct SessionQuery {
    session: Option<String>,
}

impl<S: Sync> FromRequestParts<S> for SessionQuery {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or_default();
        let mut values = query.split('&').filter_map(|part| part.strip_prefix("session="));
        let session = values.next().map(str::to_owned);
        if values.next().is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(Self { session })
    }
}

impl SessionQuery {
    pub(super) fn selected(&self) -> bool {
        self.session.is_some()
    }

    pub fn root(&self) -> &str {
        self.session.as_deref().unwrap_or(ROOT)
    }
}

impl Door {
    pub fn primary(trunk: Trunk, sockets: Sockets) -> Self {
        let root = sockets.pools().first().map_or_else(|| ROOT.to_owned(), PoolSocket::primary_root);
        let socket = sockets.get(&root).unwrap_or_default();
        let navigation = trunk.browser_navigation(&root).unwrap_or_default();
        Self { filling: sockets.filling.clone(), shelf: sockets.shelf.clone(), trunk, sockets, root: root.clone(), home: root, socket, navigation }
    }

    pub fn for_session(&self, session: &SessionQuery) -> Result<Self, Error> {
        self.for_root(session.root())
    }

    pub fn for_title(&self, id: &str) -> Result<Self, Error> {
        self.for_root(&self.trunk.title_lane(id)?)
    }

    /// The same door, acting in another lane's tab and still reading and saving for its own root.
    pub fn in_lane(&self, lane: &str) -> Result<Self, Error> {
        Ok(Self { home: self.home.clone(), ..self.for_root(lane)? })
    }

    pub(super) fn for_root(&self, root: &str) -> Result<Self, Error> {
        let socket = match self.sockets.get(root) {
            Some(socket) => socket,
            None if root == ROOT => Arc::default(),
            None => return Err(Error::NotFound("This browser session is unavailable.".into())),
        };
        let navigation = self.trunk.browser_navigation(root).unwrap_or_default();
        Ok(Self {
            trunk: self.trunk.clone(),
            sockets: self.sockets.clone(),
            root: root.into(),
            home: root.into(),
            socket,
            navigation,
            filling: self.filling.clone(),
            shelf: self.shelf.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_one_manager_sees_the_desktop_during_input() {
        use crate::auth::Principal::{Authenticated, LocalOwner};
        let sockets = Sockets::default();
        assert!(sockets.may_operate(ROOT, &LocalOwner, true));
        assert!(!sockets.may_operate("browser-2", &Authenticated, false));
        assert!(sockets.may_operate("browser-kids", &Authenticated, true));
        tokio::time::advance(std::time::Duration::from_secs(89)).await;
        assert!(!sockets.may_operate(ROOT, &Authenticated, true));
        assert!(sockets.may_operate(ROOT, &LocalOwner, false));
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(sockets.may_operate(ROOT, &Authenticated, true));
    }

    #[test]
    fn every_lane_shares_its_pool_socket() {
        let sockets = Sockets::new(Some("/run/view/browser.sock".into()), 3);
        assert_eq!(sockets.ids().collect::<Vec<_>>(), [ROOT, "browser-2", "browser-3"]);
        assert_eq!(sockets.get("browser-2").as_deref(), Some("/run/view/browser.sock|browser-2"));
        assert_eq!(sockets.get(ROOT).as_deref(), Some("/run/view/browser.sock|browser-trial"));
        assert!(sockets.get("browser-4").is_none());
        assert_eq!(Sockets::new(None, 3).iter().count(), 0);
        assert_eq!(Sockets::new(Some("s".into()), 99).iter().count(), MOST_LANES);
        assert!(further_lane("browser-2") && further_lane("browser-12") && further_lane("browser-kids-2"));
        assert!(!further_lane(ROOT) && !further_lane("browser-kids") && !further_lane("browser-13") && !further_lane("tone"));
    }

    #[test]
    fn named_browser_pools_stay_isolated() {
        let multi = Sockets::from_pools(&[
            PoolConfig { id: "default".into(), socket: "/run/a.sock".into(), lanes: 2 },
            PoolConfig { id: "kids".into(), socket: "/run/b.sock".into(), lanes: 2 },
        ]);
        assert_eq!(multi.ids().collect::<Vec<_>>(), [ROOT, "browser-2", "browser-kids", "browser-kids-2"]);
        assert_eq!(multi.get("browser-kids").as_deref(), Some("/run/b.sock|browser-kids"));
        assert_eq!(multi.get("browser-kids-2").as_deref(), Some("/run/b.sock|browser-kids-2"));
        assert!(multi.get("browser-kids-3").is_none());
        assert_eq!(pool_of_root("browser-kids-2").as_deref(), Some("kids"));
        assert_eq!(primary_root_of("browser-kids-2").as_deref(), Some("browser-kids"));
        assert_eq!(primary_root_of("browser-2").as_deref(), Some(ROOT));
    }
}
