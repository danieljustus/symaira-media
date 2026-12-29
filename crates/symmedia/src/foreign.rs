//! Foreign history (M2a phase 7; R38, D32): Plex, Jellyfin and Emby, read only. A sync fetches
//! every watched movie with its IMDb id; only a complete fetch replaces the stored rows and moves
//! `last_complete_at`. A failed or partial fetch keeps the old rows and the old time, so an
//! incomplete history blocks cleanup instead of silently shrinking what counts as watched.
//!
//! Plex: the token's own account (`/library/sections`, movie sections, `includeGuids`).
//! Jellyfin and Emby: every user (`/Users`, then played movies with `ProviderIds`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::net::{Net, Reply, Request};
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Sync interval; well inside the 48 h freshness of the default rule.
pub const SYNC_INTERVAL: i64 = 6 * 3600;
const PAGE: usize = 500;
/// Most pages and entries read from one server at a time, beyond any real library: a server that
/// always has one more would keep the job and its memory for good.
const MAX_PAGES: usize = 5_000;
const MAX_ITEMS: usize = 500_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Plex,
    Jellyfin,
    Emby,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plex => "plex",
            Self::Jellyfin => "jellyfin",
            Self::Emby => "emby",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "plex" => Self::Plex,
            "emby" => Self::Emby,
            _ => Self::Jellyfin,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Server {
    pub id: i64,
    pub name: String,
    pub kind: Kind,
    pub url: String,
    pub enabled: bool,
    pub last_complete_at: Option<i64>,
    pub last_attempt_at: Option<i64>,
    pub last_error: Option<String>,
    pub items: i64,
    pub has_secret: bool,
}

/// One watched movie of one user. `at` is `None` when the source keeps no date (Emby for items
/// marked as played by hand); the first sync that sees it supplies one, so a missing date never
/// makes a film look long since watched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watched {
    pub imdb: String,
    pub user: String,
    pub at: Option<i64>,
}

// Dates -------------------------------------------------------------------------------------

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-11-09T12:34:56.1234567Z` (Jellyfin, Emby) to Unix seconds; offsets other than `Z`
/// and `+00:00` are applied.
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        num(0..4)?,
        num(5..7)?,
        num(8..10)?,
        num(11..13)?,
        num(14..16)?,
        num(17..19)?,
    );
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        rest = frac.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "" | "Z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            sign * (o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60)
        }
        _ => return None,
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se - offset)
}

/// `tt0123456` from an IMDb reference (`imdb://tt…`, `tt…`); anything else is `None`.
fn imdb_id(s: &str) -> Option<String> {
    let id = s.trim().trim_start_matches("imdb://");
    (id.len() >= 9 && id.starts_with("tt") && id[2..].chars().all(|c| c.is_ascii_digit()))
        .then(|| id.to_owned())
}

// Adapters ----------------------------------------------------------------------------------

pub(crate) fn json_of(reply: Result<Reply, String>) -> Result<Value, String> {
    let reply = reply?;
    match reply.status {
        200..=299 => serde_json::from_slice(&reply.body).map_err(|e| format!("invalid JSON: {e}")),
        401 | 403 => Err(format!("credentials rejected (HTTP {})", reply.status)),
        s => Err(format!("HTTP {s}")),
    }
}

pub(crate) fn send(net: &dyn Net, r: Request) -> Result<Reply, String> {
    net.send(r).map_err(|e| e.to_string())
}

/// What one server has delivered so far, over all its lists.
#[derive(Default)]
pub(crate) struct Delivered {
    pages: usize,
    items: usize,
}

impl Delivered {
    /// Counts a page and refuses to go on when there is no end to them.
    pub(crate) fn page(&mut self, items: usize) -> Result<(), String> {
        self.pages += 1;
        self.items += items;
        if self.pages > MAX_PAGES || self.items > MAX_ITEMS {
            let read = self.items;
            return Err(format!("the list does not end ({read} entries read)"));
        }
        Ok(())
    }
}

mod plex {
    use super::*;

    fn get(url: &str, token: &str, path: &str) -> Request {
        Request::get(format!("{}{path}", url.trim_end_matches('/')))
            .header("Accept", "application/json")
            .header("X-Plex-Token", token)
            .header("X-Plex-Client-Identifier", "symmedia")
            .header("X-Plex-Product", "Symaira Media")
    }

