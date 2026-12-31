//! Importer (M2a phase 8; R07, D23): takes over wishes, indexers, download clients, the
//! blocklist and the language rule from Sonarr, Radarr, Prowlarr or Mediarium. The source is only
//! read (GET); a preview stores the snapshot, the takeover applies exactly that snapshot after the
//! operator chose what to take. Keys the source hides (`********`, `hasApiKey`) are entered at the
//! takeover and land only in the secret store. Imported indexers and clients without a key stay
//! switched off, so nothing reaches a real indexer by accident.
//!
//! Shadow mode (D23): searches and decisions run, handovers to clients do not, until the operator
//! switches over. The takeover turns it on while the old system keeps running.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::downloads::{ClientInput, ClientKind};
use crate::indexers::{IndexerInput, Protocol};
use crate::metadata::Catalog;
use crate::net::{Net, Request};
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub const SHADOW_SETTING: &str = "acquisition_shadow";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Sonarr,
    Radarr,
    Prowlarr,
    Mediarium,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sonarr => "sonarr",
            Self::Radarr => "radarr",
            Self::Prowlarr => "prowlarr",
            Self::Mediarium => "mediarium",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WishItem {
    pub kind: String,
    pub name: String,
    pub year: Option<i32>,
    pub imdb: Option<String>,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub tvmaze: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexerItem {
    pub name: String,
    pub protocol: Protocol,
    pub url: String,
    pub api_path: String,
    pub enabled: bool,
    pub daily_limit: Option<u32>,
    /// The source showed the key in clear (old Servarr versions). Never serialized: the
    /// preview moves it into the secret store (`importer:<id>:ix:<n>`).
    #[serde(skip)]
    pub key: Option<String>,
    /// Its key waits in the secret store.
    #[serde(default)]
    pub stored_key: bool,
    /// The Prowlarr feed: its key is the source key of the preview.
    #[serde(default)]
    pub source_key: bool,
    pub needs_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientItem {
    pub name: String,
    pub kind: ClientKind,
    pub url: String,
    pub username: Option<String>,
    pub category: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub wishes: Vec<WishItem>,
    pub indexers: Vec<IndexerItem>,
    pub clients: Vec<ClientItem>,
    pub blocklist: Vec<String>,
    /// ISO 639-2/B code the source requires (Mediarium `qualityLanguageOnly`).
    pub language: Option<String>,
    /// Folders of the source's libraries, as hints for adding libraries here.
    pub folders: Vec<String>,
    pub notes: Vec<String>,
}

/// The preview as the web and API see it: keys are never part of it.
impl Snapshot {
    fn public(&self) -> Value {
        json!({
            "wishes": self.wishes,
            "indexers": self.indexers,
            "clients": self.clients,
            "blocklist": self.blocklist,
            "language": self.language,
            "folders": self.folders,
            "notes": self.notes,
        })
    }
}

// Reading the sources (GET only) -------------------------------------------------------------

fn get_json(
    net: &dyn Net,
    url: &str,
    path: &str,
    header: &str,
    key: &str,
) -> Result<Value, String> {
    let reply = net
        .send(
            Request::get(format!("{}{path}", url.trim_end_matches('/')))
                .header("Accept", "application/json")
                .header(header, key),
        )
        .map_err(|e| format!("{path}: {e}"))?;
    match reply.status {
        200..=299 => {
            serde_json::from_slice(&reply.body).map_err(|e| format!("{path}: invalid JSON: {e}"))
        }
        401 | 403 => Err(format!(
            "{path}: credentials rejected (HTTP {})",
            reply.status
        )),
        s => Err(format!("{path}: HTTP {s}")),
    }
}

/// Servarr `fields: [{name, value}]`.
fn field<'a>(item: &'a Value, name: &str) -> &'a Value {
    item["fields"]
        .as_array()
        .and_then(|f| f.iter().find(|x| x["name"] == name))
        .map_or(&Value::Null, |x| &x["value"])
}

/// A key in clear, not the mask newer Servarr versions send.
fn clear_key(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|k| !k.is_empty() && !k.chars().all(|c| c == '*'))
        .map(str::to_owned)
}

fn language_code(name: &str) -> Option<String> {
    let code = match name.trim().to_ascii_lowercase().as_str() {
        "german" | "deutsch" | "de" | "ger" | "deu" => "ger",
        "english" | "englisch" | "en" | "eng" => "eng",
        "french" | "fr" | "fre" | "fra" => "fre",
        "spanish" | "es" | "spa" => "spa",
        "italian" | "it" | "ita" => "ita",
        "dutch" | "nl" | "dut" | "nld" => "dut",
        _ => return None,
    };
    Some(code.to_owned())
}

