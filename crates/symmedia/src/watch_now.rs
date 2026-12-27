//! Watch now (D108): a film or an episode that is not in the library yet plays within about a
//! minute, without keeping it. "Jetzt schauen" makes a wish marked `watch_now` (a film, or one
//! episode of a series), searches at once and hands only Usenet releases to the built-in
//! engine, which fetches the first article of each file and then what the player reads (an
//! on-demand job). It plays through the provisional row of D99. "Behalten" clears the mark: the job completes and imports like any wish.
//! "Entfernen", or a day without anyone watching, stops the download and deletes what it
//! fetched.

use axum::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use symmedia_domain::permissions::{Permission, RequestKind};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::downloads::ClientKind;
use crate::server::AppState;
use crate::store::StoreError;
use crate::wanted::Conflict;

/// An unkept film goes this long after its wish and the last playback, whichever is later.
const KEEP_UNWATCHED: i64 = 24 * 3600;

/// Whether this server can watch now: the built-in Usenet engine is the Usenet client used
/// first, a news server and a Usenet indexer are enabled.
pub fn available(state: &AppState) -> bool {
    state
        .with_store(|s| -> Result<bool, StoreError> {
            let engine_first = s
                .download_clients()?
                .into_iter()
                .filter(|c| c.enabled && c.kind.protocol() == "usenet")
                .min_by_key(|c| (c.priority, c.id))
                .is_some_and(|c| c.kind == ClientKind::Usenet);
            if !engine_first || !s.usenet_servers()?.iter().any(|u| u.enabled) {
                return Ok(false);
            }
            Ok(s.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM indexer WHERE enabled AND protocol = 'newznab')",
                [],
                |r| r.get(0),
            )?)
        })
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false)
}

/// Whether a wish was made only to watch it now.
pub fn is_watch_now(state: &AppState, wanted_id: i64) -> bool {
    state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT watch_now FROM wanted WHERE id = ?1",
                    [wanted_id],
                    |r| r.get::<_, bool>(0),
                )
                .optional()
        })
        .ok()
        .and_then(Result::ok)
        .flatten()
        .unwrap_or(false)
}

/// The unkept watch-now wishes of single episodes of a series: episode and wish.
pub fn open_episodes(state: &AppState, title_id: i64) -> Vec<(i64, i64)> {
    state
        .with_store(|s| -> Result<Vec<(i64, i64)>, StoreError> {
            let mut st = s.conn().prepare(
                "SELECT e.id, w.id FROM title t
                 JOIN wanted w ON w.tvmaze_id = t.tvmaze_id AND w.kind = 'series'
                 JOIN episode e ON e.title_id = t.id
                     AND e.season = json_extract(w.scope, '$.season')
                     AND e.number = json_extract(w.scope, '$.episode')
                 WHERE t.id = ?1 AND w.watch_now AND w.state IN ('monitored', 'downloading')
                 ORDER BY w.id",
            )?;
            let rows = st
                .query_map([title_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            Ok(rows)
        })
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

/// The unkept watch-now wish of a film, for its page: "keep" or "remove".
pub fn open_for_title(state: &AppState, title_id: i64) -> Option<i64> {
    state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT id FROM wanted WHERE title_id = ?1 AND watch_now AND kind = 'movie'
                     AND state IN ('monitored', 'downloading') ORDER BY id DESC LIMIT 1",
                    [title_id],
                    |r| r.get(0),
                )
                .optional()
        })
        .ok()
        .and_then(Result::ok)
        .flatten()
}

/// After the hand-over of a watch-now wish: fetch only what is watched and prepare it now
/// rather than at the next download poll.
pub fn started(state: &AppState, download_id: i64, client_ref: &str, wanted_id: i64) {
    if let Err(e) = crate::usenet_engine::set_on_demand(state, client_ref, true) {
        let _ = symaira_core_log::default_logger()
            .info(format!("download {download_id}: watch now: {e}"));
    }
    crate::usenet_stream::start(state, download_id, wanted_id);
}

