//! Profile-wide privacy settings. Only installed integrations define an eligible site.
//! The phone can echo a preview and an integration ID. It cannot supply a host.
use super::{Door, SessionQuery};
use crate::{
    api::{Body, Problem},
    auth::{Principal, scope, session::hash_token},
};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{StatusCode, header::CACHE_CONTROL},
    response::IntoResponse,
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) fn routes() -> Router<Door> {
    let router = Router::new().route("/api/browser/sites", get(list).post(change));
    #[cfg(unix)]
    let router = router.route("/api/browser/network", get(network).post(allow));
    router
}

#[cfg(unix)]
async fn network(State(door): State<Door>, Extension(caller): Extension<Principal>, session: SessionQuery) -> Result<impl IntoResponse, Problem> {
    let door = primary(&door, &session, &caller)?;
    let pool = super::pool_of_root(&door.root).ok_or_else(unavailable)?;
    let report = crate::gateway::policy::request(&pool, None).await.map_err(|_| unavailable())?;
    let mut value = json!(report);
    if !caller.is_super_admin() {
        value["media"] = Value::Null;
        value["preview"] = Value::Null;
    }
    Ok(([(CACHE_CONTROL, "no-store")], Json(value)))
}

#[cfg(unix)]
async fn allow(
    State(door): State<Door>,
    Extension(caller): Extension<Principal>,
    session: SessionQuery,
    Body(change): Body<crate::gateway::policy::Change>,
) -> Result<impl IntoResponse, Problem> {
    scope::require_super_admin(&caller)?;
    let door = primary(&door, &session, &caller)?;
    let pool = super::pool_of_root(&door.root).ok_or_else(unavailable)?;
    let report = crate::gateway::policy::request(&pool, Some(change)).await.map_err(|_| unavailable())?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(report)))
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    Manual,
    OnClose,
    Inactive,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Ready,
    Waiting,
    Running,
    Cleared,
    Attention,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scope {
    pub id: String,
    pub domain: String,
    pub revision: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Forget,
    Manual,
    OnClose,
    Inactive,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    pub id: String,
    pub preview: String,
    pub action: Action,
    pub minutes: Option<i64>,
    pub confirm: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub sites: Vec<Scope>,
    pub change: Option<Change>,
    pub now: i64,
    pub execute: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Setting {
    pub id: String,
    pub preview: String,
    pub mode: Mode,
    pub phase: Phase,
    pub minutes: Option<i64>,
    pub due: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Report {
    pub settings: Vec<Setting>,
    pub protected: bool,
    pub attention: bool,
}

pub(super) fn valid_domain(host: &str) -> bool {
    let label = |s: &str| {
        (1..=63).contains(&s.len()) && !s.starts_with('-') && !s.ends_with('-') && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    };
    host.len() <= 253 && host.contains('.') && host.split('.').all(label) && host.rsplit('.').next().is_some_and(|s| s.bytes().all(|c| c.is_ascii_lowercase()))
}

pub(super) fn covers(domain: &str, host: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.'))
}

fn unavailable() -> Problem {
    Problem::new(StatusCode::SERVICE_UNAVAILABLE, "Site controls are unavailable for this browser.")
}

fn groups(door: &Door) -> Result<Vec<String>, Problem> {
    door.trunk.db().groups_for_browser(&door.root).map_err(|_| unavailable())
}

fn scopes(door: &Door, groups: &[String]) -> Result<Vec<Scope>, Problem> {
    let managers = door.trunk.db().browser_managers(&door.root).map_err(|_| unavailable())?;
    let mut sites = vec![];
    let mut add = |id: &str, origin: &str, reviewed: Option<String>| {
        let Some(host) = origin.strip_prefix("https://") else { return };
        let domain = reviewed.unwrap_or_else(|| host.to_owned());
        if !valid_domain(&domain) || !covers(&domain, host) {
            return;
        }
        let revision = hash_token(&json!([door.root, groups, managers, id, domain, origin, door.trunk.store_of(&door.root, id)]).to_string());
        sites.push(Scope { id: id.into(), domain, revision });
    };
    if let Some(setup) = door.trunk.library_setup_for(&door.root)
        && let Ok(origin) = setup.origin()
    {
        let built = crate::integrations::of(&setup).map(|(built, _)| built);
        add(built.map_or("library", |b| b.id), &origin, built.and_then(|b| b.site_domain()));
    }
    for built in crate::integrations::built_in() {
        if let Some(books) = built.books()
            && door.trunk.books_installed_for(&door.root, built.id)
        {
            add(built.id, books.origin(), built.site_domain());
        }
    }
    let overlap = |a: &Scope| sites.iter().any(|b| a.id != b.id && (covers(&a.domain, &b.domain) || covers(&b.domain, &a.domain)));
    let blocked = sites.iter().filter(|s| overlap(s)).map(|s| s.id.clone()).collect::<Vec<_>>();
    sites.retain(|s| !blocked.contains(&s.id));
    Ok(sites)
}

#[cfg(unix)]
async fn send(door: &Door, request: &Request) -> Result<Report, Problem> {
    let result = super::link::request(&door.socket, &json!({"privacy": request})).await.map_err(|_| unavailable())?;
    if result["conflict"] == true {
        return Err(Problem::new(StatusCode::CONFLICT, "The preview changed. Check the browser and confirm again."));
    }
    serde_json::from_value(result).map_err(|_| unavailable())
}

#[cfg(not(unix))]
async fn send(_: &Door, _: &Request) -> Result<Report, Problem> {
    Err(unavailable())
}

fn primary(door: &Door, session: &SessionQuery, principal: &Principal) -> Result<Door, Problem> {
    let root = super::primary_root_of(session.root()).ok_or_else(unavailable)?;
    let door = door.for_root(&root)?;
    scope::require_manage_browser(principal, door.trunk.db(), &root)?;
    if door.socket.is_empty() || !principal.feed_access_current(door.trunk.db()) {
        return Err(unavailable());
    }
    Ok(door)
}

async fn phone(door: Door, principal: Principal, change: Option<Change>) -> Result<impl IntoResponse, Problem> {
    let ids = groups(&door)?;
    let can_change = ids.len() == 1 || principal.is_super_admin();
    if change.is_some() && !can_change {
        scope::require_super_admin(&principal)?;
    }
    let sites = scopes(&door, &ids)?;
    if let Some(request) = change.as_ref()
        && (!request.confirm
            || !sites.iter().any(|site| site.id == request.id)
            || (request.action == Action::Inactive && !matches!(request.minutes, Some(1..=525600)))
            || (request.action != Action::Inactive && request.minutes.is_some()))
    {
        return Err(Problem::new(StatusCode::BAD_REQUEST, "Check the selected website, setting and confirmation."));
    }
    let names = door
        .trunk
        .db()
        .list_groups()
        .map_err(|_| unavailable())?
        .into_iter()
        .filter(|g| ids.contains(&g.id) && principal.visible_groups().is_none_or(|allowed| allowed.contains(&g.id)))
        .map(|g| g.name)
        .collect::<Vec<_>>();
    let request = Request { sites, change, now: door.trunk.now().0, execute: false };
    let report = send(&door, &request).await?;
    if !principal.feed_access_current(door.trunk.db()) || groups(&door)? != ids {
        return Err(unavailable());
    }
    let rows = rows(&request.sites, report.settings)?;
    let data = json!({"pool":door.root, "groups": names, "shared": ids.len() > 1, "can_change":can_change,
        "sites":rows, "gateway_configured":report.protected, "attention":report.attention});
    Ok(([(CACHE_CONTROL, "no-store")], Json(data)))
}

fn rows(sites: &[Scope], settings: Vec<Setting>) -> Result<Vec<Value>, Problem> {
    if sites.len() != settings.len() {
        return Err(unavailable());
    }
    sites
        .iter()
        .zip(settings)
        .map(|(scope, setting)| {
            if scope.id != setting.id || setting.preview.len() != 64 || !setting.preview.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(unavailable());
            }
            let mut row = json!(setting);
            row["domain"] = json!(scope.domain);
            Ok(row)
        })
        .collect()
}

async fn list(State(door): State<Door>, Extension(caller): Extension<Principal>, session: SessionQuery) -> Result<impl IntoResponse, Problem> {
    phone(primary(&door, &session, &caller)?, caller, None).await
}

async fn change(
    State(door): State<Door>,
    Extension(caller): Extension<Principal>,
    session: SessionQuery,
    Body(change): Body<Change>,
) -> Result<impl IntoResponse, Problem> {
    phone(primary(&door, &session, &caller)?, caller, Some(change)).await
}

#[cfg(unix)]
pub(super) async fn maintain(door: &Door) -> Result<(), Problem> {
    let pool = door.sockets.pools().iter().find(|p| p.primary_root() == door.root).ok_or_else(unavailable)?;
    let preview = Request { sites: scopes(door, &groups(door)?)?, change: None, now: door.trunk.now().0, execute: false };
    if !send(door, &preview).await?.settings.iter().any(|s| s.phase == Phase::Waiting) {
        return Ok(());
    }
    let mut locks = vec![];
    for lane in pool.lane_ids() {
        locks.push(door.trunk.browser_navigation(&lane)?.try_write_owned().map_err(|_| unavailable())?);
    }
    if !door.trunk.browser_quiet_for(&door.root) {
        return Ok(());
    }
    let request = Request { sites: scopes(door, &groups(door)?)?, change: None, now: door.trunk.now().0, execute: true };
    let report = send(door, &request).await?;
    if report.settings.iter().any(|s| s.phase == Phase::Running) {
        door.trunk.direct_sessions().purchased.invalidate(None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_confirmed_preview_can_name_an_integration() {
        assert!(serde_json::from_value::<Change>(json!({"id":"library","action":"forget","confirm":true,"preview":"x","domain":"other.test"})).is_err());
        assert!(covers("one.test", "login.one.test"));
        assert!(!covers("one.test", "someone.test"));
        for bad in ["localhost", "a..test", "a.test:80", "one.test/path", "example.test?x", "127.0.0.1", "one.test\n"] {
            assert!(!valid_domain(bad));
        }
    }
}