mod servarr {
    use super::*;

    pub fn indexers(
        net: &dyn Net,
        url: &str,
        key: &str,
        notes: &mut Vec<String>,
    ) -> Result<Vec<IndexerItem>, String> {
        let list = get_json(net, url, "/api/v3/indexer", "X-Api-Key", key)?;
        let mut out = Vec::new();
        for ix in list.as_array().into_iter().flatten() {
            let protocol = match ix["implementation"].as_str() {
                Some("Newznab") => Protocol::Newznab,
                Some("Torznab") => Protocol::Torznab,
                other => {
                    notes.push(format!(
                        "indexer {} ({}) is not Newznab or Torznab: skipped",
                        ix["name"].as_str().unwrap_or("?"),
                        other.unwrap_or("?")
                    ));
                    continue;
                }
            };
            let key = clear_key(field(ix, "apiKey"));
            out.push(IndexerItem {
                name: ix["name"].as_str().unwrap_or("Indexer").to_owned(),
                protocol,
                url: field(ix, "baseUrl")
                    .as_str()
                    .unwrap_or_default()
                    .trim_end_matches('/')
                    .to_owned(),
                api_path: field(ix, "apiPath").as_str().unwrap_or("/api").to_owned(),
                enabled: ix["enableRss"].as_bool().unwrap_or(true)
                    || ix["enableAutomaticSearch"].as_bool().unwrap_or(false),
                daily_limit: None,
                needs_key: key.is_none(),
                key,
                stored_key: false,
                source_key: false,
            });
        }
        Ok(out)
    }

    pub fn clients(
        net: &dyn Net,
        url: &str,
        key: &str,
        notes: &mut Vec<String>,
    ) -> Result<Vec<ClientItem>, String> {
        let list = get_json(net, url, "/api/v3/downloadclient", "X-Api-Key", key)?;
        let mut out = Vec::new();
        for c in list.as_array().into_iter().flatten() {
            let kind = match c["implementation"].as_str() {
                Some("Sabnzbd") => ClientKind::Sabnzbd,
                Some("Nzbget") => ClientKind::Nzbget,
                Some("QBittorrent") => ClientKind::Qbittorrent,
                other => {
                    notes.push(format!(
                        "download client {} ({}) is not supported: skipped",
                        c["name"].as_str().unwrap_or("?"),
                        other.unwrap_or("?")
                    ));
                    continue;
                }
            };
            let scheme = if field(c, "useSsl").as_bool().unwrap_or(false) {
                "https"
            } else {
                "http"
            };
            let base = field(c, "urlBase")
                .as_str()
                .unwrap_or_default()
                .trim_end_matches('/');
            let category = ["movieCategory", "tvCategory", "category"]
                .iter()
                .find_map(|n| field(c, n).as_str().filter(|s| !s.is_empty()))
                .map(str::to_owned);
            out.push(ClientItem {
                name: c["name"].as_str().unwrap_or("Client").to_owned(),
                kind,
                url: format!(
                    "{scheme}://{}:{}{base}",
                    field(c, "host").as_str().unwrap_or("localhost"),
                    field(c, "port").as_i64().unwrap_or(8080)
                ),
                username: field(c, "username")
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                category,
            });
        }
        Ok(out)
    }

    pub fn blocklist(net: &dyn Net, url: &str, key: &str) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        let mut read = 0;
        for page in 1.. {
            let path = format!("/api/v3/blocklist?page={page}&pageSize=1000");
            let answer = get_json(net, url, &path, "X-Api-Key", key)?;
            let records = answer["records"].as_array().map_or(&[][..], Vec::as_slice);
            read += records.len() as u64;
            names.extend(
                records
                    .iter()
                    .filter_map(|r| r["sourceTitle"].as_str().map(str::to_owned)),
            );
            let total = answer["totalRecords"].as_u64().unwrap_or(0);
            if read >= total {
                break;
            }
            if records.is_empty() {
                // Taking half of it over would let the rest be grabbed again.
                return Err(format!("blocklist: {read} of {total} entries delivered"));
            }
        }
        Ok(names)
    }

    pub fn folders(net: &dyn Net, url: &str, key: &str) -> Result<Vec<String>, String> {
        let list = get_json(net, url, "/api/v3/rootfolder", "X-Api-Key", key)?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| f["path"].as_str().map(str::to_owned))
            .collect())
    }
}