#[derive(Deserialize)]
pub(crate) struct WatchNow {
    /// Named like a wish (`POST /api/v1/wanted`); without it, `tvmaze_id` says a series.
    kind: Option<RequestKind>,
    wikidata_id: Option<String>,
    tvmaze_id: Option<i64>,
    season: Option<u32>,
    episode: Option<u32>,
}

/// The wishes watch now can follow: films and single episodes.
pub(crate) const FOLLOWABLE: &str =
    "(kind = 'movie' OR (kind = 'series' AND json_extract(scope, '$.episode') IS NOT NULL))";

/// `POST /api/v1/watch-now`: wishes a film or one episode to watch it now; answers with the
/// wish to follow. One already wished is followed as it is (it plays early under D99 too); an
/// episode that only a wider wish covers (a season, the series) is a conflict.
pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<WatchNow>,
) -> Result<Response, ApiError> {
    let kind = body.kind.unwrap_or(match body.tvmaze_id {
        Some(_) => RequestKind::Series,
        None => RequestKind::Movie,
    });
    if kind == RequestKind::Book {
        return Err(ApiError::invalid("only films and episodes play right away"));
    }
    // People only, with the right to wish it without approval: watching cannot wait.
    let (right, auto) = crate::wanted::rights_for(kind);
    if caller.agent_key.is_some() || !caller.effective.has(right) || !caller.effective.has(auto) {
        return Err(ApiError::forbidden());
    }
    if kind == RequestKind::Series && (body.season.is_none() || body.episode.is_none()) {
        return Err(ApiError::invalid(
            "watching a series now takes one episode: season and episode",
        ));
    }
    if !available(&state) {
        return Err(ApiError::conflict(
            "watch_now_unavailable",
            "watching now needs the built-in Usenet engine, a news server and a Usenet indexer",
        ));
    }
    let mut title = crate::wanted::lookup(
        &state,
        kind,
        body.wikidata_id,
        body.tvmaze_id,
        None,
        body.season,
        body.episode,
    )
    .await?;
    let account = caller.account.id;
    let created = state.with_store(|s| -> Result<(i64, bool), ApiError> {
        crate::wanted::bind_series_library(s, &mut title, &caller.effective.libraries)?;
        if let Err(next_at) =
            crate::wanted::check_quota(s, &caller.effective, account, kind, auth::now())
                .map_err(ApiError::internal)?
        {
            return Err(crate::wanted::quota_reached(next_at));
        }
        match s
            .create_wish(&title, "", account, true, None)
            .map_err(ApiError::internal)?
        {
            Ok((_, Some(id))) => {
                s.conn()
                    .execute("UPDATE wanted SET watch_now = 1 WHERE id = ?1", [id])
                    .map_err(|e| ApiError::internal(StoreError::from(e)))?;
                Ok((id, true))
            }
            Ok((_, None)) => Err(ApiError::internal("wish was not executed")),
            Err(Conflict::Wanted) => {
                let id: Option<i64> = s
                    .conn()
                    .query_row(
                        "SELECT id FROM wanted WHERE state IN ('monitored', 'downloading')
                         AND replacement IS NULL
                         AND ((?1 = 'movie' AND kind = 'movie' AND wikidata_id = ?2)
                           OR (?1 = 'series' AND kind = 'series' AND tvmaze_id = ?3
                               AND json_extract(scope, '$.season') = ?4
                               AND json_extract(scope, '$.episode') = ?5))
                         ORDER BY id DESC LIMIT 1",
                        params![
                            if kind == RequestKind::Series {
                                "series"
                            } else {
                                "movie"
                            },
                            title.wikidata_id,
                            title.tvmaze_id,
                            body.season,
                            body.episode
                        ],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| ApiError::internal(StoreError::from(e)))?;
                id.map(|id| (id, false))
                    .ok_or_else(|| Conflict::Wanted.error())
            }
            Err(c) => Err(c.error()),
        }
    })??;
    let (id, new) = created;
    if new {
        crate::status::emit(
            &state,
            "proposal",
            json!({ "kind": "wanted", "auto": true, "watch_now": true }),
        );
        crate::indexers::enqueue_search(&state, id);
    }
    let status = status_of(&state, id)?.ok_or_else(ApiError::not_found)?;
    Ok((StatusCode::CREATED, api::ok(status)).into_response())
}

