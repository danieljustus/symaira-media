//! Facts of a title for its page (TestFlight feedback AHi1pFYaVGBzld1zsBqCc-U): the Wikidata
//! facts of `metadata::facts`, cached per title in `title_facts` and fetched lazily when the
//! title page is opened. The page never waits long: a fetch that takes more than a few seconds
//! goes on in the background and its result is there on the next view.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};

use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::auth;
use serde_json::{Value, json};

use crate::metadata::facts::{Facts, Fetched, StoredScore};
use crate::metadata::{Catalog, Kind};
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// How long the page waits for Wikidata before it shows what it has.
const PAGE_WAIT: Duration = Duration::from_secs(4);
/// A Discover preview shows the hit at once and its facts when they come, and has no cache to
/// fall back on, so it waits longer: live lookups took 2 to over 4 s (measured 2026-12-04), and
/// with the page's wait every third preview said Wikidata knew nothing. Below the app's 30 s.
const PREVIEW_WAIT: Duration = Duration::from_secs(15);
/// Facts change slowly (scores most): look again after a month.
const REFRESH_SECS: i64 = 30 * 24 * 3600;
/// After a failed fetch (Wikidata or the network down): try again in an hour.
const RETRY_SECS: i64 = 3600;
/// After "no such item": try again in a day.
const MISSING_SECS: i64 = 24 * 3600;

/// A cached row: the facts (if ever fetched) and when to look again.
pub(crate) struct Cached {
    pub facts: Option<Facts>,
    pub refresh_at: i64,
}

impl Cached {
    /// Facts cached in an older shape (no people ids, no reception) count as stale once.
    fn fresh(&self) -> bool {
        self.refresh_at > auth::now() && !self.facts.as_ref().is_some_and(Facts::outdated)
    }
}

impl Store {
    pub(crate) fn title_facts(&self, title_id: i64) -> Result<Option<Cached>, StoreError> {
        let row: Option<(Option<String>, i64)> = self
            .conn()
            .query_row(
                "SELECT facts, refresh_at FROM title_facts WHERE title_id = ?1",
                [title_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(json, refresh_at)| Cached {
            // Facts of a newer or odd shape are treated as unknown, never as an error.
            facts: json.and_then(|j| serde_json::from_str(&j).ok()),
            refresh_at,
        }))
    }

    /// Stores a fetch result, or (without facts) only when to try again, keeping old facts.
    fn put_title_facts(
        &self,
        title_id: i64,
        fetched: Option<&Fetched>,
        refresh_at: i64,
    ) -> Result<(), StoreError> {
        let now = auth::now();
        let json = fetched.and_then(|f| serde_json::to_string(&f.facts).ok());
        self.conn().execute(
            "INSERT INTO title_facts (title_id, facts, fetched_at, refresh_at)
             VALUES (?1, ?2, CASE WHEN ?2 IS NULL THEN NULL ELSE ?3 END, ?4)
             ON CONFLICT (title_id) DO UPDATE SET
                 facts = COALESCE(excluded.facts, facts),
                 fetched_at = COALESCE(excluded.fetched_at, fetched_at),
                 refresh_at = excluded.refresh_at",
            params![title_id, json, now, refresh_at],
        )?;
        self.put_person_photos(fetched.map(|f| f.photos.as_slice()).unwrap_or_default())
    }

    /// Which Commons file shows a person, so `/api/v1/people/{qid}/photo` can serve them.
    fn put_person_photos(&self, photos: &[(String, String)]) -> Result<(), StoreError> {
        for (qid, file) in photos {
            self.conn().execute(
                "INSERT INTO person_photo (qid, file) VALUES (?1, ?2)
                 ON CONFLICT (qid) DO UPDATE SET file = excluded.file",
                params![qid, file],
            )?;
        }
        Ok(())
    }