/// Reads the source. Nothing is written there.
pub fn fetch(net: &dyn Net, kind: SourceKind, url: &str, key: &str) -> Result<Snapshot, String> {
    let mut s = Snapshot::default();
    match kind {
        SourceKind::Radarr => {
            let movies = get_json(net, url, "/api/v3/movie", "X-Api-Key", key)?;
            for m in movies.as_array().into_iter().flatten() {
                if m["monitored"].as_bool() == Some(true) && m["hasFile"].as_bool() != Some(true) {
                    s.wishes.push(WishItem {
                        kind: "movie".into(),
                        name: m["title"].as_str().unwrap_or("?").to_owned(),
                        year: m["year"].as_i64().map(|y| y as i32),
                        imdb: m["imdbId"]
                            .as_str()
                            .filter(|i| !i.is_empty())
                            .map(str::to_owned),
                        tmdb: m["tmdbId"].as_i64(),
                        ..WishItem::default()
                    });
                }
            }
            s.indexers = servarr::indexers(net, url, key, &mut s.notes)?;
            s.clients = servarr::clients(net, url, key, &mut s.notes)?;
            s.blocklist = servarr::blocklist(net, url, key)?;
            s.folders = servarr::folders(net, url, key)?;
        }
        SourceKind::Sonarr => {
            let series = get_json(net, url, "/api/v3/series", "X-Api-Key", key)?;
            for m in series.as_array().into_iter().flatten() {
                let stats = &m["statistics"];
                let complete = stats["episodeCount"].as_i64().is_some_and(|c| c > 0)
                    && stats["episodeFileCount"].as_i64() >= stats["episodeCount"].as_i64();
                if m["monitored"].as_bool() == Some(true) && !complete {
                    s.wishes.push(WishItem {
                        kind: "series".into(),
                        name: m["title"].as_str().unwrap_or("?").to_owned(),
                        year: m["year"].as_i64().filter(|y| *y > 0).map(|y| y as i32),
                        imdb: m["imdbId"]
                            .as_str()
                            .filter(|i| !i.is_empty())
                            .map(str::to_owned),
                        tvdb: m["tvdbId"].as_i64().filter(|i| *i > 0),
                        tvmaze: m["tvMazeId"].as_i64().filter(|i| *i > 0),
                        tmdb: m["tmdbId"].as_i64().filter(|i| *i > 0),
                    });
                }
            }
            s.indexers = servarr::indexers(net, url, key, &mut s.notes)?;
            s.clients = servarr::clients(net, url, key, &mut s.notes)?;
            s.blocklist = servarr::blocklist(net, url, key)?;
            s.folders = servarr::folders(net, url, key)?;
        }
        SourceKind::Prowlarr => {
            let list = get_json(net, url, "/api/v1/indexer", "X-Api-Key", key)?;
            for ix in list.as_array().into_iter().flatten() {
                let Some(id) = ix["id"].as_i64() else {
                    continue;
                };
                let protocol = if ix["protocol"] == "torrent" {
                    Protocol::Torznab
                } else {
                    Protocol::Newznab
                };
                // Prowlarr serves each indexer as its own Newznab/Torznab feed with its own key.
                s.indexers.push(IndexerItem {
                    name: ix["name"].as_str().unwrap_or("Indexer").to_owned(),
                    protocol,
                    url: format!("{}/{id}", url.trim_end_matches('/')),
                    api_path: "/api".into(),
                    enabled: ix["enable"].as_bool().unwrap_or(true),
                    daily_limit: None,
                    key: None,
                    stored_key: false,
                    source_key: true,
                    needs_key: false,
                });
            }
            s.notes.push(
                "Prowlarr stays the indexer proxy: limits and keys of the indexers remain there"
                    .into(),
            );
        }
        SourceKind::Mediarium => {
            let movies = get_json(net, url, "/api/movies", "X-API-Key", key)?;
            for m in movies.as_array().into_iter().flatten() {
                if m["monitored"].as_bool() == Some(true) && m["status"] != "downloaded" {
                    s.wishes.push(WishItem {
                        kind: "movie".into(),
                        name: m["title"].as_str().unwrap_or("?").to_owned(),
                        year: m["year"].as_i64().map(|y| y as i32),
                        tmdb: m["tmdbId"].as_i64(),
                        imdb: m["imdbId"].as_str().map(str::to_owned),
                        ..WishItem::default()
                    });
                }
            }
            let series = get_json(net, url, "/api/series", "X-API-Key", key)?;
            for m in series.as_array().into_iter().flatten() {
                let missing = m["downloadedCount"].as_i64() < m["episodeCount"].as_i64();
                if m["monitored"].as_bool() == Some(true) && missing {
                    s.wishes.push(WishItem {
                        kind: "series".into(),
                        name: m["title"].as_str().unwrap_or("?").to_owned(),
                        year: m["firstAirDate"]
                            .as_str()
                            .and_then(|d| d.get(..4)?.parse().ok()),
                        tmdb: m["tmdbId"].as_i64(),
                        ..WishItem::default()
                    });
                }
            }
            let indexers = get_json(net, url, "/api/indexers", "X-API-Key", key)?;
            for ix in indexers.as_array().into_iter().flatten() {
                let protocol = if ix["kind"] == "torznab" {
                    Protocol::Torznab
                } else {
                    Protocol::Newznab
                };
                s.indexers.push(IndexerItem {
                    name: ix["name"].as_str().unwrap_or("Indexer").to_owned(),
                    protocol,
                    url: ix["baseUrl"]
                        .as_str()
                        .unwrap_or_default()
                        .trim_end_matches('/')
                        .to_owned(),
                    api_path: "/api".into(),
                    enabled: ix["enabled"].as_bool().unwrap_or(true),
                    daily_limit: ix["dailyLimit"]
                        .as_u64()
                        .filter(|l| *l > 0)
                        .map(|l| l as u32),
                    key: None,
                    stored_key: false,
                    source_key: false,
                    needs_key: true,
                });
            }
            let blocklist = get_json(net, url, "/api/blocklist", "X-API-Key", key)?;
            s.blocklist = blocklist
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| b["releaseTitle"].as_str().map(str::to_owned))
                .collect();
            let settings = get_json(net, url, "/api/settings", "X-API-Key", key)?;
            if settings["qualityLanguageOnly"].as_bool() == Some(true) {
                s.language = settings["qualityLanguage"].as_str().and_then(language_code);
            }
            let folders = get_json(net, url, "/api/library/folders", "X-API-Key", key)?;
            for k in ["movies", "tv"] {
                for f in folders[k].as_array().into_iter().flatten() {
                    if let Some(p) = f.as_str() {
                        s.folders.push(p.to_owned());
                    }
                }
            }
            s.notes.push(
                "Mediarium downloads with its own Usenet engine: add its news server under Erwerb (built-in Usenet engine) or a SABnzbd, NZBGet or qBittorrent client".into(),
            );
        }
    }
    Ok(s)
}