    pub fn test(net: &dyn Net, url: &str, token: &str) -> Result<String, String> {
        let v = json_of(send(net, get(url, token, "/identity")))?;
        let sections = json_of(send(net, get(url, token, "/library/sections")))?;
        let movies = sections["MediaContainer"]["Directory"]
            .as_array()
            .map_or(0, |d| d.iter().filter(|s| s["type"] == "movie").count());
        Ok(format!(
            "Plex {} ({movies} movie libraries)",
            v["MediaContainer"]["version"].as_str().unwrap_or("?")
        ))
    }

    pub fn watched(net: &dyn Net, url: &str, token: &str) -> Result<Vec<Watched>, String> {
        let sections = json_of(send(net, get(url, token, "/library/sections")))?;
        let dirs = sections["MediaContainer"]["Directory"]
            .as_array()
            .ok_or("no library sections in answer")?;
        let mut out = Vec::new();
        let mut delivered = Delivered::default();
        for dir in dirs.iter().filter(|d| d["type"] == "movie") {
            let key = dir["key"].as_str().ok_or("section without key")?;
            let mut start = 0usize;
            loop {
                let page = json_of(send(
                    net,
                    get(url, token, &format!("/library/sections/{key}/all"))
                        .query("type", "1")
                        .query("includeGuids", "1")
                        .query("X-Plex-Container-Start", start.to_string())
                        .query("X-Plex-Container-Size", PAGE.to_string()),
                ))?;
                let mc = &page["MediaContainer"];
                let items = mc["Metadata"].as_array().cloned().unwrap_or_default();
                delivered.page(items.len())?;
                let total = mc["totalSize"].as_u64().map(|t| t as usize).ok_or(
                    "answer without totalSize; the page cannot be checked for completeness",
                )?;
                for m in &items {
                    if m["viewCount"].as_i64().unwrap_or(0) < 1 {
                        continue;
                    }
                    let imdb = m["Guid"]
                        .as_array()
                        .and_then(|g| g.iter().find_map(|x| x["id"].as_str().and_then(imdb_id)));
                    if let Some(imdb) = imdb {
                        out.push(Watched {
                            imdb,
                            user: "plex".into(),
                            at: m["lastViewedAt"].as_i64(),
                        });
                    }
                }
                start += items.len();
                if items.is_empty() || start >= total {
                    if start < total {
                        return Err(format!("section {key}: {start} of {total} items delivered"));
                    }
                    break;
                }
            }
        }
        Ok(out)
    }
}

/// Jellyfin and Emby share this API (Emby also answers under `/emby`).
mod mediabrowser {
    use super::*;

    /// Jellyfin 12 only reads `Authorization: MediaBrowser … Token`, Emby `X-Emby-Token`
    /// (contract test); both go along.
    fn get(url: &str, token: &str, path: &str) -> Request {
        Request::get(format!("{}{path}", url.trim_end_matches('/')))
            .header("Accept", "application/json")
            .header(
                "Authorization",
                format!(
                    "MediaBrowser Client=\"Symaira Media\", Device=\"symmedia\", DeviceId=\"symmedia\", Version=\"{}\", Token=\"{token}\"",
                    env!("CARGO_PKG_VERSION")
                ),
            )
            .header("X-Emby-Token", token)
    }

    pub fn test(net: &dyn Net, url: &str, token: &str) -> Result<String, String> {
        let info = json_of(send(net, get(url, token, "/System/Info")))?;
        let users = json_of(send(net, get(url, token, "/Users")))?;
        Ok(format!(
            "{} {} ({} users)",
            info["ProductName"].as_str().unwrap_or("Server"),
            info["Version"].as_str().unwrap_or("?"),
            users.as_array().map_or(0, Vec::len)
        ))
    }