    /// Review scores of every title whose facts are cached, for the covers in lists.
    pub(crate) fn title_scores(&self) -> Result<HashMap<i64, Vec<StoredScore>>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT title_id, json_extract(facts, '$.scores') FROM title_facts
             WHERE facts IS NOT NULL AND json_array_length(facts, '$.scores') > 0",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, json) = row?;
            if let Ok(scores) = serde_json::from_str(&json) {
                out.insert(id, scores);
            }
        }
        Ok(out)
    }

    /// Titles with files and a Wikidata id whose facts were never looked up.
    fn facts_due(&self) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT t.id FROM title t
             WHERE t.wikidata_id IS NOT NULL
               AND EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id)
               AND NOT EXISTS (SELECT 1 FROM title_facts tf WHERE tf.title_id = t.id)
             ORDER BY t.id",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn title_source(&self, title_id: i64) -> Result<Option<(String, String)>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT wikidata_id, kind FROM title WHERE id = ?1 AND wikidata_id IS NOT NULL",
                [title_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// The Commons file of an actor's image, known from the facts of some title.
    pub(crate) fn person_photo_file(&self, qid: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()
            .query_row("SELECT file FROM person_photo WHERE qid = ?1", [qid], |r| {
                r.get(0)
            })
            .optional()?)
    }
}

/// Marks a title as being fetched, so a page opened twice asks Wikidata once.
struct Flight<'a>(&'a Mutex<HashSet<i64>>, i64);

impl<'a> Flight<'a> {
    fn enter(set: &'a Mutex<HashSet<i64>>, title_id: i64) -> Option<Self> {
        set.lock()
            .ok()?
            .insert(title_id)
            .then_some(Self(set, title_id))
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        if let Ok(mut set) = self.0.lock() {
            set.remove(&self.1);
        }
    }
}

/// Fetches the facts of a title and stores them (or the time to try again). Blocking.
pub(crate) fn refresh(state: &AppState, title_id: i64, qid: &str, kind: Kind) -> Option<Facts> {
    let _flight = Flight::enter(state.facts_flight(), title_id)?;
    let language = state.db(|s| s.language()).unwrap_or_else(|_| "en".into());
    let now = auth::now();
    let result = Catalog::new(state.metadata(), &language).title_facts(qid, kind);
    let (fetched, again) = match result {
        Ok(Some(f)) => (Some(f), REFRESH_SECS),
        Ok(None) => (None, MISSING_SECS),
        Err(e) => {
            let _ = symaira_core_log::default_logger()
                .warn(format!("title facts {title_id} ({qid}): {e}"));
            (None, RETRY_SECS)
        }
    };
    if let Err(e) = state.db(|s| s.put_title_facts(title_id, fetched.as_ref(), now + again)) {
        let _ = symaira_core_log::default_logger()
            .warn(format!("title facts {title_id}: not stored: {e}"));
    }
    fetched.map(|f| f.facts)
}

#[derive(serde::Deserialize)]
pub(crate) struct DiscoverFactsQuery {
    kind: String,
    wikidata_id: String,
}

/// `GET /api/v1/discover/facts?kind=&wikidata_id=`: genres, scores, cast, trailer and what
/// critics said of a title that is not in the library, for its preview page (TestFlight
/// feedback AFu-K1WS6sPFXbid5jze3LI). Looked up live (waiting up to [`PREVIEW_WAIT`]), since such
/// a title has no row to cache on; the people's portraits are remembered like a title page's.
pub(crate) async fn get_discover_facts(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<DiscoverFactsQuery>,
) -> Result<Json<Value>, ApiError> {
    if !matches!(query.kind.as_str(), "movie" | "series" | "book") {
        return Err(ApiError::invalid("kind must be movie, series or book"));
    }
    if !crate::catalog_api::is_qid(&query.wikidata_id) {
        return Err(ApiError::invalid("wikidata_id must be a Wikidata id"));
    }
    let kind = meta_kind(&query.kind);
    let worker = state.clone();
    let qid = query.wikidata_id;
    let job = tokio::task::spawn_blocking(move || {
        let language = worker.db(|s| s.language()).unwrap_or_else(|_| "en".into());
        let fetched = match Catalog::new(worker.metadata(), &language).title_facts(&qid, kind) {
            Ok(fetched) => fetched?,
            Err(e) => {
                let _ =
                    symaira_core_log::default_logger().warn(format!("discover facts {qid}: {e}"));
                return None;
            }
        };
        if let Err(e) = worker.db(|s| s.put_person_photos(&fetched.photos)) {
            let _ = symaira_core_log::default_logger()
                .warn(format!("discover facts {qid}: portraits not stored: {e}"));
        }
        Some(fetched.facts)
    });
    let mut facts = match tokio::time::timeout(PREVIEW_WAIT, job).await {
        Ok(Ok(facts)) => facts.filter(|f| !f.is_empty()),
        _ => None,
    };
    // Open data only, and no portraits for agents (ADR 0006).
    if caller.agent_key.is_some()
        && let Some(f) = facts.as_mut()
    {
        f.for_agent();
    }
    Ok(api::ok(json!({ "facts": facts })))
}

