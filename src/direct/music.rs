//! Ordered albums and playlists on a parent-configured music server.
#[cfg(test)]
mod tests;

use super::client::{Item, Library, invalid};
use crate::{
    store::{BookDetails, direct::Protocol},
    trunk::Error,
};
use reqwest::RequestBuilder;
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Serialize)]
pub(super) struct Song {
    pub id: String,
    pub title: String,
    pub seconds: Option<u32>,
    /// The file's size and kind, as the server gives them, for a copy.
    #[serde(skip)]
    pub size: Option<u64>,
    #[serde(skip)]
    pub content_type: Option<String>,
}
pub(super) struct Selection {
    pub item: Item,
    pub art: Option<String>,
    pub songs: Vec<Song>,
}
fn text_at<'a>(data: &'a Value, field: &str) -> Result<&'a str, Error> {
    data[field].as_str().filter(|s| !s.is_empty() && s.len() <= 4096).ok_or_else(invalid)
}
fn seconds(row: &Value) -> Option<u32> {
    row["duration"].as_u64().and_then(|n| u32::try_from(n).ok())
}
fn rows<'a>(data: &'a Value, field: &str) -> Result<&'a [Value], Error> {
    if !data.is_object() {
        return Err(invalid());
    }
    match data.get(field) {
        None => Ok(&[]),
        Some(v) => v.as_array().map(Vec::as_slice).ok_or_else(invalid),
    }
}
fn response(body: Value) -> Result<Value, Error> {
    let mut body = body;
    let data = body.get_mut("subsonic-response").ok_or_else(invalid)?;
    match data["status"].as_str() {
        Some("ok") => Ok(data.take()),
        Some("failed") => Err(match data["error"]["code"].as_u64() {
            Some(40..=44) => Error::Cannot("The music server refused the account key. Reconnect this listener.".into()),
            Some(50) => Error::Cannot("The listener lacks permission for that operation.".into()),
            Some(60) => Error::Cannot("The server requires a license for API access.".into()),
            Some(70) => Error::NotFound("The selection is unavailable to this listener.".into()),
            _ => Error::Cannot("The music server declined the request.".into()),
        }),
        _ => Err(invalid()),
    }
}
impl Library {
    pub(super) fn music_request(&self, method: &'static str, params: &[(&str, &str)], auth: bool) -> Result<RequestBuilder, Error> {
        let mut url = self.base.join(&format!("rest/{method}.view")).map_err(|_| invalid())?;
        let mut query = url.query_pairs_mut();
        query.extend_pairs([("c", "Opry"), ("v", "1.13.0"), ("f", "json")]);
        if auth {
            query.append_pair("apiKey", self.key.reveal());
        }
        query.extend_pairs(params.iter().copied());
        drop(query);
        if self.form_post && auth {
            let body = url.query().ok_or_else(invalid)?.to_owned();
            url.set_query(None);
            Ok(self.client.post(url).header("Content-Type", "application/x-www-form-urlencoded").body(body))
        } else {
            Ok(self.client.get(url))
        }
    }
    pub(super) async fn music_call(&self, method: &'static str, params: &[(&str, &str)]) -> Result<Value, Error> {
        self.check_target().await?;
        response(Self::read_json(self.music_request(method, params, true)?).await?)
    }
    pub(super) async fn music_identity(&mut self) -> Result<(String, String), Error> {
        self.protocol = Protocol::Music;
        self.check_target().await?;
        let req = self.music_request("getOpenSubsonicExtensions", &[], false)?;
        let discovery = Self::read_json(req)
            .await
            .and_then(response)
            .map_err(|_| Error::Cannot("Check the server address and that it supports API-key discovery.".into()))?;
        let extensions = rows(&discovery, "openSubsonicExtensions")?;
        let supports = |name| extensions.iter().any(|e| e["name"] == name && e["versions"].as_array().is_some_and(|v| v.iter().any(|n| n.as_u64() == Some(1))));
        if !supports("apiKeyAuthentication") {
            return Err(Error::Cannot("This server needs a version with revocable API keys.".into()));
        }
        self.form_post = supports("formPost");
        self.music_call("ping", &[]).await?;
        let info = self.music_call("tokenInfo", &[]).await?;
        let name = text_at(&info["tokenInfo"], "username")?.to_owned();
        Ok((name.clone(), name))
    }
    /// Whether the key's own user has the download role. The user is the one the key names.
    pub(super) async fn music_downloads(&self) -> Result<bool, Error> {
        let info = self.music_call("tokenInfo", &[]).await?;
        let name = text_at(&info["tokenInfo"], "username")?.to_owned();
        let user = self.music_call("getUser", &[("username", &name)]).await?;
        Ok(user["user"]["downloadRole"] == true)
    }
    pub(super) async fn browse(&self, kind: &str, offset: usize) -> Result<Vec<(String, String)>, Error> {
        const PAGE: usize = 50;
        let position = offset.to_string();
        let data = match kind {
            "album" => self.music_call("getAlbumList2", &[("type", "alphabeticalByName"), ("size", "50"), ("offset", &position)]).await?,
            "playlist" => self.music_call("getPlaylists", &[]).await?,
            _ => return Err(invalid()),
        };
        let (items, skip) = if kind == "album" { (rows(&data["albumList2"], kind)?, 0) } else { (rows(&data["playlists"], kind)?, offset) };
        items.iter().skip(skip).take(PAGE).map(|row| Ok((format!("{kind}:{}", text_at(row, "id")?), text_at(row, "name")?.into()))).collect()
    }
    pub(super) async fn selection(&self, item: &str) -> Result<Selection, Error> {
        let (kind, id) = item.split_once(':').ok_or_else(invalid)?;
        let (method, field) = match kind {
            "album" => ("getAlbum", "song"),
            "playlist" => ("getPlaylist", "entry"),
            _ => return Err(invalid()),
        };
        let data = self.music_call(method, &[("id", id)]).await?;
        let selection = &data[kind];
        if text_at(selection, "id")? != id {
            return Err(invalid());
        }
        let entries = rows(selection, field)?;
        if selection["songCount"].as_u64().is_some_and(|count| count != entries.len() as u64) {
            return Err(invalid());
        }
        let songs = entries
            .iter()
            .map(|row| {
                Ok(Song {
                    id: text_at(row, "id")?.into(),
                    title: text_at(row, "title")?.into(),
                    seconds: seconds(row),
                    size: row["size"].as_u64(),
                    content_type: row["contentType"].as_str().map(str::to_owned),
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let duration = songs.iter().try_fold(0u32, |sum, s| sum.checked_add(s.seconds?));
        let art = selection["coverArt"].as_str().filter(|id| !id.is_empty()).map(str::to_owned);
        let details = BookDetails {
            approximate: true,
            seconds: duration,
            authors: selection["artist"].as_str().map(str::to_owned).into_iter().collect(),
            added_at: selection["created"].as_str().and_then(crate::stamp::Stamp::parse_iso),
            genres: music_genres(selection, entries),
            tags: music_tags(selection),
            year: selection["year"].as_i64().filter(|&n| (1000..=3000).contains(&n)).map(|n| n.to_string()),
            kind: Some(kind.to_owned()),
            ..Default::default()
        };
        Ok(Selection {
            item: Item { id: item.into(), title: text_at(selection, "name")?.into(), details, has_art: art.is_some(), playable: !songs.is_empty() },
            art,
            songs,
        })
    }
}

fn push_unique(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && trimmed.len() <= 128 && !out.iter().any(|seen| seen.eq_ignore_ascii_case(trimmed)) {
        out.push(trimmed.to_owned());
    }
}

fn music_genres(selection: &Value, entries: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(g) = selection["genre"].as_str() {
        push_unique(&mut out, g);
    }
    for entry in selection["genres"].as_array().into_iter().flatten() {
        if let Some(name) = entry.as_str().or_else(|| entry["name"].as_str()) {
            push_unique(&mut out, name);
        }
    }
    if out.is_empty() {
        for song in entries {
            if let Some(g) = song["genre"].as_str() {
                push_unique(&mut out, g);
            }
            if out.len() >= 6 {
                break;
            }
        }
    }
    out
}

fn music_tags(selection: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for entry in selection["moods"].as_array().into_iter().flatten() {
        if let Some(name) = entry.as_str() {
            push_unique(&mut out, name);
        }
    }
    out
}

#[cfg(test)]
mod metadata_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn music_metadata_reads_genres_and_moods_with_track_fallback() {
        let album = json!({ "genre": "Folk", "genres": [{"name": "Indie"}, {"name": "folk"}], "moods": ["Calm"] });
        assert_eq!(music_genres(&album, &[]), vec!["Folk", "Indie"]);
        assert_eq!(music_tags(&album), vec!["Calm"]);
        let playlist = json!({});
        let tracks = vec![json!({"genre": "Kids"}), json!({"genre": "Lullaby"})];
        assert_eq!(music_genres(&playlist, &tracks), vec!["Kids", "Lullaby"]);
    }
}
