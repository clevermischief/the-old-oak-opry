//! Server-to-server library protocol. Errors shown by Opry contain no upstream URLs or text.
use crate::{secret::Key, store::BookDetails, trunk::Error};
use reqwest::{
    Client, Method, Url,
    dns::{Addrs, Name, Resolve, Resolving},
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const DNS_CACHE_TTL: Duration = Duration::from_secs(30);
type DnsCache = HashMap<(String, Option<u16>), (Vec<SocketAddr>, Instant)>;

async fn resolve_validated(host: &str, port: Option<u16>) -> Result<Vec<SocketAddr>, &'static str> {
    static CACHE: OnceLock<Mutex<DnsCache>> = OnceLock::new();
    let blocked = crate::homenet::internal_ports();
    crate::homenet::check_outbound_target(host, port, &blocked)?;
    let key = (host.to_ascii_lowercase(), port);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((addrs, at)) = crate::lock(cache).get(&key)
        && at.elapsed() < DNS_CACHE_TTL
        && addrs.iter().all(|a| crate::homenet::check_outbound_ip(a.ip(), port.or(Some(a.port())), &blocked).is_ok())
    {
        return Ok(addrs.clone());
    }
    let addrs = crate::homenet::check_outbound_resolved(host, port, &blocked).await?;
    let mut guard = crate::lock(cache);
    if guard.len() >= 64 {
        guard.retain(|_, (_, at)| at.elapsed() < DNS_CACHE_TTL);
    }
    guard.insert(key, (addrs.clone(), Instant::now()));
    Ok(addrs)
}

/// DNS resolver that validates every resolved IP right before dialing, preventing DNS rebinding.
struct ValidatedDns {
    port: Option<u16>,
}