fn meta_kind(kind: &str) -> Kind {
    match kind {
        "series" => Kind::Series,
        "book" => Kind::Book,
        _ => Kind::Movie,
    }
}

/// Queues the facts of every title that never had them looked up (server start, after a match
/// run), so lists can show the scores on the covers before a title page was ever opened
/// (TestFlight feedback APJBQ8xoiUg4pinZ3N1G4-s). One job per title; they run politely one
/// after the other like the cover art.
pub fn enqueue_backfill(state: &AppState) {
    enqueue(state, "facts_backfill", "facts_backfill", &json!({}));
}

fn enqueue(state: &AppState, kind: &str, key: &str, payload: &Value) {
    crate::jobs::enqueue(state, kind, key, payload, auth::now());
}

/// Runs a facts job; `None` when the kind is not one of them.
pub fn run_job(state: &AppState, kind: &str, payload: &Value) -> Option<Result<Value, String>> {
    match kind {
        "facts_backfill" => Some(state.db(|s| s.facts_due()).map(|due| {
            for id in &due {
                enqueue(
                    state,
                    "facts",
                    &format!("facts:{id}"),
                    &json!({ "title_id": id }),
                );
            }
            json!({ "queued": due.len() })
        })),
        "facts" => Some((|| {
            let id = payload["title_id"].as_i64().ok_or("missing title_id")?;
            let Some((qid, kind)) = state.db(|s| s.title_source(id))? else {
                return Ok(json!({ "skipped": "no Wikidata id" }));
            };
            // A failed fetch is stored with its retry time; the job itself never fails.
            let facts = refresh(state, id, &qid, meta_kind(&kind));
            Ok(json!({ "facts": facts.is_some() }))
        })()),
        _ => None,
    }
}

/// The facts for a page of the web, which cannot fill in later what the server did not send:
/// known facts at once, stale ones are renewed for the next view. Only a title nobody looked up
/// yet waits like [`facts_for`].
pub(crate) async fn facts_at_once(
    state: &AppState,
    title_id: i64,
    qid: Option<&str>,
    kind: &str,
) -> Option<Facts> {
    let cached = state.db(|s| s.title_facts(title_id)).ok().flatten();
    let Some(Cached {
        facts: Some(facts), ..
    }) = cached.as_ref()
    else {
        return facts_for(state, title_id, qid, kind).await;
    };
    if let Some(qid) = qid.filter(|_| !cached.as_ref().is_some_and(Cached::fresh)) {
        let (worker, qid, kind) = (state.clone(), qid.to_owned(), meta_kind(kind));
        tokio::task::spawn_blocking(move || refresh(&worker, title_id, &qid, kind));
    }
    Some(facts.clone()).filter(|f| !f.is_empty())
}

/// The facts of a title for its page: from the cache while fresh, else fetched (waiting at most
/// [`PAGE_WAIT`]) and cached. `None` when nothing is known: no Wikidata id, source unreachable
/// (also offline mode and tests), or an item without any of the facts.
pub(crate) async fn facts_for(
    state: &AppState,
    title_id: i64,
    qid: Option<&str>,
    kind: &str,
) -> Option<Facts> {
    let qid = qid?;
    let cached = state.db(|s| s.title_facts(title_id)).ok().flatten();
    if let Some(c) = cached.as_ref().filter(|c| c.fresh()) {
        return c.facts.clone().filter(|f| !f.is_empty());
    }
    let kind = meta_kind(kind);
    let worker = state.clone();
    let qid = qid.to_owned();
    // The blocking job outlives the wait: dropping the handle does not stop it, so a slow
    // Wikidata still fills the cache for the next view.
    let job = tokio::task::spawn_blocking(move || refresh(&worker, title_id, &qid, kind));
    let fresh = match tokio::time::timeout(PAGE_WAIT, job).await {
        Ok(Ok(Some(facts))) => Some(facts),
        _ => cached.and_then(|c| c.facts),
    };
    fresh.filter(|f| !f.is_empty())
}
