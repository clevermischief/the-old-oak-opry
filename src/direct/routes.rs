use super::client::{Library, failure};
use crate::{
    api::{Body, Problem},
    auth::Principal,
    auth::scope::{
        can_manage_direct_account, can_see_direct_book, pick_target_group, require_any_integrations, require_manage_direct_account, require_see_direct_account,
        require_super_admin, visible_direct_accounts,
    },
    secret::{self, Key},
    store::direct::{Account, Protocol},
    trunk::{Error, Trunk},
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) fn routes(trunk: Trunk) -> Router {
    Router::new()
        .merge(super::music_routes::router())
        .route("/api/direct", get(settings))
        .route("/api/direct/verify", post(verify))
        .route("/api/direct/accounts", post(connect))
        .route("/api/direct/accounts/{id}/sync", post(sync))
        .route("/api/direct/sync", post(sync_every))
        .route("/api/direct/sync-interval", get(get_sync_interval).put(set_sync_interval))
        .route("/api/direct/accounts/{id}/remove", post(remove))
        .route("/api/direct/profile", post(profile))
        .route("/api/direct/assign", post(assign))
        .route("/api/direct/books/{id}/address", post(address))
        .route("/api/direct/books/{id}/cover", get(cover))
        .route("/api/direct/books/{id}/details", get(details))
        .route("/api/direct/accounts/{listener}/books/{id}/details", get(listener_details))
        .route("/api/direct/sessions", get(live))
        .route("/api/direct/sessions/{id}", post(control))
        .layer(axum::middleware::from_fn(crate::api::require_principal))
        .layer(axum::middleware::map_response(|mut response: axum::response::Response| async move {
            response.headers_mut().entry(axum::http::header::CACHE_CONTROL).or_insert_with(|| axum::http::HeaderValue::from_static("no-store"));
            response
        }))
        .with_state(trunk)
}
async fn cover(State(t): State<Trunk>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<axum::response::Response, Problem> {
    use axum::{http::header, response::IntoResponse};
    if !can_see_direct_book(&principal, &t, &id) {
        return Err(Problem::new(axum::http::StatusCode::FORBIDDEN, "That recording belongs to another household group."));
    }
    let (mime, body) = cover_of(&t, &id).await?;
    let headers = [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "private, max-age=3600".into()), (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into())];
    Ok((headers, body).into_response())
}
/// A book's cover from the library server: its type and its bytes, at most 2 MiB.
/// Cached in memory (bounded, 1 hour TTL) and fetched over a pooled keep-alive client.
pub(crate) async fn cover_of(t: &Trunk, id: &str) -> Result<(String, Vec<u8>), Error> {
    let (a, item) = t.direct_item(id, None)?;
    if let Some(hit) = super::cover_cache::get(&a.server, &item) {
        return Ok(hit);
    }
    let lib = Library::account(&a)?;
    lib.check_target().await?;
    let req = if a.protocol == Protocol::Music {
        let art = lib.selection(&item).await?.art.ok_or_else(|| Error::NotFound("No cover is available.".into()))?;
        lib.music_request("getCoverArt", &[("id", &art), ("size", "360")], true)?
    } else {
        lib.media(&format!("api/items/{item}/cover?width=360"))?
    };
    let mut res = req.timeout(std::time::Duration::from_secs(20)).send().await.map_err(|_| failure())?;
    let mime = res.headers().get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    if !res.status().is_success() || !matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/webp" | "image/avif") {
        return Err(Error::NotFound("No cover is available.".into()));
    }
    let mut body = Vec::new();
    while let Some(piece) = res.chunk().await.map_err(|_| failure())? {
        if body.len() + piece.len() > 2 * 1024 * 1024 {
            return Err(failure());
        }
        body.extend_from_slice(&piece);
    }
    super::cover_cache::put(&a.server, &item, mime.clone(), body.clone());
    Ok((mime, body))
}
#[derive(serde::Serialize)]
pub(crate) struct Contents {
    pub chapters: Vec<(String, f64)>,
    pub description: Option<String>,
    pub tracks: Option<Vec<crate::trunk::apps::Part>>,
}
/// A book's chapters, each with its title and where it starts, and its description, from the library server.
pub(crate) async fn contents_of(t: &Trunk, id: &str, listener: Option<&str>) -> Result<Contents, Error> {
    let (a, item) = t.direct_item(id, listener)?;
    let lib = Library::account(&a)?;
    if a.protocol == Protocol::Music {
        let songs = lib.selection(&item).await?.songs;
        let tracks =
            songs.into_iter().enumerate().map(|(i, s)| crate::trunk::apps::Part { number: i + 1, title: s.title, duration_seconds: s.seconds }).collect();
        return Ok(Contents { chapters: Vec::new(), description: None, tracks: Some(tracks) });
    }
    let data = lib.call(&format!("api/items/{item}"), None).await?;
    let media = &data["media"];
    let chapters = media["chapters"].as_array().into_iter().flatten().filter_map(|c| Some((c["title"].as_str()?.to_owned(), c["start"].as_f64()?))).collect();
    Ok(Contents { chapters, description: media["metadata"]["description"].as_str().map(str::to_owned), tracks: None })
}
async fn details(State(t): State<Trunk>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<Json<Value>, Problem> {
    if !can_see_direct_book(&principal, &t, &id) {
        return Err(Problem::new(axum::http::StatusCode::FORBIDDEN, "That recording belongs to another household group."));
    }
    Ok(Json(json!(contents_of(&t, &id, None).await?)))
}
async fn listener_details(
    State(t): State<Trunk>,
    Extension(principal): Extension<Principal>,
    Path((listener, id)): Path<(String, String)>,
) -> Result<Json<Value>, Problem> {
    require_see_direct_account(&principal, t.db(), &listener)?;
    Ok(Json(json!(contents_of(&t, &id, Some(&listener)).await?)))
}
async fn settings(State(t): State<Trunk>, Extension(principal): Extension<Principal>) -> Json<Value> {
    let allowed = visible_direct_accounts(&principal, t.db());
    Json(t.direct_settings_scoped(allowed.as_ref()))
}
async fn live(State(t): State<Trunk>) -> Json<Value> {
    Json(t.direct_sessions().view())
}
async fn control(State(t): State<Trunk>, Path(id): Path<String>, Body(v): Body<super::session::Action>) -> Result<Json<Value>, Problem> {
    t.direct_sessions().control(&id, v)?;
    Ok(Json(json!({"ok":true})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connect {
    #[serde(default)]
    protocol: Protocol,
    server: String,
    key: Key,
    #[serde(default)]
    label: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    group_id: Option<String>,
}
impl Connect {
    async fn verified(&self) -> Result<(Library, String, String), Error> {
        let mut client = Library::new(&self.server, self.key.clone())?;
        let (user, label) = match self.protocol {
            Protocol::Books => client.identity().await?,
            Protocol::Music => client.music_identity().await?,
        };
        Ok((client, user, label))
    }
}
async fn verify(Extension(principal): Extension<Principal>, Body(data): Body<Connect>) -> Result<Json<Value>, Problem> {
    require_any_integrations(&principal)?;
    let (_, user, label) = data.verified().await?;
    Ok(Json(json!({"user":user,"label":label})))
}
async fn connect(State(t): State<Trunk>, Extension(principal): Extension<Principal>, Body(data): Body<Connect>) -> Result<Json<Value>, Problem> {
    let target_group = pick_target_group(&principal, t.db(), data.group_id.as_deref())?;
    let (client, user, name) = data.verified().await?;
    if user != data.user {
        return Err(Error::Cannot("Verify the account before saving it.".into()).into());
    }
    let label = if data.label.trim().is_empty() { name } else { data.label.trim().into() };
    if label.len() > 128 {
        return Err(Error::Invalid("The listener name is too long.".into()).into());
    }
    let server = client.base.as_str().to_owned();
    // A server that cannot say leaves copying off until the next sync asks again.
    let downloads = client.may_download().await.unwrap_or(false);
    let id = t.direct_change(|lib| {
        if let Some((id, a)) = lib.accounts.iter_mut().find(|(_, a)| a.protocol == data.protocol && a.user == user && a.server == server) {
            a.form_post = client.form_post;
            a.downloads = downloads;
            a.key = data.key;
            a.label = label;
            return Ok(id.clone());
        }
        let id = loop {
            let id = secret::branch_id().map_err(|_| failure())?;
            if !lib.accounts.contains_key(&id) {
                break id;
            }
        };
        lib.accounts.insert(
            id.clone(),
            Account {
                protocol: data.protocol,
                form_post: client.form_post,
                selected: Default::default(),
                user,
                server,
                key: data.key,
                label,
                items: Default::default(),
                downloads,
            },
        );
        Ok(id)
    })?;
    let _ = t.db().attach_group_direct_account(&target_group, &id);
    Ok(Json(json!({"id":id,"group_id":target_group})))
}
async fn sync(
    State(t): State<Trunk>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(_): Body<Value>,
) -> Result<Json<Value>, Problem> {
    require_manage_direct_account(&principal, t.db(), &id)?;
    let _sync = t.direct_sessions().inventory.lock().await;
    Ok(Json(json!({"books":sync_one(&t, &id).await?})))
}
/// Syncs every audiobook listener, one after another, so a book new on the server is listed
/// for everyone who holds it, not only for whoever was synced last. One listener the server
/// refuses does not stop the others; the answer names how many were synced and who failed.
async fn sync_every(State(t): State<Trunk>, Extension(principal): Extension<Principal>, Body(_): Body<Value>) -> Result<Json<Value>, Problem> {
    require_any_integrations(&principal)?;
    let _sync = t.direct_sessions().inventory.lock().await;
    let listeners: Vec<(String, String)> = t
        .direct_accounts()
        .into_iter()
        .filter(|(id, a)| a.protocol == Protocol::Books && can_manage_direct_account(&principal, t.db(), id))
        .map(|(id, a)| (id, a.label))
        .collect();
    if listeners.is_empty() {
        return Err(Error::Cannot("Connect a listener first.".into()).into());
    }
    let (mut synced, mut failed) = (0, Vec::new());
    for (id, label) in listeners {
        match sync_one(&t, &id).await {
            Ok(_) => synced += 1,
            Err(_) => failed.push(label),
        }
    }
    Ok(Json(json!({"synced":synced,"failed":failed,"books":t.direct_book_count(Protocol::Books)})))
}
/// One listener's library, read again. The caller holds the inventory lock.
/// Read one listener's library, and keep when that was and whether it worked.
pub(super) async fn sync_one(t: &Trunk, id: &str) -> Result<usize, Error> {
    let account = t.direct_account(id)?;
    let read = read_account(t, id, account).await;
    t.note_sync(&crate::trunk::synced::account(id), read.is_ok());
    read
}

async fn read_account(t: &Trunk, id: &str, account: crate::store::direct::Account) -> Result<usize, Error> {
    let lib = Library::account(&account)?;
    let rows = match account.protocol {
        Protocol::Books => lib.inventory().await?,
        Protocol::Music => super::music_routes::refresh_selected(&lib, &account.selected).await?,
    };
    let available = rows.iter().filter(|row| row.playable).map(|row| row.id.clone()).collect();
    let downloads = lib.may_download().await;
    let count = t.direct_sync(id, &account, rows, false)?;
    // A server that cannot say now leaves the account as it was.
    if let Ok(downloads) = downloads {
        t.direct_downloads(id, &account, downloads)?;
    }
    if account.protocol == Protocol::Music {
        for item in account.items.difference(&available) {
            t.direct_sessions().end_selection(id, item);
        }
    }
    Ok(count)
}
async fn remove(
    State(t): State<Trunk>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(_): Body<Value>,
) -> Result<Json<Value>, Problem> {
    require_manage_direct_account(&principal, t.db(), &id)?;
    let removed_server = t.direct_change(|lib| {
        let removed = lib.accounts.remove(&id).ok_or_else(|| Error::NotFound("Unknown account.".into()))?;
        for b in lib.books.values_mut() {
            b.personal.remove(&id);
        }
        // A speaker explicitly assigned to this account must be reassigned before another user plays there.
        Ok(removed.server)
    })?;
    super::cover_cache::clear_server(&removed_server);
    let _ = t.db().remove_direct_account_bindings(&id);
    t.forget_sync(&crate::trunk::synced::account(&id));
    t.direct_sessions().end_account(&id);
    let allowed = visible_direct_accounts(&principal, t.db());
    Ok(Json(t.direct_settings_scoped(allowed.as_ref())))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    music_server: Option<String>,
    account: Option<String>,
    speaker: Option<std::net::IpAddr>,
}
async fn assign(State(t): State<Trunk>, Extension(principal): Extension<Principal>, Body(data): Body<Assignment>) -> Result<Json<Value>, Problem> {
    require_super_admin(&principal)?;
    if let Some(addr) = data.speaker
        && !t.speakers().iter().any(|s| s.addr == addr.to_string() && !s.name.is_empty())
    {
        return Err(Error::Invalid("Name the speaker first.".into()).into());
    }
    t.direct_change(|lib| {
        if let Some(id) = &data.account
            && !lib.accounts.get(id).is_some_and(|a| match &data.music_server {
                Some(server) => a.protocol == Protocol::Music && &a.server == server,
                None => a.protocol == Protocol::Books,
            })
        {
            return Err(Error::Invalid("Unknown account.".into()));
        }
        let (speakers, default) = if let Some(server) = data.music_server {
            if !lib.accounts.values().any(|a| a.protocol == Protocol::Music && a.server == server) {
                return Err(Error::Invalid("Unknown music server.".into()));
            }
            let set = lib.music_assignments.entry(server).or_default();
            (&mut set.speakers, &mut set.default_account)
        } else {
            (&mut lib.speakers, &mut lib.default_account)
        };
        if let Some(ip) = data.speaker {
            if let Some(id) = data.account {
                speakers.insert(ip, id);
            } else {
                speakers.remove(&ip);
            }
        } else {
            *default = data.account;
        }
        Ok(())
    })?;
    Ok(Json(t.direct_settings_scoped(None)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    speaker: std::net::IpAddr,
    rate: u32,
    bits: u8,
}
async fn profile(State(t): State<Trunk>, Extension(principal): Extension<Principal>, Body(data): Body<Profile>) -> Result<Json<Value>, Problem> {
    require_super_admin(&principal)?;
    let format = t
        .speakers()
        .into_iter()
        .find(|s| s.addr == data.speaker.to_string() && !s.name.is_empty() && s.asking.is_none())
        .and_then(|s| s.format)
        .filter(|f| f.lapsed.is_none())
        .map(|f| f.format);
    let Some(format @ (crate::encode::Format::Flac | crate::encode::Format::Wav)) = format else {
        return Err(Error::Invalid("Choose a lossless format for the named speaker first.".into()).into());
    };
    if !matches!(data.rate, 44100 | 48000 | 88200 | 96000 | 192000) || !matches!(data.bits, 16 | 24) {
        return Err(Error::Invalid("Choose a supported profile for a named speaker.".into()).into());
    }
    t.direct_change(|lib| {
        lib.profiles.insert(data.speaker, crate::store::direct::Profile { format, rate: data.rate, bits: data.bits });
        Ok(())
    })?;
    Ok(Json(t.direct_settings_scoped(None)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Personal {
    account: String,
}
async fn address(
    State(t): State<Trunk>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(data): Body<Personal>,
) -> Result<Json<Value>, Problem> {
    require_see_direct_account(&principal, t.db(), &data.account)?;
    Ok(Json(json!({"address":t.direct_link(&id,&data.account)?})))
}
async fn get_sync_interval(State(t): State<Trunk>, Extension(principal): Extension<Principal>) -> Result<Json<Value>, Problem> {
    require_super_admin(&principal)?;
    Ok(Json(json!({"minutes": t.direct_sync_minutes()})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncInterval {
    minutes: u32,
}
async fn set_sync_interval(State(t): State<Trunk>, Extension(principal): Extension<Principal>, Body(data): Body<SyncInterval>) -> Result<Json<Value>, Problem> {
    require_super_admin(&principal)?;
    let minutes = t.set_direct_sync_minutes(data.minutes)?;
    Ok(Json(json!({"minutes": minutes})))
}