    pub fn watched(net: &dyn Net, url: &str, token: &str) -> Result<Vec<Watched>, String> {
        let users = json_of(send(net, get(url, token, "/Users")))?;
        let users = users.as_array().ok_or("no user list in answer")?;
        let mut out = Vec::new();
        let mut delivered = Delivered::default();
        for user in users {
            let id = user["Id"].as_str().ok_or("user without id")?;
            let name = user["Name"].as_str().unwrap_or(id);
            let mut start = 0usize;
            loop {
                let page = json_of(send(
                    net,
                    get(url, token, &format!("/Users/{id}/Items"))
                        .query("Recursive", "true")
                        .query("IncludeItemTypes", "Movie")
                        .query("Filters", "IsPlayed")
                        .query("Fields", "ProviderIds")
                        .query("StartIndex", start.to_string())
                        .query("Limit", PAGE.to_string()),
                ))?;
                let items = page["Items"].as_array().cloned().unwrap_or_default();
                delivered.page(items.len())?;
                let total = page["TotalRecordCount"]
                    .as_u64()
                    .map(|t| t as usize)
                    .ok_or("answer without TotalRecordCount")?;
                for item in &items {
                    let provider = &item["ProviderIds"];
                    let imdb = provider["Imdb"]
                        .as_str()
                        .or_else(|| provider["IMDB"].as_str())
                        .and_then(imdb_id);
                    let Some(imdb) = imdb else { continue };
                    let at = item["UserData"]["LastPlayedDate"]
                        .as_str()
                        .and_then(parse_iso);
                    out.push(Watched {
                        imdb,
                        user: name.to_owned(),
                        at,
                    });
                }
                start += items.len();
                if items.is_empty() || start >= total {
                    if start < total {
                        return Err(format!("user {name}: {start} of {total} items delivered"));
                    }
                    break;
                }
            }
        }
        Ok(out)
    }
}

pub fn test(net: &dyn Net, s: &Server, token: &str) -> Result<String, String> {
    match s.kind {
        Kind::Plex => plex::test(net, &s.url, token),
        Kind::Jellyfin | Kind::Emby => mediabrowser::test(net, &s.url, token),
    }
}

pub fn fetch(net: &dyn Net, s: &Server, token: &str) -> Result<Vec<Watched>, String> {
    match s.kind {
        Kind::Plex => plex::watched(net, &s.url, token),
        Kind::Jellyfin | Kind::Emby => mediabrowser::watched(net, &s.url, token),
    }
}

// Store -------------------------------------------------------------------------------------

fn secret_name(id: i64) -> String {
    format!("foreign_server:{id}:secret")
}

const COLUMNS: &str = "f.id, f.name, f.kind, f.url, f.enabled, f.last_complete_at,
    f.last_attempt_at, f.last_error, f.items,
    EXISTS (SELECT 1 FROM secret s WHERE s.name = 'foreign_server:' || f.id || ':secret')";

fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Server> {
    Ok(Server {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: Kind::parse(&r.get::<_, String>(2)?),
        url: r.get(3)?,
        enabled: r.get(4)?,
        last_complete_at: r.get(5)?,
        last_attempt_at: r.get(6)?,
        last_error: r.get(7)?,
        items: r.get(8)?,
        has_secret: r.get(9)?,
    })
}

