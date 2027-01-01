//! Watch now (D108): a film or an episode that is not in the library yet plays within about a
//! minute, without keeping it. "Jetzt schauen" makes a wish marked `watch_now` (a film, or one
//! episode of a series), searches at once and hands only Usenet releases to the built-in
//! engine, which fetches the first article of each file and then what the player reads (an
//! on-demand job). It plays through the provisional row of D99. "Behalten" clears the mark: the
//! job completes and imports like any wish. "Entfernen", or a day without anyone watching, stops
//! the download and deletes what it fetched.
//!
//! What is wished already is watched the same way and stays (`watch_keep`): a film or an episode
//! through its own wish, an episode that only a wider wish covers (a season, the series) through
//! one of its own beside it. Once it plays, or nothing does, the mark goes.

use axum::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use symmedia_domain::permissions::{Libraries, Permission, RequestKind};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::downloads::ClientKind;
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::wanted::{Conflict, WishTitle};

/// An unkept film goes this long after the press, its last version or the last playback,
/// whichever is later.
const KEEP_UNWATCHED: i64 = 24 * 3600;
/// A wish searched for within this time is not searched for again by a press.
const JUST_SEARCHED: i64 = 5 * 60;
/// Versions one watch-now wish tries at most.
pub const MAX_ATTEMPTS: i64 = 6;

/// SQL over `release_decision`: its indexer allows streaming (D136). Of an indexer that was
/// deleted nobody can tell any more, so its releases only download.
pub(crate) const STREAMABLE: &str = "EXISTS (SELECT 1 FROM indexer ix
     WHERE ix.id = release_decision.indexer_id AND ix.streaming)";

/// SQL over `release_decision`: a release this watch-now wish has not tried and may still try
/// (`?1` the wish).
pub(crate) fn untried() -> String {
    format!(
        "{STREAMABLE} AND NOT EXISTS (SELECT 1 FROM download x WHERE x.wanted_id = ?1
             AND x.name = release_decision.name)
         AND (SELECT COUNT(*) FROM download x WHERE x.wanted_id = ?1) < {MAX_ATTEMPTS}"
    )
}

/// Whether the release of a decision may play while it downloads; otherwise it only downloads
/// (D136).
pub(crate) fn may_stream(state: &AppState, decision_id: Option<i64>) -> bool {
    let sql =
        format!("SELECT EXISTS (SELECT 1 FROM release_decision WHERE id = ?1 AND {STREAMABLE})");
    let read = |s: &mut Store| s.conn().query_row(&sql, [decision_id], |r| r.get(0));
    matches!(state.with_store(read), Ok(Ok(true)))
}

/// [`next_version_held`] under the hand-over lock.
pub fn next_version(state: &AppState, download_id: i64, reason: &str) -> bool {
    let Ok(_guard) = state.handover.lock() else {
        return false;
    };
    next_version_held(state, download_id, reason)
}