impl Resolve for ValidatedDns {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let port = self.port;
        Box::pin(async move {
            let addrs = resolve_validated(&host, port)
                .await
                .map_err(|msg| -> Box<dyn std::error::Error + Send + Sync> { Box::new(std::io::Error::new(std::io::ErrorKind::PermissionDenied, msg)) })?;
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

#[derive(Clone)]
pub(super) struct Library {
    pub client: Client,
    /// Sends the requests for a recording's files. It has no read limit of its own: the
    /// decoder takes a file at the pace of the sound, and the client's limit also counts
    /// the time nobody is asking for more (`media.rs` keeps the watch instead).
    pub(super) files: Client,
    /// How long the library server may send nothing while it is being waited on.
    pub(super) quiet: Duration,
    pub base: Url,
    pub(super) key: Key,
    pub(super) protocol: crate::store::direct::Protocol,
    pub(super) form_post: bool,
}

pub(super) fn failure() -> Error {
    Error::Cannot("The library server did not complete the request. Check its address and account key.".into())
}
pub(super) fn invalid() -> Error {
    Error::Invalid("The library server returned an invalid item or playback session.".into())
}
pub(super) fn part(s: &str) -> Result<&str, Error> {
    if s.is_empty() || s.len() > 256 || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) { Err(invalid()) } else { Ok(s) }
}
type ClientKey = (Option<u16>, Option<Duration>);

fn pooled_client(port: Option<u16>, read_timeout: Option<Duration>) -> Result<Client, Error> {
    static POOL: OnceLock<Mutex<HashMap<ClientKey, Client>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (port, read_timeout);
    if let Some(existing) = crate::lock(pool).get(&key) {
        return Ok(existing.clone());
    }
    let dns = Arc::new(ValidatedDns { port });
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .dns_resolver(dns)
        .connect_timeout(Duration::from_secs(8))
        .pool_max_idle_per_host(12);
    if let Some(limit) = read_timeout {
        builder = builder.read_timeout(limit);
    }
    let built = builder.build().map_err(|_| failure())?;
    let mut guard = crate::lock(pool);
    if guard.len() >= 32 {
        guard.clear();
    }
    guard.insert(key, built.clone());
    Ok(built)
}

impl Library {
    pub fn new(server: &str, key: Key) -> Result<Self, Error> {
        Self::with_quiet(server, key, Duration::from_secs(20))
    }
    pub(super) fn with_quiet(server: &str, key: Key, quiet: Duration) -> Result<Self, Error> {
        let base = Url::parse(&format!("{}/", server.trim().trim_end_matches('/'))).map_err(|_| failure())?;
        let blocked = crate::homenet::internal_ports();
        if !matches!(base.scheme(), "http" | "https")
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || key.is_unset()
            || base.host_str().is_none_or(|host| crate::homenet::check_outbound_target(host, base.port_or_known_default(), &blocked).is_err())
        {
            return Err(failure());
        }
        let port = base.port_or_known_default();
        let client = pooled_client(port, Some(quiet))?;
        let files = pooled_client(port, None)?;
        Ok(Self { client, files, quiet, base, key, protocol: Default::default(), form_post: false })
    }
    pub fn account(account: &crate::store::direct::Account) -> Result<Self, Error> {
        let mut lib = Self::new(&account.server, account.key.clone())?;
        lib.protocol = account.protocol;
        lib.form_post = account.form_post;
        Ok(lib)
    }
    pub fn media(&self, path: &str) -> Result<reqwest::RequestBuilder, Error> {
        if self.protocol == crate::store::direct::Protocol::Music {
            return self.music_request("stream", &[("id", path), ("format", "raw")], true);
        }
        let relative =
            if path.starts_with('/') && !path.starts_with("//") && !path.starts_with(self.base.path()) { path.trim_start_matches('/') } else { path };
        let url = self.base.join(relative).map_err(|_| invalid())?;
        if url.origin() != self.base.origin() || !url.path().starts_with(self.base.path()) || !url.username().is_empty() || url.password().is_some() {
            return Err(invalid());
        }
        Ok(self.client.get(url).bearer_auth(self.key.reveal()))
    }
    /// A file as a copy reads it, through the server's own download route, where its
    /// download rule applies: a song by id, or a book's file by its path.
    pub fn download(&self, path: &str) -> Result<reqwest::RequestBuilder, Error> {
        if self.protocol == crate::store::direct::Protocol::Music {
            return self.music_request("download", &[("id", path)], true);
        }
        self.media(&format!("{}/download", path.trim_end_matches('/')))
    }
    pub(super) async fn check_target(&self) -> Result<(), Error> {
        let host = self.base.host_str().ok_or_else(failure)?;
        resolve_validated(host, self.base.port_or_known_default()).await.map(|_| ()).map_err(|_| failure())
    }
    pub async fn call(&self, path: &str, payload: Option<&Value>) -> Result<Value, Error> {
        self.check_target().await?;
        let url = self.base.join(path).map_err(|_| invalid())?;
        if url.origin() != self.base.origin() {
            return Err(invalid());
        }
        let mut req = self
            .client
            .request(if payload.is_some() { Method::POST } else { Method::GET }, url)
            .bearer_auth(self.key.reveal())
            .timeout(Duration::from_secs(20));
        if let Some(data) = payload {
            req = req.json(data)
        }
        Self::read_json(req).await
    }
    pub(super) async fn read_json(req: reqwest::RequestBuilder) -> Result<Value, Error> {
        let mut res = req.timeout(Duration::from_secs(20)).send().await.map_err(|_| failure())?;
        if !res.status().is_success() {
            return Err(failure());
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| failure())? {
            if body.len() + chunk.len() > 8 * 1024 * 1024 {
                return Err(invalid());
            }
            body.extend_from_slice(&chunk);
        }
        if body.is_empty() || body == b"OK" {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&body).map_err(|_| invalid())
    }
    /// Whether the server lets this account download its files: a library server's
    /// download permission, a music server's download role. A server that does not say is a no.
    pub async fn may_download(&self) -> Result<bool, Error> {
        if self.protocol == crate::store::direct::Protocol::Music {
            return self.music_downloads().await;
        }
        Ok(self.call("api/me", None).await?["permissions"]["download"] == true)
    }
    pub async fn identity(&self) -> Result<(String, String), Error> {
        let user = self.call("api/me", None).await?;
        Ok((part(user["id"].as_str().ok_or_else(invalid)?)?.into(), user["username"].as_str().ok_or_else(invalid)?.into()))
    }
    pub async fn inventory(&self) -> Result<Vec<Item>, Error> {
        let listing = self.call("api/libraries", None).await?;
        let mut items = Vec::new();
        for lib in listing["libraries"].as_array().ok_or_else(invalid)?.iter().filter(|l| l["mediaType"] == "book") {
            let id = part(lib["id"].as_str().ok_or_else(invalid)?)?;
            let mut page = 0;
            loop {
                let data = self.call(&format!("api/libraries/{id}/items?limit=100&page={page}"), None).await?;
                let rows = data["results"].as_array().ok_or_else(invalid)?;
                let total = data["total"].as_u64().ok_or_else(invalid)?;
                for row in rows {
                    items.push(Item::read(row)?)
                }
                if (page * 100 + rows.len()) as u64 >= total {
                    break;
                }
                if rows.len() != 100 || items.len() > 100_000 {
                    return Err(invalid());
                }
                page += 1;
            }
        }
        Ok(items)
    }
    pub async fn bookmark(&self, item: &str) -> Result<Option<f64>, Error> {
        Ok(self.place(item).await?.map(|(at, _)| at))
    }
    /// Where a listener is in a book, and whether they finished it. `None`: never started.
    pub async fn place(&self, item: &str) -> Result<Option<(f64, bool)>, Error> {
        self.check_target().await?;
        let req = self.media(&format!("api/me/progress/{}", part(item)?))?;
        let mut res = req.timeout(Duration::from_secs(8)).send().await.map_err(|_| failure())?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !res.status().is_success() {
            return Err(failure());
        }
        let mut body = Vec::new();
        while let Some(piece) = res.chunk().await.map_err(|_| failure())? {
            if body.len() + piece.len() > 65536 {
                return Err(invalid());
            }
            body.extend_from_slice(&piece);
        }
        let data: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
        Ok(Some((data["currentTime"].as_f64().ok_or_else(invalid)?, data["isFinished"] == true)))
    }
    /// A book's files, chapters and length. A plain read: it opens no session at the library server.
    pub async fn book(&self, item: &str) -> Result<Value, Error> {
        self.call(&format!("api/items/{}?expanded=1", part(item)?), None).await
    }
    pub async fn open(&self, item: &str, device: &str) -> Result<Value, Error> {
        self.call(
            &format!("api/items/{}/play", part(item)?),
            Some(&json!({"deviceInfo":{"deviceId":device,"clientName":"Opry"},"mediaPlayer":"Opry","forceDirectPlay":true})),
        )
        .await
    }
}
pub(crate) struct Item {
    pub id: String,
    pub title: String,
    pub details: BookDetails,
    pub has_art: bool,
    pub playable: bool,
}
fn clean_list(val: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for entry in val.as_array().into_iter().flatten() {
        let Some(raw) = entry.as_str().or_else(|| entry["name"].as_str()) else { continue };
        let trimmed = raw.trim();
        if !trimmed.is_empty() && trimmed.len() <= 128 && !out.iter().any(|seen: &String| seen.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn read_series(metadata: &Value) -> Option<String> {
    if let Some(name) = metadata["seriesName"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(name.to_owned());
    }
    let first = metadata["series"].as_array()?.first()?;
    let name = first["name"].as_str().map(str::trim).filter(|s| !s.is_empty())?;
    let seq = first["sequence"].as_str().map(str::trim).filter(|s| !s.is_empty());
    Some(match seq {
        Some(n) => format!("{name} #{n}"),
        None => name.to_owned(),
    })
}

fn read_year(val: &Value) -> Option<String> {
    val.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 16)
        .map(str::to_owned)
        .or_else(|| val.as_i64().filter(|&n| (1000..=3000).contains(&n)).map(|n| n.to_string()))
}

impl Item {
    fn read(value: &Value) -> Result<Self, Error> {
        let media = &value["media"];
        let metadata = &media["metadata"];
        let mut authors = clean_list(&metadata["authors"]);
        if authors.is_empty()
            && let Some(s) = metadata["authorName"].as_str().map(str::trim).filter(|s| !s.is_empty())
        {
            authors.push(s.into());
        }
        let added_at = value["addedAt"].as_i64().filter(|&ms| ms > 0).map(|ms| crate::stamp::Stamp(ms / 1000));
        Ok(Self {
            has_art: true,
            playable: true,
            id: part(value["id"].as_str().ok_or_else(invalid)?)?.into(),
            title: metadata["title"].as_str().ok_or_else(invalid)?.into(),
            details: BookDetails {
                authors,
                narrators: clean_list(&metadata["narrators"]),
                seconds: media["duration"].as_f64().map(|n| n.round() as u32),
                description: metadata["description"].as_str().map(str::to_owned),
                added_at,
                genres: clean_list(&metadata["genres"]),
                tags: clean_list(&media["tags"]),
                series: read_series(metadata),
                year: read_year(&metadata["publishedYear"]),
                ..Default::default()
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_read_extracts_added_at_genres_tags_series_and_year() {
        let raw = json!({
            "id": "li_123",
            "addedAt": 1766145600000_i64,
            "media": {
                "duration": 3600.4,
                "tags": ["Kids", "Bedtime", "kids"],
                "metadata": {
                    "title": "The Wind in the Willows",
                    "authors": [{"name": "Kenneth Grahame"}],
                    "narrators": ["Shelly Frasier"],
                    "genres": ["Classics", "Children"],
                    "series": [{"name": "Riverbank", "sequence": "1"}],
                    "publishedYear": "1908",
                    "description": "A classic tale."
                }
            }
        });
        let item = Item::read(&raw).unwrap();
        assert_eq!(item.details.added_at, Some(crate::stamp::Stamp(1766145600)));
        assert_eq!(item.details.genres, vec!["Classics", "Children"]);
        assert_eq!(item.details.tags, vec!["Kids", "Bedtime"]);
        assert_eq!(item.details.series.as_deref(), Some("Riverbank #1"));
        assert_eq!(item.details.year.as_deref(), Some("1908"));
    }
}