/// Where a watch-now wish stands:
/// `searching` → `not_found` or `loading` → `ready` (with `file_id`) or `failed` (`reason`);
/// `gone` once it was removed or ended without the film. `kept` says whether it stays.
pub fn status_of(state: &AppState, wanted_id: i64) -> Result<Option<Value>, ApiError> {
    // The search records its time before it hands the release over: "not found" only once
    // its job is through.
    type Row = (String, bool, Option<i64>, bool);
    let row: Option<Row> = state
        .with_store(|s| {
            s.conn()
                .query_row(
                    &format!(
                        "SELECT state, watch_now, title_id,
                            coalesce(last_search_at >= created_at, 0) AND NOT EXISTS (
                                SELECT 1 FROM job WHERE kind = 'search' AND key = ?2
                                AND state IN ('pending', 'leased'))
                         FROM wanted WHERE id = ?1 AND {FOLLOWABLE}"
                    ),
                    params![wanted_id, crate::indexers::search_key(wanted_id)],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))?;
    let Some((wish, watch_now, title_id, searched)) = row else {
        return Ok(None);
    };
    type Active = (i64, f64, Option<i64>, Option<i64>);
    let active: Option<Active> = state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT d.id, d.progress, f.id, f.title_id FROM download d
                     LEFT JOIN media_file f ON f.stream_download_id = d.id
                     WHERE d.wanted_id = ?1 AND d.state IN ('queued', 'downloading')
                     ORDER BY d.id DESC LIMIT 1",
                    [wanted_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))?;
    let mut out = json!({ "wanted_id": wanted_id, "kept": !watch_now, "title_id": title_id });
    let stage = match (wish.as_str(), active) {
        ("cancelled", _) => "gone",
        // Imported: it is in the library now; an episode names its file.
        ("available", _) => {
            if let Some(file) = episode_file(state, wanted_id)? {
                out["file_id"] = json!(file);
            }
            "ready"
        }
        (_, Some((download, progress, file, file_title))) => {
            out["download_id"] = json!(download);
            out["progress"] = json!(progress);
            if let Some(file) = file {
                out["file_id"] = json!(file);
                if file_title.is_some() {
                    out["title_id"] = json!(file_title);
                }
                "ready"
            } else if let Some(reason) = state.streams().failure(download) {
                out["reason"] = json!(reason);
                "failed"
            } else {
                "loading"
            }
        }
        _ if searched => "not_found",
        _ => "searching",
    };
    out["state"] = json!(stage);
    Ok(Some(out))
}

/// The library file of a single-episode wish.
fn episode_file(state: &AppState, wanted_id: i64) -> Result<Option<i64>, ApiError> {
    state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT f.id FROM wanted w
                     JOIN title t ON t.tvmaze_id = w.tvmaze_id
                     JOIN episode e ON e.title_id = t.id
                         AND e.season = json_extract(w.scope, '$.season')
                         AND e.number = json_extract(w.scope, '$.episode')
                     JOIN media_file f ON f.episode_id = e.id AND f.stream_download_id IS NULL
                     WHERE w.id = ?1 ORDER BY f.id LIMIT 1",
                    [wanted_id],
                    |r| r.get(0),
                )
                .optional()
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))
}

fn wish_owner(state: &AppState, wanted_id: i64) -> Result<Option<Option<i64>>, ApiError> {
    state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT account_id FROM wanted WHERE id = ?1",
                    [wanted_id],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))
}

/// The wish's own account or someone who decides wishes.
fn may_change(caller: &Caller, owner: Option<i64>) -> bool {
    caller.agent_key.is_none()
        && (owner == Some(caller.account.id) || caller.effective.has(Permission::Approve))
}

/// `GET /api/v1/watch-now/{id}`.
pub(crate) async fn show(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    let status = status_of(&state, id)?.ok_or_else(ApiError::not_found)?;
    Ok(api::ok(status).into_response())
}