/// The version a watch-now download runs cannot play: it goes with its files, and the next
/// best accepted release of the same search run that was not tried goes to the engine.
/// Nothing is blocked, a normal wish may still take it. With no version left the download
/// stays failed with `reason`. `false` when the download is not one of an unkept watch-now
/// wish; the caller holds the hand-over lock.
pub(crate) fn next_version_held(state: &AppState, download_id: i64, reason: &str) -> bool {
    let download = state
        .with_store(|s| s.download(download_id))
        .ok()
        .and_then(Result::ok)
        .flatten();
    let Some(d) = download else { return false };
    let Some(wanted) = d.wanted_id.filter(|w| is_watch_now(state, *w)) else {
        return false;
    };
    // A download that finished meanwhile still imports and may play then.
    if !matches!(d.state.as_str(), "queued" | "downloading" | "failed") {
        return true;
    }
    let candidates = state
        .with_store(|s| -> Result<Option<Vec<i64>>, StoreError> {
            // Only the latest download of an open wish moves on: one failure counts once.
            let current: bool = s.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM wanted WHERE id = ?1
                     AND state IN ('monitored', 'downloading'))
                 AND NOT EXISTS (SELECT 1 FROM download WHERE wanted_id = ?1 AND id > ?2)",
                [wanted, d.id],
                |r| r.get(0),
            )?;
            if !current {
                return Ok(None);
            }
            let mut st = s.conn().prepare(&format!(
                "SELECT id FROM release_decision WHERE wanted_id = ?1
                 AND run_id = (SELECT run_id FROM release_decision WHERE id = ?2)
                 AND outcome IN ('chosen', 'accepted') AND protocol = 'newznab'
                 AND grabbed_at IS NULL AND {}
                 ORDER BY score DESC, id",
                untried()
            ))?;
            let ids = st
                .query_map(params![wanted, d.decision_id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(Some(ids))
        })
        .ok()
        .and_then(Result::ok)
        .flatten();
    let Some(candidates) = candidates else {
        return true;
    };
    let log = symaira_core_log::default_logger();
    if d.state != "failed" {
        crate::downloads::discard_transfer(state, &d);
    }
    // The wish stays "downloading" while the next version is on its way.
    let _ = state.with_store(|s| -> Result<(), StoreError> {
        s.conn().execute(
            "UPDATE download SET state = 'failed', error = ?2, paused = 0, eta_seconds = NULL,
             updated_at = ?3, finished_at = ?3 WHERE id = ?1",
            params![d.id, reason, auth::now()],
        )?;
        s.conn().execute(
            "UPDATE wanted SET state = 'downloading', updated_at = ?2
             WHERE id = ?1 AND state = 'monitored'",
            params![wanted, auth::now()],
        )?;
        Ok(())
    });
    crate::usenet_stream::sweep(state);
    for decision in candidates {
        match crate::downloads::hand_over(state, decision, false) {
            Ok(next) => {
                let _ = log.info(format!(
                    "watch now {wanted}: download {} cannot play ({reason}); next version is download {next}",
                    d.id
                ));
                return true;
            }
            Err(e) => {
                let _ = log.info(format!("watch now {wanted}: decision {decision}: {e}"));
            }
        }
    }
    let _ = state.with_store(|s| {
        s.conn().execute(
            "UPDATE wanted SET state = 'monitored', updated_at = ?2
             WHERE id = ?1 AND state = 'downloading'",
            params![wanted, auth::now()],
        )
    });
    settle(state, wanted);
    let _ = log.info(format!(
        "watch now {wanted}: no version left to play: {reason}"
    ));
    crate::status::emit(
        state,
        "download",
        json!({ "id": d.id, "name": d.name, "state": "failed", "wanted_id": wanted }),
    );
    true
}

/// Whether this server can watch now: the built-in Usenet engine is the Usenet client used
/// first, a news server and a Usenet indexer that allows it are enabled.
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
                "SELECT EXISTS (SELECT 1 FROM indexer
                 WHERE enabled AND streaming AND protocol = 'newznab')",
                [],
                |r| r.get(0),
            )?)
        })
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false)
}

/// Whether the drive for downloads is down to its reserve (D104): nothing would come, and
/// whoever waits would never learn why.
fn full(state: &AppState) -> bool {
    let read = |s: &mut Store| -> Result<bool, StoreError> {
        let reserve = s.disk_reserve_bytes()?;
        let mut engines = s.download_clients()?.into_iter();
        let engine = engines.find(|c| c.enabled && c.kind == ClientKind::Usenet);
        let free = engine
            .and_then(|c| c.options.download_dir)
            .and_then(|dir| crate::storage::free_bytes(dir.as_ref()));
        Ok(free.is_some_and(|free| free <= reserve))
    };
    matches!(state.with_store(read), Ok(Ok(true)))
}

/// Whether somebody waits to watch a wish now.
pub fn is_watch_now(state: &AppState, wanted_id: i64) -> bool {
    marks(state, wanted_id).0
}

/// Whether somebody waits to watch a wish now, and whether it stays afterwards.
pub(crate) fn marks(state: &AppState, wanted_id: i64) -> (bool, bool) {
    state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT watch_now, watch_keep FROM wanted WHERE id = ?1",
                    [wanted_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
        })
        .ok()
        .and_then(Result::ok)
        .flatten()
        .unwrap_or_default()
}

fn mark(s: &Store, wanted_id: i64, keep: bool) -> Result<(), StoreError> {
    s.conn().execute(
        "UPDATE wanted SET watch_now = 1, watch_keep = ?2, updated_at = ?3 WHERE id = ?1",
        params![wanted_id, keep, auth::now()],
    )?;
    Ok(())
}