// Store -------------------------------------------------------------------------------------

/// A stored preview: source kind, address, snapshot, time of the takeover.
type Stored = (SourceKind, String, Snapshot, Option<i64>);
/// A wish resolved to its Wikidata id (film) or TVmaze id (series).
type Resolved = Result<(Option<String>, Option<i64>), String>;

fn key_name(id: i64) -> String {
    format!("importer:{id}:key")
}

fn indexer_key_name(id: i64, n: usize) -> String {
    format!("importer:{id}:ix:{n}")
}

/// Removes every secret a preview holds.
fn drop_secrets(s: &Store, id: i64, indexers: usize) -> Result<(), StoreError> {
    s.delete_secret(&key_name(id))?;
    for n in 0..indexers {
        s.delete_secret(&indexer_key_name(id, n))?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub id: i64,
    pub kind: SourceKind,
    pub url: String,
    pub snapshot: Value,
    pub created_at: i64,
    pub applied_at: Option<i64>,
    pub result: Option<Value>,
}

fn kind_of(s: &str) -> SourceKind {
    match s {
        "sonarr" => SourceKind::Sonarr,
        "radarr" => SourceKind::Radarr,
        "prowlarr" => SourceKind::Prowlarr,
        _ => SourceKind::Mediarium,
    }
}

impl Store {
    fn importer_snapshot(&self, id: i64) -> Result<Option<Stored>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT kind, url, snapshot, applied_at FROM importer_preview WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        kind_of(&r.get::<_, String>(0)?),
                        r.get(1)?,
                        r.get::<_, String>(2)?,
                        r.get(3)?,
                    ))
                },
            )
            .optional()?
            .map(|(k, u, s, a)| (k, u, serde_json::from_str(&s).unwrap_or_default(), a)))
    }

    pub fn importer_previews(&self) -> Result<Vec<Preview>, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT id, kind, url, snapshot, created_at, applied_at, result FROM importer_preview
             ORDER BY id DESC LIMIT 10",
        )?;
        let rows = st.query_map([], |r| {
            let snap: Snapshot = serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
            Ok(Preview {
                id: r.get(0)?,
                kind: kind_of(&r.get::<_, String>(1)?),
                url: r.get(2)?,
                snapshot: snap.public(),
                created_at: r.get(4)?,
                applied_at: r.get(5)?,
                result: r
                    .get::<_, Option<String>>(6)?
                    .and_then(|s| serde_json::from_str(&s).ok()),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn shadow_mode(&self) -> Result<bool, StoreError> {
        Ok(self.setting(SHADOW_SETTING)?.as_deref() == Some("1"))
    }
}

// HTTP --------------------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct PreviewInput {
    kind: SourceKind,
    url: String,
    api_key: String,
}

/// `POST /api/v1/importer/previews`: reads the source and stores the snapshot.
pub(crate) async fn create_preview(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<PreviewInput>,
) -> Result<Response, ApiError> {
    let url = api::clean_http_url(&body.url)?;
    if body.api_key.trim().is_empty() {
        return Err(ApiError::invalid("api_key is required"));
    }
    let worker = state.clone();
    let (kind, key) = (body.kind, body.api_key.trim().to_owned());
    let fetch_url = url.clone();
    let fetch_key = key.clone();
    let mut snapshot =
        tokio::task::spawn_blocking(move || fetch(worker.net(), kind, &fetch_url, &fetch_key))
            .await
            .map_err(ApiError::internal)?
            .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, "source_unreachable", e))?;
    let id = state
        .with_store(|s| -> Result<i64, StoreError> {
            s.conn().execute(
                "INSERT INTO importer_preview (kind, url, snapshot, created_at) VALUES (?1, ?2, '{}', ?3)",
                params![kind.as_str(), url, auth::now()],
            )?;
            let id = s.conn().last_insert_rowid();
            s.put_secret(&key_name(id), key.as_bytes())?;
            for (n, ix) in snapshot.indexers.iter_mut().enumerate() {
                if let Some(k) = ix.key.take() {
                    s.put_secret(&indexer_key_name(id, n), k.as_bytes())?;
                    ix.stored_key = true;
                }
            }
            s.conn().execute(
                "UPDATE importer_preview SET snapshot = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&snapshot)?],
            )?;
            Ok(id)
        })?
        .map_err(ApiError::internal)?;
    Ok((
        StatusCode::CREATED,
        api::ok(json!({ "preview": { "id": id, "kind": kind, "url": url, "snapshot": snapshot.public() } })),
    )
        .into_response())
}