#[derive(Debug, Deserialize)]
pub struct ServerInput {
    pub name: String,
    pub kind: Kind,
    pub url: String,
    /// Empty string removes it; absent keeps it.
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl Store {
    pub fn foreign_servers(&self) -> Result<Vec<Server>, StoreError> {
        let mut st = self.conn().prepare(&format!(
            "SELECT {COLUMNS} FROM foreign_server f ORDER BY f.id"
        ))?;
        let rows = st.query_map([], from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn foreign_server(&self, id: i64) -> Result<Option<Server>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM foreign_server f WHERE f.id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    /// `Err(())` when the name is taken.
    pub fn save_foreign_server(
        &self,
        id: Option<i64>,
        i: &ServerInput,
    ) -> Result<Result<i64, ()>, StoreError> {
        let taken: bool = self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM foreign_server WHERE name = ?1 AND id IS NOT ?2)",
            params![i.name, id],
            |r| r.get(0),
        )?;
        if taken {
            return Ok(Err(()));
        }
        let id = match id {
            Some(id) => {
                // A new address or kind is a new source: its old history no longer counts.
                self.conn().execute(
                    "UPDATE foreign_server SET
                        last_complete_at = CASE WHEN url = ?3 AND kind = ?4 THEN last_complete_at END,
                        name = ?2, url = ?3, kind = ?4, enabled = ?5 WHERE id = ?1",
                    params![id, i.name, i.url, i.kind.as_str(), i.enabled],
                )?;
                id
            }
            None => {
                self.conn().execute(
                    "INSERT INTO foreign_server (name, kind, url, enabled, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![i.name, i.kind.as_str(), i.url, i.enabled, auth::now()],
                )?;
                self.conn().last_insert_rowid()
            }
        };
        match i.secret.as_deref() {
            Some("") => self.delete_secret(&secret_name(id))?,
            Some(s) => self.put_secret(&secret_name(id), s.as_bytes())?,
            None => {}
        }
        Ok(Ok(id))
    }

    pub fn delete_foreign_server(&self, id: i64) -> Result<bool, StoreError> {
        self.delete_secret(&secret_name(id))?;
        Ok(self
            .conn()
            .execute("DELETE FROM foreign_server WHERE id = ?1", [id])?
            == 1)
    }

    pub fn foreign_secret(&self, id: i64) -> Result<String, StoreError> {
        Ok(self
            .get_secret(&secret_name(id))?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default())
    }

    /// A complete fetch replaces the rows; a failure only records the attempt. `false`: the
    /// source has another address or kind by now, so the answer of `asked` says nothing about it
    /// and is dropped.
    pub fn record_sync(
        &self,
        asked: &Server,
        result: &Result<Vec<Watched>, String>,
    ) -> Result<bool, StoreError> {
        let id = asked.id;
        if !self
            .foreign_server(id)?
            .is_some_and(|now| now.url == asked.url && now.kind == asked.kind)
        {
            return Ok(false);
        }
        let now = auth::now();
        match result {
            Ok(items) => {
                let tx = self.conn().unchecked_transaction()?;
                let known: std::collections::HashMap<(String, String), i64> = {
                    let mut st = tx.prepare(
                        "SELECT imdb_id, user_name, watched_at FROM foreign_watched WHERE server_id = ?1",
                    )?;
                    let rows = st.query_map([id], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?;
                    rows.collect::<Result<_, _>>()?
                };
                tx.execute("DELETE FROM foreign_watched WHERE server_id = ?1", [id])?;
                for w in items {
                    let at = w.at.unwrap_or_else(|| {
                        known
                            .get(&(w.imdb.clone(), w.user.clone()))
                            .copied()
                            .unwrap_or(now)
                    });
                    tx.execute(
                        "INSERT INTO foreign_watched (server_id, imdb_id, user_name, watched_at)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT (server_id, imdb_id, user_name)
                         DO UPDATE SET watched_at = MAX(watched_at, excluded.watched_at)",
                        params![id, w.imdb, w.user, at],
                    )?;
                }
                tx.execute(
                    "UPDATE foreign_server SET last_complete_at = ?2, last_attempt_at = ?2,
                     last_error = NULL, items = ?3 WHERE id = ?1",
                    params![id, now, items.len() as i64],
                )?;
                tx.commit()?;
            }
            Err(e) => {
                self.conn().execute(
                    "UPDATE foreign_server SET last_attempt_at = ?2, last_error = ?3 WHERE id = ?1",
                    params![id, now, e],
                )?;
            }
        }
        Ok(true)
    }
}

/// Fetches one source and records the outcome. Blocking.
pub fn sync(state: &AppState, id: i64) -> Result<Value, String> {
    let (server, token) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok(s.foreign_server(id)?.map(|f| (s.foreign_secret(id), f)))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?
        .map(|(t, f)| (f, t))
        .ok_or("unknown history source")?;
    let token = token.map_err(|e| e.to_string())?;
    let result = fetch(state.net(), &server, &token);
    let stored = state
        .with_store(|s| s.record_sync(&server, &result))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    if !stored {
        // Saving the new address queued its own sync.
        let error = "the address changed during the fetch";
        return Ok(json!({ "server": server.name, "complete": false, "error": error }));
    }
    match result {
        Ok(items) => {
            let _ = symaira_core_log::default_logger().info(format!(
                "history {}: complete, {} watched movies",
                server.name,
                items.len()
            ));
            Ok(json!({ "server": server.name, "complete": true, "items": items.len() }))
        }
        Err(e) => {
            let _ = symaira_core_log::default_logger()
                .warn(format!("history {}: incomplete: {e}", server.name));
            Ok(json!({ "server": server.name, "complete": false, "error": e }))
        }
    }
}

/// Keeps one sync job per source pending; an earlier request moves it up.
pub fn enqueue_sync(state: &AppState, id: i64, delay: i64) {
    let run_at = auth::now() + delay;
    let _ = state.with_store(|s| -> Result<(), StoreError> {
        let moved = s.conn().execute(
            "UPDATE job SET run_after = MIN(run_after, ?1) WHERE kind = 'foreign' AND state = 'pending'
             AND json_extract(payload, '$.server_id') = ?2",
            params![run_at, id],
        )?;
        if moved == 0 {
            s.enqueue_job(
                "foreign",
                &format!("foreign:{id}:{run_at}"),
                &json!({ "server_id": id }),
                run_at,
            )?;
        }
        Ok(())
    });
    crate::jobs::wake(state);
}

/// At start: one sync per enabled source.
pub fn enqueue_all(state: &AppState) {
    let ids = state
        .with_store(|s| s.foreign_servers())
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    for f in ids.iter().filter(|f| f.enabled) {
        enqueue_sync(state, f.id, 0);
    }
}

// HTTP --------------------------------------------------------------------------------------

fn validate(i: &mut ServerInput) -> Result<(), ApiError> {
    i.name = api::clean_name(&i.name, 80)?;
    i.url = api::clean_http_url(&i.url)?;
    Ok(())
}

fn existing(state: &AppState, key: &str) -> Result<Server, ApiError> {
    let id = api::parse_id(key)?;
    state
        .with_store(|s| s.foreign_server(id))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let servers = state
        .with_store(|s| s.foreign_servers())?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "foreign_servers": servers })))
}