/// Makes a wish an ordinary one: what is on its way completes and imports. Tells whether
/// something is.
fn unmark(state: &AppState, wanted_id: i64) -> Result<bool, ApiError> {
    let refs: Vec<String> = state
        .with_store(|s| -> Result<Vec<String>, StoreError> {
            s.conn().execute(
                "UPDATE wanted SET watch_now = 0, watch_keep = 0, updated_at = ?2 WHERE id = ?1",
                params![wanted_id, auth::now()],
            )?;
            let mut st = s.conn().prepare(
                "SELECT d.client_ref FROM download d JOIN download_client c ON c.id = d.client_id
                 WHERE d.wanted_id = ?1 AND c.kind = 'usenet'
                   AND d.state IN ('queued', 'downloading')",
            )?;
            let refs = st
                .query_map([wanted_id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(refs)
        })?
        .map_err(ApiError::internal)?;
    for r in &refs {
        let _ = crate::usenet_engine::set_on_demand(state, r, false);
    }
    Ok(!refs.is_empty())
}

/// A wish that stays plays now, or nothing does: from here on it is like any other. Tells
/// whether it was one of those.
pub fn settle(state: &AppState, wanted_id: i64) -> bool {
    marks(state, wanted_id) == (true, true) && unmark(state, wanted_id).is_ok()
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
                 WHERE t.id = ?1 AND w.watch_now AND NOT w.watch_keep
                   AND w.state IN ('monitored', 'downloading')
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
                    "SELECT id FROM wanted WHERE title_id = ?1 AND watch_now AND NOT watch_keep
                     AND kind = 'movie' AND state IN ('monitored', 'downloading')
                     ORDER BY id DESC LIMIT 1",
                    [title_id],
                    |r| r.get(0),
                )
                .optional()
        })
        .ok()
        .and_then(Result::ok)
        .flatten()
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
/// wish to follow. What is wished already is searched again and stays.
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
            "watching now needs the built-in Usenet engine, a news server and a Usenet indexer \
             that allows it",
        ));
    }
    if full(&state) {
        return Err(ApiError::conflict(
            "no_space",
            "the drive for downloads has no space above the reserve",
        ));
    }
    // The news server connections open while the indexers are asked.
    crate::usenet_engine::warm(&state);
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
        let wish = s
            .create_wish(&title, "", account, true, None)
            .map_err(ApiError::internal)?;
        match wish {
            Ok((_, Some(id))) => {
                mark(s, id, false).map_err(ApiError::internal)?;
                Ok((id, true))
            }
            Ok((_, None)) => Err(ApiError::internal("wish was not executed")),
            Err(Conflict::Wanted) => watch_wished(s, &title, account).map_err(ApiError::internal),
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
    state
        .followers
        .lock()
        .map_err(ApiError::internal)?
        .insert((id, account));
    let status =
        status_of(&state, &caller.effective.libraries, id)?.ok_or_else(ApiError::not_found)?;
    Ok((StatusCode::CREATED, api::ok(status)).into_response())
}