pub(crate) async fn list_previews(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let previews = state
        .with_store(|s| s.importer_previews())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "previews": previews })))
}

pub(crate) async fn delete_preview(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    let gone = state
        .with_store(|s| -> Result<usize, StoreError> {
            let count = s
                .importer_snapshot(id)?
                .map_or(0, |(_, _, snap, _)| snap.indexers.len());
            drop_secrets(s, id, count)?;
            Ok(s.conn()
                .execute("DELETE FROM importer_preview WHERE id = ?1", [id])?)
        })?
        .map_err(ApiError::internal)?;
    if gone == 0 {
        return Err(ApiError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// What to take over; `key_<n>` fields carry keys for indexer `n` of the snapshot.
#[derive(Deserialize)]
pub(crate) struct ApplyInput {
    #[serde(default)]
    wishes: bool,
    #[serde(default)]
    indexers: bool,
    #[serde(default)]
    clients: bool,
    #[serde(default)]
    blocklist: bool,
    #[serde(default)]
    language: bool,
    #[serde(default = "yes")]
    shadow: bool,
    #[serde(flatten)]
    rest: HashMap<String, Value>,
}

fn yes() -> bool {
    true
}

/// Resolves wishes to Wikidata or TVmaze ids (network) before anything is written.
fn resolve(state: &AppState, wishes: &[WishItem]) -> Vec<(WishItem, Resolved)> {
    let language = state
        .with_store(|s| s.language())
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| "en".into());
    let catalog = Catalog::new(state.metadata(), &language);
    wishes
        .iter()
        .map(|w| {
            let r = if w.kind == "movie" {
                catalog
                    .movie_by_ids(w.imdb.as_deref(), w.tmdb)
                    .map_err(|e| e.to_string())
                    .and_then(|q| {
                        q.map(|q| (Some(q), None))
                            .ok_or_else(|| "no Wikidata entry with this IMDb or TMDb id".into())
                    })
            } else {
                catalog
                    .series_by_ids(w.tvmaze, w.tvdb, w.imdb.as_deref(), w.tmdb)
                    .map_err(|e| e.to_string())
                    .and_then(|t| {
                        t.map(|t| (None, Some(t)))
                            .ok_or_else(|| "no TVmaze show for these ids".into())
                    })
            };
            (w.clone(), r)
        })
        .collect()
}

/// `POST /api/v1/importer/previews/{id}/apply`: takes over what was chosen, from the stored
/// snapshot. Runs once.
pub(crate) async fn apply(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<ApplyInput>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let (kind, _url, snap, applied) = state
        .with_store(|s| s.importer_snapshot(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if applied.is_some() {
        return Err(ApiError::conflict(
            "already_applied",
            "this preview was already taken over",
        ));
    }
    let resolved = if body.wishes {
        let worker = state.clone();
        let wishes = snap.wishes.clone();
        tokio::task::spawn_blocking(move || resolve(&worker, &wishes))
            .await
            .map_err(ApiError::internal)?
    } else {
        Vec::new()
    };
    let account = caller.account.id;
    let result = state
        .with_store(|s| -> Result<Value, StoreError> {
            let source_key = s
                .get_secret(&key_name(id))?
                .map(|b| String::from_utf8_lossy(&b).into_owned());
            let mut out = json!({ "source": kind, "wishes": [], "indexers": [], "clients": [], "skipped": [] });
            let mut new_wishes = Vec::new();
            for (w, r) in &resolved {
                match r {
                    Ok((qid, tvmaze)) => {
                        let added = s.conn().execute(
                            "INSERT OR IGNORE INTO wanted (kind, wikidata_id, tvmaze_id, imdb_id, name, year,
                             account_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                            params![w.kind, qid, tvmaze, w.imdb, w.name, w.year, account, auth::now()],
                        )?;
                        if added == 1 {
                            new_wishes.push(s.conn().last_insert_rowid());
                            out["wishes"].as_array_mut().unwrap().push(json!(w.name));
                        } else {
                            out["skipped"].as_array_mut().unwrap().push(json!({ "wish": w.name, "reason": "already wanted" }));
                        }
                    }
                    Err(e) => out["skipped"].as_array_mut().unwrap().push(json!({ "wish": w.name, "reason": e })),
                }
            }
            out["new_wish_ids"] = json!(new_wishes);
            if body.indexers {
                for (n, ix) in snap.indexers.iter().enumerate() {
                    let entered = body.rest.get(&format!("key_{n}")).and_then(Value::as_str).map(str::trim).filter(|k| !k.is_empty());
                    let stored = if ix.stored_key {
                        s.get_secret(&indexer_key_name(id, n))?
                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                    } else {
                        None
                    };
                    let key = entered
                        .map(str::to_owned)
                        .or(stored)
                        .or_else(|| if ix.source_key { source_key.clone() } else { None });
                    let input = IndexerInput {
                        name: ix.name.clone(),
                        protocol: ix.protocol,
                        url: ix.url.clone(),
                        api_path: ix.api_path.clone(),
                        // Without a key it cannot work; it stays off until one is entered.
                        enabled: ix.enabled && key.is_some(),
                        api_key: key.clone(),
                        priority: 25,
                        movie_categories: vec![2000],
                        tv_categories: vec![5000],
                        book_categories: crate::indexers::default_book_categories(),
                        audiobook_categories: crate::indexers::default_audiobook_categories(),
                        daily_limit: ix.daily_limit,
                        grab_limit: None,
                        default_language: None,
                        streaming: None,
                        owner_only: None,
                    };
                    match s.save_indexer(None, &input)? {
                        Ok(_) => out["indexers"].as_array_mut().unwrap().push(json!({ "name": ix.name, "enabled": input.enabled })),
                        Err(()) => out["skipped"].as_array_mut().unwrap().push(json!({ "indexer": ix.name, "reason": "name already in use" })),
                    }
                }
            }
            if body.clients {
                for c in &snap.clients {
                    let input = ClientInput {
                        name: c.name.clone(),
                        kind: c.kind,
                        url: c.url.clone(),
                        username: c.username.clone(),
                        secret: None,
                        category: c.category.clone().unwrap_or_else(|| "symmedia".into()),
                        path_map: Vec::new(),
                        enabled: false,
                        priority: 25,
                        options: Default::default(),
                    };
                    match s.save_download_client(None, &input)? {
                        Ok(_) => out["clients"].as_array_mut().unwrap().push(json!(c.name)),
                        Err(()) => out["skipped"].as_array_mut().unwrap().push(json!({ "client": c.name, "reason": "name already in use" })),
                    }
                }
            }
            if body.blocklist {
                for name in &snap.blocklist {
                    s.block_release(name, None, &format!("imported from {}", kind.as_str()), Some(account), None)?;
                }
                out["blocklist"] = json!(snap.blocklist.len());
            }
            if body.language
                && let Some(lang) = &snap.language
            {
                // The sources' rule is about the audio of films and series; books and
                // audiobooks keep their own languages (a German rule would refuse English books).
                let changed = s.conn().execute(
                    "UPDATE library SET required_languages = ?1 WHERE kind IN ('movie', 'series')",
                    [serde_json::to_string(&[lang])?],
                )?;
                out["language"] = json!({ "required": lang, "libraries": changed });
            }
            if body.shadow {
                s.set_setting(SHADOW_SETTING, "1")?;
            }
            out["shadow"] = json!(s.shadow_mode()?);
            drop_secrets(s, id, snap.indexers.len())?;
            s.conn().execute(
                "UPDATE importer_preview SET applied_at = ?2, result = ?3 WHERE id = ?1",
                params![id, auth::now(), out.to_string()],
            )?;
            Ok(out)
        })?
        .map_err(ApiError::internal)?;
    for w in result["new_wish_ids"].as_array().into_iter().flatten() {
        if let Some(w) = w.as_i64() {
            crate::indexers::enqueue_search(&state, w);
        }
    }
    Ok(api::ok(json!({ "result": result })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{NetError, Reply};

    struct Fake(Vec<(&'static str, String)>);

    impl Net for Fake {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            assert_eq!(r.method, "GET", "importers only read");
            let path = r.url.split_once("://").map_or("", |(_, rest)| rest);
            let path = &path[path.find('/').unwrap_or(0)..];
            let hit = self.0.iter().find(|(p, _)| *p == path);
            Ok(Reply {
                status: if hit.is_some() { 200 } else { 404 },
                headers: Vec::new(),
                body: hit.map(|(_, b)| b.clone().into_bytes()).unwrap_or_default(),
            })
        }
    }

    #[test]
    fn mediarium_snapshot_from_the_spike_shape() {
        let net = Fake(vec![
            ("/api/movies", r#"[{"title":"Big Buck Bunny","year":2008,"tmdbId":10378,"monitored":true,"status":"missing"},
                               {"title":"Da","year":2001,"tmdbId":1,"monitored":true,"status":"downloaded"},
                               {"title":"Nicht","year":2002,"tmdbId":2,"monitored":false,"status":"missing"}]"#.into()),
            ("/api/series", r#"[{"title":"Eine Testserie","tmdbId":900001,"monitored":true,"episodeCount":10,"downloadedCount":5,"firstAirDate":"2024-02-25"},
                                {"title":"Fertig","tmdbId":3,"monitored":true,"episodeCount":4,"downloadedCount":4}]"#.into()),
            ("/api/indexers", r#"[{"name":"Testindexer","kind":"newznab","baseUrl":"https://indexer.example","hasApiKey":true,"enabled":true,"dailyLimit":45}]"#.into()),
            ("/api/blocklist", r#"[{"releaseTitle":"Big.Buck.Bunny.2008.German.DTS.DL.1080p.BluRay.x264-SYMTEST"}]"#.into()),
            ("/api/settings", r#"{"qualityLanguage":"German","qualityLanguageOnly":true}"#.into()),
            ("/api/library/folders", r#"{"movies":["/media/Filme"],"tv":["/media/Serien"]}"#.into()),
        ]);
        let s = fetch(&net, SourceKind::Mediarium, "http://m:8264", "k").unwrap();
        let names: Vec<&str> = s.wishes.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, vec!["Big Buck Bunny", "Eine Testserie"]);
        assert_eq!(s.wishes[1].year, Some(2024));
        assert_eq!(s.indexers[0].daily_limit, Some(45));
        assert!(s.indexers[0].needs_key && s.indexers[0].key.is_none());
        assert_eq!(s.language.as_deref(), Some("ger"));
        assert_eq!(s.folders, vec!["/media/Filme", "/media/Serien"]);
        assert_eq!(s.blocklist.len(), 1);
    }

    #[tokio::test]
    async fn the_language_rule_reaches_films_and_series_only() {
        use crate::server::testing::{owner_token, request, send, state};
        let (dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| -> Result<(), StoreError> {
                for (name, kind) in [("Filme", "movie"), ("Serien", "series"), ("Bücher", "book"), ("Hörbücher", "audiobook")] {
                    s.conn().execute(
                        "INSERT INTO library (name, kind, path, required_languages, preferred_languages, created_at)
                         VALUES (?1, ?2, ?3, '[]', '[]', 0)",
                        params![name, kind, dir.path().join(name).to_string_lossy()],
                    )?;
                }
                let snapshot = Snapshot { language: Some("ger".into()), ..Snapshot::default() };
                s.conn().execute(
                    "INSERT INTO importer_preview (kind, url, snapshot, created_at) VALUES ('mediarium', 'http://m', ?1, 0)",
                    [serde_json::to_string(&snapshot)?],
                )?;
                Ok(())
            })
            .unwrap()
            .unwrap();
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/importer/previews/1/apply",
                Some(&owner),
                json!({"language": true, "shadow": false}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["language"]["libraries"], 2);
        let rules: Vec<(String, String)> = state
            .with_store(|s| -> Result<_, StoreError> {
                let mut q = s
                    .conn()
                    .prepare("SELECT kind, required_languages FROM library ORDER BY id")?;
                let rows = q
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?;
                Ok(rows)
            })
            .unwrap()
            .unwrap();
        let rule = |k: &str| rules.iter().find(|(kind, _)| kind == k).unwrap().1.clone();
        assert_eq!(rule("movie"), r#"["ger"]"#);
        assert_eq!(rule("series"), r#"["ger"]"#);
        assert_eq!(rule("book"), "[]");
        assert_eq!(rule("audiobook"), "[]");
    }

    #[test]
    fn a_blocklist_is_read_to_its_end() {
        let records = |from: usize, to: usize| -> Value {
            (from..to)
                .map(|n| json!({ "sourceTitle": format!("Release.{n}-GRP") }))
                .collect()
        };
        let page = |n: usize, records: Value| -> (&'static str, String) {
            let path = [
                "/api/v3/blocklist?page=1&pageSize=1000",
                "/api/v3/blocklist?page=2&pageSize=1000",
            ][n - 1];
            let body = json!({ "page": n, "totalRecords": 1203, "records": records });
            (path, body.to_string())
        };
        let net = Fake(vec![
            page(1, records(0, 1000)),
            page(2, records(1000, 1203)),
        ]);
        let names = servarr::blocklist(&net, "http://r:7878", "k").unwrap();
        assert_eq!(names.len(), 1203);
        assert_eq!(names[1202], "Release.1202-GRP");
        // An end before the announced number is not taken for the whole list.
        let net = Fake(vec![page(1, records(0, 1000)), page(2, json!([]))]);
        let e = servarr::blocklist(&net, "http://r:7878", "k").unwrap_err();
        assert_eq!(e, "blocklist: 1000 of 1203 entries delivered");
    }

    #[test]
    fn servarr_masked_keys_need_entry_and_clear_keys_are_kept_out_of_the_preview() {
        let indexers = r#"[{"name":"A","implementation":"Newznab","enableRss":true,"fields":[{"name":"baseUrl","value":"http://a/"},{"name":"apiPath","value":"/api"},{"name":"apiKey","value":"********"}]},
                          {"name":"B","implementation":"Torznab","enableRss":true,"fields":[{"name":"baseUrl","value":"http://b"},{"name":"apiKey","value":"clearkey"}]},
                          {"name":"C","implementation":"TorrentRssIndexer","fields":[]}]"#;
        let clients = r#"[{"name":"SAB","implementation":"Sabnzbd","fields":[{"name":"host","value":"sabnzbd"},{"name":"port","value":8080},{"name":"useSsl","value":false},{"name":"urlBase","value":""},{"name":"movieCategory","value":"movies"}]}]"#;
        let net = Fake(vec![
            ("/api/v3/movie", r#"[{"title":"Sintel","year":2010,"tmdbId":45745,"imdbId":"tt1727587","monitored":true,"hasFile":false}]"#.into()),
            ("/api/v3/indexer", indexers.into()),
            ("/api/v3/downloadclient", clients.into()),
            ("/api/v3/blocklist?page=1&pageSize=1000", r#"{"records":[]}"#.into()),
            ("/api/v3/rootfolder", r#"[{"path":"/movies"}]"#.into()),
        ]);
        let s = fetch(&net, SourceKind::Radarr, "http://r:7878", "k").unwrap();
        assert_eq!(s.wishes[0].imdb.as_deref(), Some("tt1727587"));
        assert!(s.indexers[0].needs_key);
        assert_eq!(s.indexers[0].url, "http://a");
        assert_eq!(s.indexers[1].key.as_deref(), Some("clearkey"));
        assert!(
            !s.public().to_string().contains("clearkey"),
            "keys never reach the web"
        );
        assert!(
            !serde_json::to_string(&s).unwrap().contains("clearkey"),
            "nor the database"
        );
        assert_eq!(s.notes.len(), 1, "{:?}", s.notes);
        assert_eq!(s.clients[0].url, "http://sabnzbd:8080");
        assert_eq!(s.clients[0].category.as_deref(), Some("movies"));
        assert_eq!(s.folders, vec!["/movies"]);
    }
}