async fn save(state: AppState, id: Option<i64>, mut body: ServerInput) -> Result<Server, ApiError> {
    validate(&mut body)?;
    let saved = state
        .with_store(|s| s.save_foreign_server(id, &body))?
        .map_err(ApiError::internal)?
        .map_err(|()| ApiError::conflict("name_taken", "this name is already in use"))?;
    if body.enabled {
        enqueue_sync(&state, saved, 0);
    }
    state
        .with_store(|s| s.foreign_server(saved))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)
}

pub(crate) async fn create(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<ServerInput>,
) -> Result<Response, ApiError> {
    let f = save(state, None, body).await?;
    Ok((StatusCode::CREATED, api::ok(json!({ "foreign_server": f }))).into_response())
}

pub(crate) async fn update(
    State(state): State<AppState>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<ServerInput>,
) -> Result<Json<Value>, ApiError> {
    let id = existing(&state, &key)?.id;
    let f = save(state, Some(id), body).await?;
    Ok(api::ok(json!({ "foreign_server": f })))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = existing(&state, &key)?.id;
    state
        .with_store(|s| s.delete_foreign_server(id))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/foreign-servers/{id}/sync`: tests the connection and fetches the history now.
pub(crate) async fn sync_now(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let server = existing(&state, &key)?;
    let worker = state.clone();
    let out = tokio::task::spawn_blocking(move || {
        let token = worker
            .with_store(|s| s.foreign_secret(server.id))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let version = test(worker.net(), &server, &token);
        let synced = sync(&worker, server.id);
        (version, synced)
    })
    .await
    .map_err(ApiError::internal)?;
    let server = existing(&state, &key)?;
    Ok(api::ok(json!({
        "version": out.0.as_ref().ok(),
        "test_error": out.0.err(),
        "sync": out.1.unwrap_or_else(|e| json!({ "error": e })),
        "foreign_server": server,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::NetError;
    use std::sync::Mutex;

    #[test]
    fn iso_dates_and_imdb_ids() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso("2026-11-09T12:34:56.1234567Z"),
            Some(1_794_227_696)
        );
        assert_eq!(parse_iso("2026-11-09T13:34:56+01:00"), Some(1_794_227_696));
        assert_eq!(parse_iso("2000-02-29T00:00:00.0000000Z"), Some(951_782_400));
        assert_eq!(parse_iso("09.11.2026"), None);
        assert_eq!(imdb_id("imdb://tt1254207").as_deref(), Some("tt1254207"));
        assert_eq!(imdb_id("tmdb://10378"), None);
        assert_eq!(imdb_id("tt12"), None);
    }

    /// Answers by path; records requests.
    struct Fake {
        pages: Vec<(&'static str, Option<&'static str>, u16, String)>,
        seen: Mutex<Vec<String>>,
    }

    impl Net for Fake {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            let start = r
                .param("StartIndex")
                .or(r.param("X-Plex-Container-Start"))
                .map(str::to_owned);
            self.seen.lock().unwrap().push(r.url.clone());
            let hit = self.pages.iter().find(|(p, s, _, _)| {
                r.url.ends_with(p) && (s.is_none() || s.map(str::to_owned) == start)
            });
            match hit {
                Some((_, _, status, body)) => Ok(Reply {
                    status: *status,
                    headers: Vec::new(),
                    body: body.clone().into_bytes(),
                }),
                None => Ok(Reply {
                    status: 404,
                    headers: Vec::new(),
                    body: Vec::new(),
                }),
            }
        }
    }

    fn server(kind: Kind) -> Server {
        Server {
            id: 1,
            name: "X".into(),
            kind,
            url: "http://x".into(),
            enabled: true,
            last_complete_at: None,
            last_attempt_at: None,
            last_error: None,
            items: 0,
            has_secret: true,
        }
    }

    /// A server that answers every request with the same page out of `total`.
    struct SamePage {
        asked: Mutex<usize>,
        page: Value,
        total: u64,
    }

    impl Net for SamePage {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            let mut asked = self.asked.lock().unwrap();
            *asked += 1;
            assert!(*asked < 20_000, "still asking");
            let (page, total) = (&self.page, self.total);
            let body = if r.url.ends_with("/Users") {
                json!([{"Id": "a", "Name": "Daniel"}])
            } else if r.url.ends_with("/library/sections") {
                json!({"MediaContainer": {"Directory": [{"type": "movie", "key": "1"}]}})
            } else {
                json!({"Items": page, "TotalRecordCount": total,
                       "MediaContainer": {"Metadata": page, "totalSize": total}})
            };
            Ok(Reply {
                status: 200,
                headers: Vec::new(),
                body: body.to_string().into_bytes(),
            })
        }
    }

    /// One more film on every page, or more entries on the last page than any library has.
    #[test]
    fn a_list_without_an_end_is_given_up() {
        let film = json!({"viewCount": 1, "Guid": [{"id": "imdb://tt1254207"}],
                          "ProviderIds": {"Imdb": "tt1254207"}});
        let huge = vec![0; MAX_ITEMS + 1];
        for (page, total) in [(json!([film]), u64::MAX), (json!(huge), huge.len() as u64)] {
            for kind in [Kind::Plex, Kind::Jellyfin] {
                let net = SamePage {
                    asked: Mutex::default(),
                    page: page.clone(),
                    total,
                };
                let err = fetch(&net, &server(kind), "t").unwrap_err();
                assert!(err.contains("does not end"), "{err}");
            }
        }
    }

    #[test]
    fn jellyfin_pages_every_user_and_a_short_page_is_incomplete() {
        let users = r#"[{"Id":"a","Name":"Daniel"},{"Id":"b","Name":"Ida"}]"#.to_owned();
        let played = r#"{"Items":[{"ProviderIds":{"Imdb":"tt1254207"},"UserData":{"LastPlayedDate":"2026-11-08T20:00:00.0000000Z","Played":true}},{"ProviderIds":{"Tmdb":"1"},"UserData":{}}],"TotalRecordCount":2}"#.to_owned();
        let none = r#"{"Items":[],"TotalRecordCount":0}"#.to_owned();
        let net = Fake {
            pages: vec![
                ("/Users", None, 200, users.clone()),
                ("/Users/a/Items", None, 200, played),
                ("/Users/b/Items", None, 200, none),
            ],
            seen: Mutex::new(Vec::new()),
        };
        let got = fetch(&net, &server(Kind::Jellyfin), "t").unwrap();
        assert_eq!(
            got,
            vec![Watched {
                imdb: "tt1254207".into(),
                user: "Daniel".into(),
                at: parse_iso("2026-11-08T20:00:00Z")
            }]
        );
        // The server claims 3 items but the second page is empty: not complete.
        let short = Fake {
            pages: vec![
                ("/Users", None, 200, r#"[{"Id":"a","Name":"Daniel"}]"#.into()),
                (
                    "/Users/a/Items",
                    Some("0"),
                    200,
                    r#"{"Items":[{"ProviderIds":{"Imdb":"tt1254207"},"UserData":{}}],"TotalRecordCount":3}"#.into(),
                ),
                ("/Users/a/Items", Some("1"), 200, r#"{"Items":[],"TotalRecordCount":3}"#.into()),
            ],
            seen: Mutex::new(Vec::new()),
        };
        let err = fetch(&short, &server(Kind::Emby), "t").unwrap_err();
        assert_eq!(err, "user Daniel: 1 of 3 items delivered");
        let unauthorized = Fake {
            pages: vec![("/Users", None, 401, String::new())],
            seen: Mutex::new(Vec::new()),
        };
        assert!(
            fetch(&unauthorized, &server(Kind::Jellyfin), "t")
                .unwrap_err()
                .contains("credentials rejected")
        );
    }

    #[test]
    fn plex_reads_movie_sections_with_guids() {
        let sections = r#"{"MediaContainer":{"Directory":[{"key":"1","type":"movie"},{"key":"2","type":"show"}]}}"#;
        let movies = r#"{"MediaContainer":{"totalSize":3,"Metadata":[
            {"viewCount":2,"lastViewedAt":1794000000,"Guid":[{"id":"tmdb://10378"},{"id":"imdb://tt1254207"}]},
            {"lastViewedAt":1794000001,"Guid":[{"id":"imdb://tt1727587"}]},
            {"viewCount":1,"lastViewedAt":1794000002}]}}"#;
        let net = Fake {
            pages: vec![
                ("/library/sections", None, 200, sections.into()),
                ("/library/sections/1/all", None, 200, movies.into()),
            ],
            seen: Mutex::new(Vec::new()),
        };
        let got = fetch(&net, &server(Kind::Plex), "t").unwrap();
        assert_eq!(
            got,
            vec![Watched {
                imdb: "tt1254207".into(),
                user: "plex".into(),
                at: Some(1_794_000_000)
            }]
        );
        assert!(
            !net.seen
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("/sections/2/"))
        );
    }

    #[test]
    fn only_a_complete_fetch_replaces_rows_and_moves_the_time() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let input = ServerInput {
            name: "Jellyfin".into(),
            kind: Kind::Jellyfin,
            url: "http://j".into(),
            secret: Some("tok".into()),
            enabled: true,
        };
        let id = s.save_foreign_server(None, &input).unwrap().unwrap();
        let w = |imdb: &str, at: Option<i64>| Watched {
            imdb: imdb.into(),
            user: "Daniel".into(),
            at,
        };
        let asked = s.foreign_server(id).unwrap().unwrap();
        let both = Ok(vec![w("tt0000001", Some(5)), w("tt0000002", None)]);
        assert!(s.record_sync(&asked, &both).unwrap());
        let undated = |s: &Store| -> i64 {
            s.conn()
                .query_row(
                    "SELECT watched_at FROM foreign_watched WHERE imdb_id = 'tt0000002'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        // No date: first seen now, and it stays at that moment on later syncs.
        let first_seen = undated(&s);
        assert!(first_seen > 1_700_000_000);
        s.conn()
            .execute(
                "UPDATE foreign_watched SET watched_at = 42 WHERE imdb_id = 'tt0000002'",
                [],
            )
            .unwrap();
        assert!(s.record_sync(&asked, &both).unwrap());
        assert_eq!(undated(&s), 42);
        let first = s.foreign_server(id).unwrap().unwrap();
        assert_eq!(first.items, 2);
        assert!(first.last_complete_at.is_some());
        s.conn()
            .execute("UPDATE foreign_server SET last_complete_at = 100", [])
            .unwrap();
        assert!(s.record_sync(&asked, &Err("HTTP 500".into())).unwrap());
        let after = s.foreign_server(id).unwrap().unwrap();
        assert_eq!(after.last_complete_at, Some(100));
        assert_eq!(after.last_error.as_deref(), Some("HTTP 500"));
        let rows: i64 = s
            .conn()
            .query_row("SELECT COUNT(*) FROM foreign_watched", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
        // A new address starts without a complete history.
        let moved = ServerInput {
            url: "http://other".into(),
            secret: None,
            ..input
        };
        s.save_foreign_server(Some(id), &moved).unwrap().unwrap();
        assert_eq!(
            s.foreign_server(id).unwrap().unwrap().last_complete_at,
            None
        );
        assert_eq!(s.foreign_secret(id).unwrap(), "tok");
        // An answer that was still under way from the old one changes nothing (#75).
        for late in [&both, &Err("HTTP 500".into())] {
            assert!(!s.record_sync(&asked, late).unwrap());
        }
        let now = s.foreign_server(id).unwrap().unwrap();
        assert_eq!(
            (now.last_complete_at, now.last_error),
            (None, after.last_error)
        );
    }
}