/// `POST /api/v1/watch-now/{id}/keep`: the film stays; the download completes and imports.
pub(crate) async fn keep(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    let owner = wish_owner(&state, id)?.ok_or_else(ApiError::not_found)?;
    if !may_change(&caller, owner) {
        return Err(ApiError::forbidden());
    }
    let refs: Vec<String> = state
        .with_store(|s| -> Result<Vec<String>, StoreError> {
            s.conn().execute(
                "UPDATE wanted SET watch_now = 0, updated_at = ?2 WHERE id = ?1",
                params![id, auth::now()],
            )?;
            let mut st = s.conn().prepare(
                "SELECT d.client_ref FROM download d JOIN download_client c ON c.id = d.client_id
                 WHERE d.wanted_id = ?1 AND c.kind = 'usenet'
                   AND d.state IN ('queued', 'downloading')",
            )?;
            let refs = st
                .query_map([id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(refs)
        })?
        .map_err(ApiError::internal)?;
    for r in refs {
        let _ = crate::usenet_engine::set_on_demand(&state, &r, false);
    }
    let status = status_of(&state, id)?.ok_or_else(ApiError::not_found)?;
    Ok(api::ok(status).into_response())
}

/// `DELETE /api/v1/watch-now/{id}`: stops the download and deletes what it fetched; only while
/// the film was not kept.
pub(crate) async fn remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    let owner = wish_owner(&state, id)?.ok_or_else(ApiError::not_found)?;
    if !may_change(&caller, owner) {
        return Err(ApiError::forbidden());
    }
    if !is_watch_now(&state, id) {
        return Err(ApiError::conflict(
            "watch_now_kept",
            "the film is kept; remove it from the library instead",
        ));
    }
    tokio::task::spawn_blocking(move || discard(&state, id))
        .await
        .map_err(ApiError::internal)??;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops the downloads of an unkept watch-now wish with their files and closes the wish.
fn discard(state: &AppState, wanted_id: i64) -> Result<(), ApiError> {
    let downloads: Vec<i64> = state
        .with_store(|s| -> Result<Vec<i64>, StoreError> {
            let mut st = s.conn().prepare(
                "SELECT id FROM download WHERE wanted_id = ?1 AND state IN ('queued', 'downloading')",
            )?;
            let ids = st
                .query_map([wanted_id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(ids)
        })?
        .map_err(ApiError::internal)?;
    for d in downloads {
        crate::downloads::stop(state, d, true, "cancelled")?;
    }
    state
        .with_store(|s| {
            s.conn().execute(
                "UPDATE wanted SET state = 'cancelled', updated_at = ?2
                 WHERE id = ?1 AND watch_now AND state IN ('monitored', 'downloading')",
                params![wanted_id, auth::now()],
            )
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))?;
    Ok(())
}

/// After each download poll: unkept films nobody watched for a day go.
pub fn expire(state: &AppState) {
    let cutoff = auth::now() - KEEP_UNWATCHED;
    let stale: Vec<i64> = state
        .with_store(|s| -> Result<Vec<i64>, StoreError> {
            let mut st = s.conn().prepare(
                "SELECT w.id FROM wanted w
                 WHERE w.watch_now AND w.state IN ('monitored', 'downloading') AND w.created_at < ?1
                   AND NOT EXISTS (
                       SELECT 1 FROM download d JOIN media_file f ON f.stream_download_id = d.id
                       WHERE d.wanted_id = w.id AND (
                           EXISTS (SELECT 1 FROM play_session p
                                   WHERE p.file_id = f.id AND p.last_seen_at >= ?1)
                           OR EXISTS (SELECT 1 FROM progress g
                                      WHERE g.file_id = f.id AND g.updated_at >= ?1)))",
            )?;
            let ids = st
                .query_map([cutoff], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(ids)
        })
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    for id in stale {
        if let Err(e) = discard(state, id) {
            let _ = symaira_core_log::default_logger()
                .info(format!("watch now {id}: not removed: {}", e.code()));
        }
    }
}