/// The wish to follow for a title that is wished already, and whether to search for it now. It
/// may be somebody else's: a title comes once for everybody, and whoever asks here could have
/// wished it without approval. It stays theirs, keeping and removing included ([`may_change`]);
/// one for a library the caller does not wish into is left alone. One searched for a moment ago
/// is not searched for again: indexers count.
fn watch_wished(s: &Store, title: &WishTitle, account: i64) -> Result<(i64, bool), StoreError> {
    s.free_lost_wishes(auth::now())?;
    let series = title.kind == RequestKind::Series;
    let scope = title.scope.as_ref();
    let default_library = s.first_series_library(&Libraries::All)?;
    let library = scope.and_then(|s| s.library_id).or(default_library);
    let wished: Option<(i64, bool)> = s
        .conn()
        .query_row(
            "SELECT id, state = 'downloading' OR watch_now OR coalesce(last_search_at > ?8, 0)
             FROM wanted
             WHERE state IN ('monitored', 'downloading') AND replacement IS NULL
             AND ((NOT ?1 AND kind = 'movie' AND wikidata_id = ?2)
               OR (?1 AND kind = 'series' AND tvmaze_id = ?3
                   AND json_extract(scope, '$.season') = ?4
                   AND json_extract(scope, '$.episode') = ?5
                   AND coalesce(json_extract(scope, '$.library_id'), ?6) IS ?7))
             ORDER BY id DESC LIMIT 1",
            params![
                series,
                title.wikidata_id,
                title.tvmaze_id,
                scope.map(|s| s.season),
                scope.and_then(|s| s.episode),
                default_library,
                library,
                auth::now() - JUST_SEARCHED
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match wished {
        // On its way it plays early as it is (D99); one somebody waits for is searched for.
        Some((id, true)) => Ok((id, false)),
        Some((id, false)) => {
            mark(s, id, true)?;
            Ok((id, true))
        }
        // An episode of a season or series somebody wants stays. A film that came once and is
        // gone nobody waits for.
        None => {
            let id = s.create_wish_beside(title, account)?;
            mark(s, id, series)?;
            Ok((id, true))
        }
    }
}

/// Where a watch-now wish stands:
/// `searching` → `not_found` or `loading` → `ready` (with `file_id`) or `failed` (`reason`);
/// `gone` once it was removed or ended without the film. `kept` says whether it stays,
/// `attempt` which version this is (from 1). `nothing_fits` with `not_found` says why, if known.
pub fn status_of(
    state: &AppState,
    libraries: &Libraries,
    wanted_id: i64,
) -> Result<Option<Value>, ApiError> {
    // The search records its time before it hands the release over: "not found" only once
    // its job is through.
    type Row = (String, bool, Option<i64>, bool, bool);
    let row: Option<Row> = state
        .with_store(|s| {
            s.conn()
                .query_row(
                    &format!(
                        "SELECT state, watch_now, title_id,
                            coalesce(last_search_at >= created_at, 0) AND NOT EXISTS (
                                SELECT 1 FROM job WHERE kind = 'search' AND key = ?2
                                AND state IN ('pending', 'leased')), watch_keep
                         FROM wanted WHERE id = ?1 AND {FOLLOWABLE}"
                    ),
                    params![wanted_id, crate::indexers::search_key(wanted_id)],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))?;
    let Some((wish, watch_now, title_id, searched, stays)) = row else {
        return Ok(None);
    };
    type Active = (i64, f64, Option<i64>, Option<i64>);
    let active: Option<Active> = state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT d.id, d.progress, f.id, f.title_id FROM download d
                     LEFT JOIN media_file f ON f.stream_download_id = d.id
                     WHERE d.wanted_id = ?1 AND d.state IN ('queued', 'downloading', 'completed')
                     ORDER BY d.id DESC LIMIT 1",
                    [wanted_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))?;
    // How many versions there were, and how the last one ended.
    type Versions = (i64, Option<String>, Option<String>);
    let (attempts, last, error): Versions = state
        .with_store(|s| {
            s.conn().query_row(
                "SELECT COUNT(*),
                     (SELECT state FROM download WHERE wanted_id = ?1 ORDER BY id DESC LIMIT 1),
                     (SELECT error FROM download WHERE wanted_id = ?1 ORDER BY id DESC LIMIT 1)
                 FROM download WHERE wanted_id = ?1",
                [wanted_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))?;
    let kept = !watch_now || stays;
    let mut out = json!({ "wanted_id": wanted_id, "kept": kept, "title_id": title_id });
    out["attempt"] = json!(attempts.max(1));
    let stage = match (wish.as_str(), active) {
        ("cancelled", _) => "gone",
        // Imported: it is in the library now; an episode names its file.
        ("available", _) => {
            if let Some(file) = episode_file(state, libraries, wanted_id)? {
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
        // Between two versions, or about to import.
        ("downloading", None) if watch_now => "loading",
        _ if watch_now && last.as_deref() == Some("failed") => {
            out["reason"] = json!(error);
            "failed"
        }
        _ if searched => {
            let why = state
                .with_store(|s| s.nothing_fits(wanted_id))?
                .map_err(ApiError::internal)?;
            if let Some(why) = why {
                out["nothing_fits"] = json!(why);
            }
            "not_found"
        }
        _ => "searching",
    };
    out["state"] = json!(stage);
    Ok(Some(out))
}

/// The file of a single-episode wish in one of these libraries.
fn episode_file(
    state: &AppState,
    libraries: &Libraries,
    wanted_id: i64,
) -> Result<Option<i64>, ApiError> {
    state
        .with_store(|s| {
            s.conn()
                .query_row(
                    &format!(
                        "SELECT f.id FROM wanted w
                     JOIN title t ON t.tvmaze_id = w.tvmaze_id
                     JOIN episode e ON e.title_id = t.id
                         AND e.season = json_extract(w.scope, '$.season')
                         AND e.number = json_extract(w.scope, '$.episode')
                     JOIN media_file f ON f.episode_id = e.id AND f.stream_download_id IS NULL
                     WHERE w.id = ?1{} ORDER BY f.id LIMIT 1",
                        crate::library::library_scope(libraries, "f.library_id")
                    ),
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

/// The wish's own account or someone who decides wishes, in their libraries.
fn may_change(
    state: &AppState,
    caller: &Caller,
    owner: Option<i64>,
    id: i64,
) -> Result<bool, ApiError> {
    Ok(caller.agent_key.is_none()
        && (owner == Some(caller.account.id)
            || caller.effective.has(Permission::Approve) && in_scope(state, caller, id)?))
}

fn in_scope(state: &AppState, caller: &Caller, id: i64) -> Result<bool, ApiError> {
    state
        .with_store(|s| crate::commands::wish_in_scope(s, &caller.effective.libraries, Some(id)))?
        .map_err(ApiError::internal)
}

/// Whether somebody may follow a wish: their own, one they decide or manage in their libraries,
/// and one they pressed "Watch Now" on themselves. To others it looks like an unknown one.
pub(crate) fn may_follow(state: &AppState, caller: &Caller, id: i64) -> Result<bool, ApiError> {
    let Some(owner) = wish_owner(state, id)? else {
        return Ok(false);
    };
    let pressed = || -> Result<bool, ApiError> {
        let followers = state.followers.lock().map_err(ApiError::internal)?;
        Ok(followers.contains(&(id, caller.account.id)))
    };
    if caller.agent_key.is_some() {
        return Ok(false);
    }
    Ok(may_change(state, caller, owner, id)?
        || caller.effective.has(Permission::AcquisitionManage) && in_scope(state, caller, id)?
        || pressed()?)
}

/// `GET /api/v1/watch-now/{id}`.
pub(crate) async fn show(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    if !may_follow(&state, &caller, id)? {
        return Err(ApiError::not_found());
    }
    let status =
        status_of(&state, &caller.effective.libraries, id)?.ok_or_else(ApiError::not_found)?;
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
    if !may_change(&state, &caller, owner, id)? {
        return Err(ApiError::forbidden());
    }
    // Nothing on its way (no version played): search for it like any wish.
    if !unmark(&state, id)? {
        crate::indexers::search_again(&state, id);
    }
    let status =
        status_of(&state, &caller.effective.libraries, id)?.ok_or_else(ApiError::not_found)?;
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
    if !may_change(&state, &caller, owner, id)? {
        return Err(ApiError::forbidden());
    }
    if marks(&state, id) != (true, false) {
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
    // Closed first: from here on no further version is taken. One that is being handed over
    // right now is listed once it has the lock back.
    state
        .with_store(|s| {
            s.conn().execute(
                "UPDATE wanted SET state = 'cancelled', updated_at = ?2
                 WHERE id = ?1 AND watch_now AND NOT watch_keep
                   AND state IN ('monitored', 'downloading')",
                params![wanted_id, auth::now()],
            )
        })?
        .map_err(|e| ApiError::internal(StoreError::from(e)))?;
    drop(state.handover.lock().map_err(ApiError::internal)?);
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
    Ok(())
}

/// After each download poll: unkept films nobody watched for a day go.
pub fn expire(state: &AppState) {
    let cutoff = auth::now() - KEEP_UNWATCHED;
    let stale: Vec<i64> = state
        .with_store(|s| -> Result<Vec<i64>, StoreError> {
            let mut st = s.conn().prepare(
                "SELECT w.id FROM wanted w
                 WHERE w.watch_now AND w.state IN ('monitored', 'downloading') AND w.updated_at < ?1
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
        if settle(state, id) {
            continue;
        }
        if let Err(e) = discard(state, id) {
            let _ = symaira_core_log::default_logger()
                .info(format!("watch now {id}: not removed: {}", e.code()));
        }
    }
}
