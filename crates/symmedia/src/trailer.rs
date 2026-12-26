//! The trailer of a film or series whose Wikidata item names none (D105). The Apple TV's
//! YouTube app opens only a concrete video, never a search, so the trailer button needs a
//! video id: TMDB lists the videos of a title. Cached per title; display only, agents get
//! nothing from TMDB (ADR 0006).

use std::time::Duration;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, State};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::artwork::{Failure, path_safe, tmdb_get, tmdb_language, tmdb_request};
use crate::auth;
use crate::net::Net;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// A found trailer stays a month, "none" a week, a failed lookup an hour.
const FOUND_SECS: i64 = 30 * 24 * 3600;
const NONE_SECS: i64 = 7 * 24 * 3600;
const RETRY_SECS: i64 = 3600;
/// The button waits this long; a slower TMDB fills the cache for the next view.
const WAIT: Duration = Duration::from_secs(8);

/// YouTube video ids are 11 characters of the URL-safe alphabet.
pub(crate) fn youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn watch_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

impl Store {
    /// The cached answer while fresh: `Some(None)` means TMDB knows no trailer.
    fn cached_trailer(&self, kind: &str, qid: &str) -> Result<Option<Option<String>>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT youtube_id FROM tmdb_trailer
                 WHERE kind = ?1 AND wikidata_id = ?2 AND refresh_at > ?3",
                params![kind, qid, auth::now()],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn put_trailer(
        &self,
        kind: &str,
        qid: &str,
        id: Option<&str>,
        again: i64,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO tmdb_trailer (kind, wikidata_id, youtube_id, refresh_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (kind, wikidata_id) DO UPDATE SET
                 youtube_id = excluded.youtube_id, refresh_at = excluded.refresh_at",
            params![kind, qid, id, auth::now() + again],
        )?;
        Ok(())
    }

    /// The IMDb id a library title of this Wikidata item carries: TMDB finds more by it.
    fn imdb_of(&self, qid: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT imdb_id FROM title WHERE wikidata_id = ?1 AND imdb_id IS NOT NULL LIMIT 1",
                [qid],
                |r| r.get(0),
            )
            .optional()?)
    }
}

/// Asks TMDB for the title's videos and picks a YouTube trailer: one in the server language
/// before English before others, a trailer before a teaser, an official one before others.
fn lookup(
    net: &dyn Net,
    key: &str,
    language: &str,
    series: bool,
    qid: &str,
    imdb: Option<&str>,
) -> Result<Option<String>, Failure> {
    let (list, class) = if series {
        ("tv_results", "tv")
    } else {
        ("movie_results", "movie")
    };
    let mut found = None;
    for (id, source) in [(imdb, "imdb_id"), (Some(qid), "wikidata_id")] {
        let Some(id) = id.filter(|i| path_safe(i)) else {
            continue;
        };
        let request = tmdb_request(&format!("/find/{id}"), key).query("external_source", source);
        if let Some(body) = tmdb_get(net, &request, key)?
            && let Some(tmdb) = body[list][0]["id"].as_i64()
        {
            found = Some(tmdb);
            break;
        }
    }
    let Some(tmdb) = found else {
        return Ok(None);
    };
    let tag = tmdb_language(language);
    let short = tag.split('-').next().unwrap_or("en").to_owned();
    let request = tmdb_request(&format!("/{class}/{tmdb}/videos"), key)
        .query("language", tag)
        .query("include_video_language", format!("{short},en,null"));
    let Some(body) = tmdb_get(net, &request, key)? else {
        return Ok(None);
    };
    let best = body["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["site"].as_str() == Some("YouTube"))
        .filter_map(|v| {
            let id = v["key"].as_str().filter(|k| youtube_id(k))?;
            let kind = match v["type"].as_str()? {
                "Trailer" => 0,
                "Teaser" => 1,
                _ => return None,
            };
            let lang = match v["iso_639_1"].as_str() {
                Some(l) if l == short => 0,
                Some("en") => 1,
                _ => 2,
            };
            let official = u8::from(v["official"].as_bool() != Some(true));
            Some(((lang, kind, official), id.to_owned()))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, id)| id);
    Ok(best)
}

/// The trailer from the cache or TMDB; `None` without a key, when TMDB knows none or fails.
/// Blocking.
pub(crate) fn find(state: &AppState, series: bool, qid: &str) -> Option<String> {
    let kind = if series { "series" } else { "movie" };
    if let Ok(Some(cached)) = state.db(|s| s.cached_trailer(kind, qid)) {
        return cached;
    }
    let key = state.db(|s| Ok(s.tmdb_key())).ok().flatten()?;
    let language = state.db(|s| s.language()).unwrap_or_else(|_| "en".into());
    let imdb = state.db(|s| s.imdb_of(qid)).ok().flatten();
    let (id, again) = match lookup(state.net(), &key, &language, series, qid, imdb.as_deref()) {
        Ok(Some(id)) => (Some(id), FOUND_SECS),
        Ok(None) => (None, NONE_SECS),
        Err(Failure::Transient(e) | Failure::Rejected(e)) => {
            let _ = symaira_core_log::default_logger().warn(format!("trailer {qid}: {e}"));
            (None, RETRY_SECS)
        }
    };
    let _ = state.db(|s| s.put_trailer(kind, qid, id.as_deref(), again));
    id
}

/// The trailer for a page that does not wait: what the cache knows, else `None` while the
/// lookup fills the cache for the next view.
pub(crate) fn known(state: &AppState, series: bool, qid: &str) -> Option<String> {
    let kind = if series { "series" } else { "movie" };
    if let Ok(Some(cached)) = state.db(|s| s.cached_trailer(kind, qid)) {
        return cached;
    }
    let (state, qid) = (state.clone(), qid.to_owned());
    tokio::task::spawn_blocking(move || find(&state, series, &qid));
    None
}

/// The search the web and the apps open where nobody names a video (D102).
pub(crate) fn search_url(name: &str, year: Option<i32>) -> String {
    let year = year.map(|y| format!(" {y}")).unwrap_or_default();
    format!(
        "https://www.youtube.com/results?search_query={}",
        crate::access::encode_component(&format!("{name}{year} Trailer"))
    )
}

#[derive(Deserialize)]
pub(crate) struct TrailerQuery {
    kind: String,
    wikidata_id: String,
}

/// `GET /api/v1/trailer?kind=movie|series&wikidata_id=`: `{"trailer": {"youtube_id", "url"}}`
/// or `{"trailer": null}`. For library titles and Discover previews alike.
pub(crate) async fn get_trailer(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<TrailerQuery>,
) -> Result<Json<Value>, ApiError> {
    let series = match query.kind.as_str() {
        "movie" => false,
        "series" => true,
        _ => return Err(ApiError::invalid("kind must be movie or series")),
    };
    if !crate::catalog_api::is_qid(&query.wikidata_id) {
        return Err(ApiError::invalid("wikidata_id must be a Wikidata id"));
    }
    // TMDB is display only (ADR 0006).
    if caller.agent_key.is_some() {
        return Ok(api::ok(json!({ "trailer": null })));
    }
    let qid = query.wikidata_id;
    let job = tokio::task::spawn_blocking(move || find(&state, series, &qid));
    let id = match tokio::time::timeout(WAIT, job).await {
        Ok(Ok(id)) => id,
        _ => None,
    };
    let trailer = id.map(|id| json!({ "youtube_id": id, "url": watch_url(&id) }));
    Ok(api::ok(json!({ "trailer": trailer })))
}
