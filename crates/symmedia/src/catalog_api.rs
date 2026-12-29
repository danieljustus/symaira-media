//! Catalog endpoints (phase 5): titles for viewers, match runs and confirmations for editors.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};
use symmedia_domain::permissions::Permission;

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::catalog::{self, MatchReport, StoreAccess};
use crate::library::LibraryKind;
use crate::metadata::Catalog;
use crate::search_filter::TitleFilter;
use crate::server::AppState;
use crate::store::{Store, StoreError};

impl StoreAccess for AppState {
    fn with(&self, f: &mut dyn FnMut(&Store) -> Result<(), StoreError>) -> Result<(), String> {
        self.with_store(|s| f(s))
            .map_err(|e| e.code().to_owned())?
            .map_err(|e| e.to_string())
    }
}

#[derive(Deserialize)]
pub(crate) struct TitleQuery {
    kind: Option<String>,
    q: Option<String>,
    sort: Option<String>,
    year_from: Option<String>,
    year_to: Option<String>,
}

pub(crate) async fn list_titles(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<TitleQuery>,
) -> Result<Json<Value>, ApiError> {
    let kind = match query.kind.as_deref() {
        None | Some("") => None,
        Some(k @ ("movie" | "series" | "book")) => Some(k),
        Some(_) => return Err(ApiError::invalid("kind must be movie, series or book")),
    };
    let filter = TitleFilter::parse(&query.sort, &query.year_from, &query.year_to)
        .map_err(ApiError::invalid)?;
    let mut titles = state
        .with_store(|s| -> Result<_, crate::store::StoreError> {
            let mut titles =
                s.search_titles(&caller.effective, kind, query.q.as_deref(), filter)?;
            let mut scores = s.title_scores()?;
            for t in &mut titles {
                t.scores = scores.remove(&t.id).unwrap_or_default();
            }
            Ok(titles)
        })?
        .map_err(ApiError::internal)?;
    if caller.agent_key.is_some() {
        titles.iter_mut().for_each(catalog::TitleSummary::for_agent);
    }
    Ok(api::ok(json!({ "titles": titles })))
}

pub(crate) async fn get_title(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let scope = &caller.effective.libraries;
    let with_paths = caller.effective.has(Permission::LibraryEdit);
    let (
        title,
        episodes,
        files,
        progress,
        ratings,
        country,
        marks,
        review,
        wish_formats,
        household,
        up_next,
    ) = state.with_store(|s| -> Result<_, ApiError> {
        let title = s
            .title(id, &caller.effective)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        let ratings = s.title_ratings(id).map_err(ApiError::internal)?;
        let country = s.country().map_err(ApiError::internal)?;
        let episodes = s.episodes(id).map_err(ApiError::internal)?;
        let files = s
            .title_files(id, scope, with_paths)
            .map_err(ApiError::internal)?;
        let ids: Vec<i64> = files.iter().map(|f| f.id).collect();
        let progress = match caller.profile {
            Some(p) => s.progress_for_files(p, &ids).map_err(ApiError::internal)?,
            None => Vec::new(),
        };
        let up_next = match caller.profile {
            Some(p) if title.summary.kind == "series" => s
                .up_next(p, id, &caller.effective)
                .map_err(ApiError::internal)?,
            _ => None,
        };
        let marks = match caller.profile {
            Some(p) => {
                let (stars, listed) = s.title_marks(p, id).map_err(ApiError::internal)?;
                let manual = s.has_manual_view(p, id).map_err(ApiError::internal)?;
                let seen = s.last_view(p, id).map_err(ApiError::internal)?;
                (stars, listed, manual, seen)
            }
            None => (None, false, false, None),
        };
        // The own words about it (D129), private to the profile and so not for agents.
        let review = match caller.profile {
            Some(p) if caller.agent_key.is_none() => {
                Some(s.review(p, id).map_err(ApiError::internal)?)
            }
            _ => None,
        };
        // What the household saw and how it rated (#1, D101): not for guests or agents.
        let household = match caller.profile {
            Some(p)
                if caller.agent_key.is_none()
                    && caller.account.kind != crate::accounts::AccountKind::Guest =>
            {
                s.household_views(p, id).map_err(ApiError::internal)?
            }
            _ => Vec::new(),
        };
        // Books: formats still missing that this account may wish (D64).
        let wish_formats = match title.wikidata_id.as_deref() {
            Some(qid)
                if title.summary.kind == "book"
                    && caller.effective.has(Permission::RequestBook) =>
            {
                s.book_formats(qid, &title.summary.name, &title.summary.authors)
                    .map_err(ApiError::internal)?
                    .into_iter()
                    .filter(|f| !title.summary.formats.iter().any(|p| p == f.format.as_str()))
                    .collect()
            }
            _ => Vec::new(),
        };
        Ok((
            title,
            episodes,
            files,
            progress,
            ratings,
            country,
            marks,
            review,
            wish_formats,
            household,
            up_next,
        ))
    })??;
    let mut title = title;
    if caller.agent_key.is_some() {
        title.for_agent();
    } else if let Some(file) = match title.summary.kind.as_str() {
        "movie" => files.first().map(|f| f.id),
        _ => up_next,
    } {
        let place = progress.iter().find(|p| p.file_id == file && !p.watched);
        crate::warm::up(
            &state,
            &caller.effective,
            file,
            place.map_or(0.0, |p| p.position),
        );
    }
    let age = crate::ratings::title_age(&ratings, &country);
    let formats = crate::book_works::formats(&files);
    let facts = crate::title_facts::facts_for(
        &state,
        id,
        title.wikidata_id.as_deref(),
        &title.summary.kind,
    )
    .await;
    let mut body = json!({
        "title": title, "episodes": episodes, "files": files, "progress": progress,
        "ratings": ratings, "age": age, "stars": marks.0.map(crate::history::whole_stars),
        "on_watchlist": marks.1, "seen_elsewhere": marks.2, "formats": formats,
        // Half stars (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA): the exact rating, and the
        // step that tells newer apps this server takes halves; older apps keep reading `stars`.
        "rating": marks.0, "star_step": 0.5,
    });
    // When the profile last saw it and where (TestFlight feedback AO_exM8RmSwZXl3K7kuTlt0).
    if let Some((at, sources)) = marks.3 {
        body["last_watched_at"] = json!(at);
        body["watched_sources"] = json!(sources);
    }
    if let Some(review) = review {
        let audiobook = title.summary.formats.iter().any(|f| f == "audiobook");
        body["review"] = review.json(crate::reviews::aspects(&title.summary.kind, audiobook));
    }
    // The episode "Play" starts, so web and apps agree on it.
    if let Some(file) = up_next {
        body["up_next"] = json!(file);
    }
    if !wish_formats.is_empty() {
        body["wish_formats"] = json!(wish_formats);
    }
    if !household.is_empty() {
        body["household"] = json!(household);
    }
    // Watch now (D108): fetched only to watch it; the page offers to keep or remove it. A film
    // names its wish on the title, a series on each episode.
    if caller.agent_key.is_none()
        && caller.effective.has(Permission::RequestAutoMovie)
        && let Some(wish) = crate::watch_now::open_for_title(&state, id)
    {
        body["watch_now_id"] = json!(wish);
    }
    if caller.agent_key.is_none() && caller.effective.has(Permission::RequestAutoSeries) {
        let open = crate::watch_now::open_episodes(&state, id);
        for episode in body["episodes"].as_array_mut().into_iter().flatten() {
            if let Some((_, wish)) = open.iter().find(|(e, _)| episode["id"] == *e) {
                episode["watch_now_id"] = json!(wish);
            }
        }
    }
    if let Some(mut facts) = facts {
        // Open data only, and no portraits for agents (ADR 0006).
        if caller.agent_key.is_some() {
            facts.for_agent();
        }
        body["facts"] = json!(facts);
    }
    Ok(api::ok(body))
}

#[derive(Deserialize)]
pub(crate) struct ManualAge {
    min_age: u8,
}

/// A parent sets the age of a title by hand (R14): it wins over Wikidata ratings and makes
/// titles without a rating visible to kids profiles up to that age.
pub(crate) async fn set_age(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<ManualAge>,
) -> Result<StatusCode, ApiError> {
    if body.min_age > 21 {
        return Err(ApiError::invalid("min_age must be between 0 and 21"));
    }
    write_age(&state, &caller, &key, Some(body.min_age))
}

pub(crate) async fn clear_age(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    write_age(&state, &caller, &key, None)
}

fn write_age(
    state: &AppState,
    caller: &Caller,
    key: &str,
    age: Option<u8>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(key)?;
    // The title must be in the caller's libraries; their own age limit does not hide it here.
    let rights = symmedia_domain::permissions::PermissionSet {
        libraries: caller.effective.libraries.clone(),
        ..Default::default()
    };
    state.with_store(|s| -> Result<(), ApiError> {
        s.title(id, &rights)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        s.set_manual_age(id, age, caller.account.id)
            .map_err(ApiError::internal)
    })??;
    Ok(StatusCode::NO_CONTENT)
}

/// Blocking match run over all pending files of one library.
pub fn run_match(state: &AppState, library_id: i64, kind: LibraryKind, again: bool) -> MatchReport {
    let report = match_library(state, library_id, kind, again);
    // A title that arrived from outside fulfils its wish right away (#83).
    if let Ok(Err(e)) = state.with_store(|s| s.settle_present_wishes()) {
        let _ = symaira_core_log::default_logger().warn(format!("settle wishes: {e}"));
    }
    report
}

fn match_library(state: &AppState, library_id: i64, kind: LibraryKind, again: bool) -> MatchReport {
    if !kind.is_video() {
        return crate::book_works::run(state, library_id, kind, again);
    }
    let pending = match state.with_store(|s| s.pending_matches(library_id, again)) {
        Ok(Ok(p)) => p,
        _ => {
            return MatchReport {
                error: Some("store unavailable".into()),
                ..MatchReport::default()
            };
        }
    };
    let root = state
        .with_store(|s| s.library(library_id, &symmedia_domain::permissions::Libraries::All))
        .ok()
        .and_then(Result::ok)
        .flatten()
        .map(|l| std::path::PathBuf::from(l.path));
    let Some(root) = root else {
        return MatchReport {
            error: Some("library unavailable".into()),
            ..MatchReport::default()
        };
    };
    let language = state
        .with_store(|s| s.language())
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| "en".into());
    let catalog = Catalog::new(state.metadata(), &language);
    let report = catalog::match_files(&catalog, state, kind, &root, pending);
    if let Err(e) = catalog::backfill_ratings(&catalog, state) {
        let _ = symaira_core_log::default_logger().warn(format!("ratings backfill: {e}"));
    }
    if let Err(e) = catalog::backfill_episode_scores(&catalog, state) {
        let _ = symaira_core_log::default_logger().warn(format!("episode scores backfill: {e}"));
    }
    if let Err(e) = catalog::backfill_episode_links(state) {
        let _ = symaira_core_log::default_logger().warn(format!("episode links backfill: {e}"));
    }
    report
}

#[derive(Deserialize, Default)]
pub(crate) struct MatchRequest {
    /// Also re-check files already found unsure.
    #[serde(default)]
    again: bool,
}

pub(crate) async fn start_match(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let request: MatchRequest = if body.is_empty() {
        MatchRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::invalid(e.to_string()))?
    };
    let id = api::parse_id(&key)?;
    let library = state
        .with_store(|s| s.library(id, &caller.effective.libraries))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let key = crate::jobs::match_key(library.id);
    if state
        .with_store(|s| s.job_open(&key))?
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::conflict(
            "match_running",
            "a match run for this library is in progress",
        ));
    }
    let job = crate::jobs::enqueue_match(&state, library.id, request.again)?;
    Ok((
        StatusCode::ACCEPTED,
        api::ok(json!({ "state": "started", "job": job })),
    )
        .into_response())
}

#[derive(Deserialize)]
pub(crate) struct Confirm {
    wikidata_id: Option<String>,
    tvmaze_id: Option<i64>,
}

/// Confirms a match by hand (R08): the file and the unmatched files of its group get the title.
pub(crate) async fn confirm_match(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<Confirm>,
) -> Result<Json<Value>, ApiError> {
    let file_id = api::parse_id(&key)?;
    let result = apply_match(
        &state,
        &caller.effective.libraries,
        file_id,
        body.wikidata_id,
        body.tvmaze_id,
    )
    .await?;
    Ok(api::ok(result))
}

/// The source id for a confirmation: films by Wikidata QID, series by TVmaze id.
pub(crate) fn source_id(
    kind: LibraryKind,
    wikidata_id: Option<&str>,
    tvmaze_id: Option<i64>,
) -> Result<String, ApiError> {
    match (kind, wikidata_id, tvmaze_id) {
        // A title found through a person carries both ids; the one of its kind counts.
        (LibraryKind::Movie, Some(q), _) if is_qid(q) => Ok(q.to_owned()),
        (LibraryKind::Series, _, Some(id)) if id > 0 => Ok(id.to_string()),
        (LibraryKind::Movie, _, _) => Err(ApiError::invalid(
            "films are confirmed with a wikidata_id such as Q42",
        )),
        (LibraryKind::Series, _, _) => {
            Err(ApiError::invalid("series are confirmed with a tvmaze_id"))
        }
        (LibraryKind::Book | LibraryKind::Audiobook, _, _) => Err(ApiError::invalid(
            "books are grouped from their own files and need no confirmation",
        )),
    }
}

/// Assigns a title to a file and the unmatched files of its group. Shared by the manual
/// confirmation and approved proposals (ADR 0003: one execution path).
pub(crate) async fn apply_match(
    state: &AppState,
    scope: &symmedia_domain::permissions::Libraries,
    file_id: i64,
    wikidata_id: Option<String>,
    tvmaze_id: Option<i64>,
) -> Result<Value, ApiError> {
    let scope = scope.clone();
    let (library_id, kind, members) = state.with_store(|s| -> Result<_, ApiError> {
        let library = s
            .file_library(file_id)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if !scope.allows(library) {
            return Err(ApiError::not_found());
        }
        s.unmatched_group(file_id)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)
    })??;
    let source_id = source_id(kind, wikidata_id.as_deref(), tvmaze_id)?;
    let members = if members.iter().any(|m| m.id == file_id) {
        members
    } else {
        // Already matched: re-assign just this file.
        let rel_path = state
            .with_store(|s| s.file_rel_path(file_id))?
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        vec![catalog::Pending {
            id: file_id,
            rel_path,
        }]
    };
    let language = state
        .with_store(|s| s.language())?
        .map_err(ApiError::internal)?;
    let root = state
        .with_store(|s| s.library(library_id, &symmedia_domain::permissions::Libraries::All))?
        .map_err(ApiError::internal)?
        .map(|l| std::path::PathBuf::from(l.path))
        .ok_or_else(ApiError::not_found)?;
    let worker = state.clone();
    let assigned = members.len();
    let title_id = tokio::task::spawn_blocking(move || -> Result<i64, ApiError> {
        let catalog = Catalog::new(worker.metadata(), &language);
        let title_id = catalog::import_title(&catalog, &worker, kind, &source_id)
            .map_err(|e| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "adapter_unavailable",
                    e.to_string(),
                )
            })?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "title_not_found",
                    "no such title at the source",
                )
            })?;
        catalog::assign(&worker, kind, &root, title_id, &members, "manual")
            .map_err(ApiError::internal)?;
        Ok(title_id)
    })
    .await
    .map_err(ApiError::internal)??;
    after_match(state);
    Ok(json!({ "title_id": title_id, "files": assigned }))
}

/// What newly matched files need next, after an automatic match run and a match by hand alike:
/// cover art, the facts (scores on the covers) and the intro and credits analysis.
pub(crate) fn after_match(state: &AppState) {
    crate::artwork::enqueue_backfill(state);
    crate::title_facts::enqueue_backfill(state);
    crate::markers::enqueue(state);
}

/// Undoes a match; the file stays unmatched and automatic runs leave it alone.
pub(crate) async fn unmatch(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let file_id = api::parse_id(&key)?;
    state.with_store(|s| -> Result<(), ApiError> {
        let library = s
            .file_library(file_id)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        if !caller.effective.libraries.allows(library) {
            return Err(ApiError::not_found());
        }
        s.mark_unmatched(file_id, "manual_unmatch", "[]")
            .map_err(ApiError::internal)
    })??;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn is_qid(q: &str) -> bool {
    q.len() > 1 && q.starts_with('Q') && q[1..].bytes().all(|b| b.is_ascii_digit())
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use symmedia_domain::permissions::{Libraries, Template};

    use crate::accounts::AccountKind;
    use crate::auth;
    use crate::metadata::recorded::Recorded;
    use crate::server::testing::*;
    use crate::server::{AppState, router};

    /// TestFlight feedback AP-7ZqY-uKGUDjM1w2g8QhU: "Seen" on a series of an actor was refused,
    /// because Wikidata names its TVmaze id beside its own.
    #[test]
    fn the_id_of_the_kind_counts() {
        use crate::library::LibraryKind::{Movie, Series};
        let id = |kind, wikidata, tvmaze| super::source_id(kind, wikidata, tvmaze).ok();
        assert_eq!(id(Series, Some("Q1"), Some(5)).as_deref(), Some("5"));
        assert_eq!(id(Movie, Some("Q1"), Some(5)).as_deref(), Some("Q1"));
        assert_eq!(id(Movie, None, Some(5)), None);
        assert_eq!(id(Series, Some("Q1"), None), None);
    }

    const FIXTURE: &str = include_str!("../tests/fixtures/metadata_recorded.json");

    fn touch(root: &std::path::Path, rel: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(app, request(method, uri, Some(token), body)).await
    }

    /// Phase 5 acceptance: sure matches are assigned, unsure ones wait for confirmation with their
    /// candidates (R08), and titles follow the library filter (R51). Real recorded TVmaze and Wikidata answers.
    #[tokio::test(flavor = "multi_thread")]
    async fn match_confirm_and_title_visibility() {
        let tools = tempfile::tempdir().unwrap();
        let http = Arc::new(Recorded::from_fixture(FIXTURE));
        let (_dir, state) = state();
        let state: AppState = state
            .with_ffprobe(fake_ffprobe(tools.path()))
            .with_metadata(http.clone());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (status, _) = call(
            &app,
            "PATCH",
            "/api/v1/settings",
            &owner,
            json!({"language": "de"}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let media = tempfile::tempdir().unwrap();
        let films = media.path().join("Filme");
        let series = media.path().join("Serien");
        touch(
            &films,
            "Sommer vorm Balkon (2005)/Sommer.vorm.Balkon.2005.German.1080p.WEB.h264.mkv",
        );
        touch(
            &films,
            "Blunder Boys (1955) [imdbid-tt0047890]/Blunder Boys.mkv",
        );
        touch(&films, "The Awakening/The Awakening.mkv");
        touch(
            &series,
            "Der letzte Zeuge/Staffel 1/Der.letzte.Zeuge.S01E01.German.mkv",
        );
        touch(
            &series,
            "Der letzte Zeuge/Staffel 1/Der.letzte.Zeuge.S01E02.German.mkv",
        );
        touch(&series, "Urmel (1996)/Urmel.S01E03.mkv");

        let mut ids = Vec::new();
        for (name, kind, path) in [("Filme", "movie", &films), ("Serien", "series", &series)] {
            let (status, created) = call(
                &app,
                "POST",
                "/api/v1/libraries",
                &owner,
                json!({"name": name, "kind": kind, "path": path}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
            ids.push(created["id"].as_i64().unwrap());
        }
        for id in &ids {
            crate::server::testing::scan(&app, &state, &owner, *id).await;
        }
        let misses = http.misses.lock().unwrap().clone();
        assert!(
            misses.is_empty(),
            "unrecorded requests:\n{}",
            misses.join("\n")
        );

        let (_, titles) = call(&app, "GET", "/api/v1/titles", &owner, json!(null)).await;
        let names: Vec<(&str, &str, i64)> = titles["titles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["name"].as_str().unwrap(),
                    t["kind"].as_str().unwrap(),
                    t["file_count"].as_i64().unwrap(),
                )
            })
            .collect();
        assert_eq!(names.len(), 4, "{names:?}");
        assert!(
            names.contains(&("Sommer vorm Balkon", "movie", 1)),
            "{names:?}"
        );
        assert!(
            names.contains(&("Der letzte Zeuge", "series", 2)),
            "{names:?}"
        );

        // The unsure film waits with its candidates.
        let (_, unmatched) =
            call(&app, "GET", "/api/v1/files/unmatched", &owner, json!(null)).await;
        let files = unmatched["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{unmatched}");
        assert_eq!(files[0]["match_reason"], "no_year_ambiguous");
        assert!(files[0]["match_candidates"].as_array().unwrap().len() > 1);
        let awakening = files[0]["id"].as_i64().unwrap();

        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/v1/files/{awakening}/match"),
            &owner,
            json!({"tvmaze_id": 1}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        // R20: an agent key proposes the match with a reason; only a person approves it.
        let (status, key) = call(
            &app,
            "POST",
            "/api/v1/me/agent-keys",
            &owner,
            json!({"name": "Hermes"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        let agent = key["token"].as_str().unwrap().to_owned();
        // Schema contract (R19, R22): real agent-visible outputs against contracts/.
        for (tool, uri) in [
            ("library_search", "/api/v1/titles?q=zeuge".to_owned()),
            ("files_unmatched", "/api/v1/files/unmatched".to_owned()),
        ] {
            let (status, body) = call(&app, "GET", &uri, &agent, json!(null)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            crate::contract::assert_tool_output(tool, &body);
        }
        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/v1/files/{awakening}/match"),
            &agent,
            json!({"wikidata_id": "Q2474154"}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"]["code"], "agent_not_allowed");
        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/commands",
            &agent,
            json!({"kind": "match", "file_id": awakening, "wikidata_id": "Q2474154"}),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "reason is mandatory: {body}"
        );
        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/commands",
            &agent,
            json!({"kind": "match", "file_id": awakening, "wikidata_id": "Q2474154",
                   "reason": "Ordner The Awakening, Kandidat 2011 laut Dateigröße und Laufzeit"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["command"]["state"], "proposed");
        assert_eq!(body["command"]["via_agent"], true);
        crate::contract::assert_tool_output("propose_match", &body);
        let proposal = body["command"]["id"].as_i64().unwrap();
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/v1/commands/{proposal}/approve"),
            &agent,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "agent keys never approve");
        let (_, still) = call(&app, "GET", "/api/v1/files/unmatched", &agent, json!(null)).await;
        assert_eq!(still["files"].as_array().unwrap().len(), 1);
        let (_, open) = call(
            &app,
            "GET",
            "/api/v1/commands?state=proposed",
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(open["commands"][0]["id"], proposal);
        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/v1/commands/{proposal}/approve"),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{body} {:?}",
            http.misses.lock().unwrap()
        );
        assert_eq!(body["command"]["state"], "executed", "{body}");
        assert_eq!(body["command"]["decided_by"], "Daniel");
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/v1/commands/{proposal}/reject"),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "decided once");
        let (_, status_body) = call(
            &app,
            "GET",
            &format!("/api/v1/commands/{proposal}"),
            &agent,
            json!(null),
        )
        .await;
        assert_eq!(status_body["command"]["state"], "executed");
        // Revoking the key ends its access but keeps the record of who proposed.
        let key_id = key["id"].as_i64().unwrap();
        let (status, _) = call(
            &app,
            "DELETE",
            &format!("/api/v1/me/agent-keys/{key_id}"),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = call(&app, "GET", "/api/v1/titles", &agent, json!(null)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (_, kept) = call(
            &app,
            "GET",
            &format!("/api/v1/commands/{proposal}"),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(kept["command"]["via_agent"], true);
        crate::contract::assert_tool_output("proposal_status", &status_body);
        let (_, unmatched) =
            call(&app, "GET", "/api/v1/files/unmatched", &owner, json!(null)).await;
        assert!(unmatched["files"].as_array().unwrap().is_empty());

        // Series detail: episodes from TVmaze, files linked to their episode, sources per field.
        let zeuge = titles["titles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "Der letzte Zeuge")
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        let (_, detail) = call(
            &app,
            "GET",
            &format!("/api/v1/titles/{zeuge}"),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(detail["title"]["tvmaze_id"], 60341);
        crate::contract::assert_tool_output("title_get", &detail);
        assert_eq!(detail["title"]["sources"]["tvmaze_id"], "tvmaze");
        assert!(detail["episodes"].as_array().unwrap().len() >= 2);
        assert!(
            detail["files"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["episode_id"].is_i64())
        );
        assert!(detail["files"][0]["rel_path"].is_string());

        // A viewer limited to the series library sees no film and no paths.
        let mut set = Template::WatchOnly.permission_set();
        set.libraries = Libraries::Only([ids[1]].into());
        let id = state
            .with_store(|s| s.create_account("Gast", AccountKind::Guest, "x", &set))
            .unwrap()
            .unwrap();
        let guest = auth::new_token().unwrap();
        state
            .with_store(|s| s.create_session(id, &guest))
            .unwrap()
            .unwrap();
        let (_, visible) = call(&app, "GET", "/api/v1/titles", &guest, json!(null)).await;
        let kinds: Vec<&str> = visible["titles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, vec!["series", "series"]);
        let film = names.iter().position(|n| n.1 == "movie").unwrap();
        let film_id = titles["titles"][film]["id"].as_i64().unwrap();
        let (status, _) = call(
            &app,
            "GET",
            &format!("/api/v1/titles/{film_id}"),
            &guest,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, detail) = call(
            &app,
            "GET",
            &format!("/api/v1/titles/{zeuge}"),
            &guest,
            json!(null),
        )
        .await;
        assert!(detail["files"][0].get("rel_path").is_none());
        let (_, search) = call(&app, "GET", "/api/v1/titles?q=urmel", &guest, json!(null)).await;
        assert_eq!(search["titles"].as_array().unwrap().len(), 1);
    }
    /// Phase 6 acceptance (R14): a kids profile sees only titles whose age for the server's
    /// country is known and within its limit; unrated titles stay hidden until a parent sets
    /// an age by hand. Applies to lists, search, detail, continue watching and playback.
    #[tokio::test]
    async fn kids_profile_sees_nothing_unrated_or_above_its_age() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{}', 0);
                     INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES
                       (1, 'movie', 'Urmel', 1996, 0, 0), (2, 'movie', 'Memento', 2000, 0, 0),
                       (3, 'series', 'Ohne Freigabe', 2020, 0, 0), (4, 'movie', 'Nur Österreich', 2001, 0, 0);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state) VALUES
                       (1, 1, 'u.mkv', 1, 0, 0, 1, 'matched'), (2, 1, 'm.mkv', 1, 0, 0, 2, 'matched'),
                       (3, 1, 'o.mkv', 1, 0, 0, 3, 'matched'), (4, 1, 'a.mkv', 1, 0, 0, 4, 'matched');",
                    media.path().display()
                ))?;
                let rating = |system: &str, country: &str, age: u8| crate::ratings::Rating {
                    system: system.into(),
                    country: Some(country.into()),
                    value: Some("Q1".into()),
                    label: None,
                    min_age: age,
                };
                s.replace_ratings(1, &[rating("fsk", "DE", 0)])?;
                s.replace_ratings(2, &[rating("fsk", "DE", 16)])?;
                s.replace_ratings(4, &[rating("jmk", "AT", 0)])?;
                Ok::<_, crate::store::StoreError>(())
            })
            .unwrap()
            .unwrap();
        let (_, adult_view) = call(&app, "GET", "/api/v1/titles", &owner, json!(null)).await;
        assert_eq!(adult_view["titles"].as_array().unwrap().len(), 4);

        let (_, kid) = call(
            &app,
            "POST",
            "/api/v1/profiles",
            &owner,
            json!({"name": "Lio", "is_child": true, "max_age": 6}),
        )
        .await;
        // Progress on every file, so "continue watching" would show them all.
        let kid_id = kid["id"].as_i64().unwrap();
        state
            .with_store(|s| {
                for file in 1..=4 {
                    s.save_progress(kid_id, file, 60.0, Some(600.0))?;
                }
                Ok::<_, crate::store::StoreError>(())
            })
            .unwrap()
            .unwrap();
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/v1/profiles/{kid_id}/switch"),
            &owner,
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let visible = |body: &Value, key: &str| -> Vec<String> {
            body[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| {
                    t["name"]
                        .as_str()
                        .or(t["title"].as_str())
                        .unwrap()
                        .to_owned()
                })
                .collect()
        };
        let (_, list) = call(&app, "GET", "/api/v1/titles", &owner, json!(null)).await;
        assert_eq!(visible(&list, "titles"), vec!["Urmel"]);
        let (_, search) = call(&app, "GET", "/api/v1/titles?q=memento", &owner, json!(null)).await;
        assert!(search["titles"].as_array().unwrap().is_empty());
        for hidden in [2, 3, 4] {
            let (status, _) = call(
                &app,
                "GET",
                &format!("/api/v1/titles/{hidden}"),
                &owner,
                json!(null),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "title {hidden}");
            let (status, _) = call(
                &app,
                "POST",
                "/api/v1/playback",
                &owner,
                json!({"file_id": hidden}),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "playback of file {hidden}");
        }
        let (_, cont) = call(&app, "GET", "/api/v1/continue", &owner, json!(null)).await;
        assert_eq!(visible(&cont, "items"), vec!["Urmel"], "{cont}");
        // The kids profile cannot set ages itself.
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/titles/3/age",
            &owner,
            json!({"min_age": 0}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Back to the adult profile: the parent allows the unrated series for ages 6 and up.
        let (_, profiles) = call(&app, "GET", "/api/v1/profiles", &owner, json!(null)).await;
        let adult = profiles["profiles"][0]["id"].as_i64().unwrap();
        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/v1/profiles/{adult}/switch"),
            &owner,
            json!({"password": "geheim123"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/titles/3/age",
            &owner,
            json!({"min_age": 6}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        // A manual age also overrides a rating: Memento stays hidden at 18.
        call(
            &app,
            "PUT",
            "/api/v1/titles/2/age",
            &owner,
            json!({"min_age": 18}),
        )
        .await;
        let (_, detail) = call(&app, "GET", "/api/v1/titles/2", &owner, json!(null)).await;
        assert_eq!(detail["age"], 18);
        assert_eq!(detail["ratings"][0]["system"], "manual");
        crate::contract::assert_tool_output("title_get", &detail);

        call(
            &app,
            "POST",
            &format!("/api/v1/profiles/{kid_id}/switch"),
            &owner,
            json!({}),
        )
        .await;
        let (_, list) = call(&app, "GET", "/api/v1/titles", &owner, json!(null)).await;
        assert_eq!(visible(&list, "titles"), vec!["Ohne Freigabe", "Urmel"]);

        // An age limit on the account works the same without a kids profile.
        let mut set = Template::WatchOnly.permission_set();
        set.max_age = Some(12);
        let teen = state
            .with_store(|s| s.create_account("Teen", AccountKind::Guest, "x", &set))
            .unwrap()
            .unwrap();
        let token = auth::new_token().unwrap();
        state
            .with_store(|s| s.create_session(teen, &token))
            .unwrap()
            .unwrap();
        let (_, list) = call(&app, "GET", "/api/v1/titles", &token, json!(null)).await;
        assert_eq!(visible(&list, "titles"), vec!["Ohne Freigabe", "Urmel"]);
    }

    /// Issues #47 and #48 with Kodi NFO files next to the media. The answers are small
    /// synthetic ones in the shape of the real APIs (the fixture of the other tests has none
    /// for these titles); the test fails on any request that is not listed, so it also proves
    /// that no name search runs when an NFO id settles the match.
    #[tokio::test(flavor = "multi_thread")]
    async fn nfo_ids_match_surely_and_episode_names_follow_the_catalog_language() {
        const WD: &str = "https://www.wikidata.org/w/api.php";
        const TV: &str = "https://api.tvmaze.com";
        let statement = |s: &str| {
            json!({"url": WD, "params": {"action": "query", "list": "search",
                "srsearch": format!("haswbstatement:{s}"), "srlimit": "2", "format": "json"}})
        };
        let hits = |ids: &[&str]| json!({"query": {"search": ids.iter().map(|i| json!({"title": i})).collect::<Vec<_>>()}});
        let with_body = |mut request: Value, body: Value| {
            request["body"] = body;
            request
        };
        let entity = json!({"entities": {"Q900001": {"id": "Q900001",
            "labels": {"de": {"language": "de", "value": "Schöner als zuvor"}},
            "claims": {
                "P31": [{"mainsnak": {"datavalue": {"value": {"id": "Q11424"}}}}],
                "P345": [{"mainsnak": {"datavalue": {"value": "tt1234567"}}}],
                "P577": [{"mainsnak": {"datavalue": {"value": {"time": "+2025-03-01T00:00:00Z"}}}}]},
            "sitelinks": {}}}});
        let fixture = json!({"source": "synthetic, API shapes of Wikidata and TVmaze", "requests": [
            with_body(statement("P345=tt1234567"), hits(&["Q900001"])),
            with_body(json!({"url": WD, "params": {"action": "wbgetentities", "ids": "Q900001",
                "props": "labels|aliases|claims|sitelinks", "format": "json"}}), entity),
            with_body(statement("P345=tt7777777"), hits(&[])),
            with_body(statement("P4947=4321"), hits(&[])),
            with_body(json!({"url": format!("{TV}/lookup/shows"),
                "params": {"thetvdb": "445566"}}), json!({"id": 777})),
            with_body(json!({"url": format!("{TV}/shows/777"), "params": {}}),
                json!({"id": 777, "name": "In Her Car", "premiered": "2025-01-01",
                       "externals": {"imdb": null}})),
            with_body(statement("P8600=777"), hits(&[])),
            with_body(json!({"url": format!("{TV}/shows/777/episodes"), "params": {}}), json!([
                {"id": 1, "season": 1, "number": 1, "name": "Дві сестри", "airdate": "2025-01-01",
                 "rating": {"average": 8.3}},
                {"id": 2, "season": 1, "number": 2, "name": "Сорок", "airdate": "2025-01-08",
                 "rating": {"average": null}},
                {"id": 3, "season": 1, "number": 3, "name": "Three Roads", "airdate": "2025-01-15"}])),
        ]});
        let tools = tempfile::tempdir().unwrap();
        let http = Arc::new(Recorded::from_fixture(&fixture.to_string()));
        let (_dir, state) = state();
        let state: AppState = state
            .with_ffprobe(fake_ffprobe(tools.path()))
            .with_metadata(http.clone());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (status, _) = call(
            &app,
            "PATCH",
            "/api/v1/settings",
            &owner,
            json!({"language": "de"}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let media = tempfile::tempdir().unwrap();
        let (films, series) = (media.path().join("Filme"), media.path().join("Serien"));
        let write = |root: &std::path::Path, rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        // Wikidata knows the IMDb id: a sure match without any name search.
        touch(&films, "More Beautiful (2025)/More.Beautiful.2025.mkv");
        write(
            &films,
            "More Beautiful (2025)/movie.nfo",
            r#"<movie><title>More Beautiful</title><year>2025</year>
               <uniqueid type="imdb" default="true">tt1234567</uniqueid>
               <uniqueid type="tmdb">555</uniqueid></movie>"#,
        );
        // Wikidata does not: the film is created from the NFO, with its IMDb id.
        touch(&films, "Unknown Film (2024)/Unknown.Film.mkv");
        write(
            &films,
            "Unknown Film (2024)/movie.nfo",
            "<movie><title>Unbekannter Film</title><year>2024</year><id>tt7777777</id>\
             <uniqueid type=\"tmdb\">4321</uniqueid></movie>",
        );
        let ep = "In Her Car/Season 01/In Her Car S01E0";
        for n in 1..=3 {
            touch(&series, &format!("{ep}{n}.mkv"));
        }
        write(
            &series,
            "In Her Car/tvshow.nfo",
            "<tvshow><uniqueid type=\"tvdb\">445566</uniqueid></tvshow>",
        );
        write(
            &series,
            &format!("{ep}2.nfo"),
            "<episodedetails><title>Die Fahrt</title><season>1</season></episodedetails>",
        );

        for (name, kind, path) in [("Filme", "movie", &films), ("Serien", "series", &series)] {
            let (status, created) = call(
                &app,
                "POST",
                "/api/v1/libraries",
                &owner,
                json!({"name": name, "kind": kind, "path": path}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
            crate::server::testing::scan(&app, &state, &owner, created["id"].as_i64().unwrap())
                .await;
        }
        let misses = http.misses.lock().unwrap().clone();
        assert!(
            misses.is_empty(),
            "unrecorded requests:\n{}",
            misses.join("\n")
        );
        let (_, unmatched) =
            call(&app, "GET", "/api/v1/files/unmatched", &owner, json!(null)).await;
        assert!(
            unmatched["files"].as_array().unwrap().is_empty(),
            "{unmatched}"
        );
        let reasons: Vec<String> = state
            .with_store(|s| {
                let mut stmt = s
                    .conn()
                    .prepare("SELECT DISTINCT match_reason FROM media_file")
                    .unwrap();
                stmt.query_map([], |r| r.get(0))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
            })
            .unwrap();
        assert_eq!(reasons, vec!["nfo_id"]);

        let (_, titles) = call(&app, "GET", "/api/v1/titles", &owner, json!(null)).await;
        let id_of = |name: &str| {
            titles["titles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("{name} in {titles}"))["id"]
                .as_i64()
                .unwrap()
        };
        let detail = |id: i64| {
            let app = app.clone();
            let owner = owner.clone();
            async move {
                let (_, d) = call(
                    &app,
                    "GET",
                    &format!("/api/v1/titles/{id}"),
                    &owner,
                    json!(null),
                )
                .await;
                crate::contract::assert_tool_output("title_get", &d);
                d
            }
        };
        let known = detail(id_of("Schöner als zuvor")).await;
        assert_eq!(known["title"]["wikidata_id"], "Q900001");
        assert_eq!(known["title"]["sources"]["name"], "wikidata");
        let local = detail(id_of("Unbekannter Film")).await;
        assert_eq!(local["title"]["imdb_id"], "tt7777777");
        assert_eq!(local["title"]["wikidata_id"], Value::Null);
        assert_eq!(local["title"]["year"], 2024);
        assert_eq!(local["title"]["sources"]["name"], "file");
        assert_eq!(local["files"].as_array().unwrap().len(), 1);

        // #48: no name in a script the German catalog does not use, the NFO's name wins,
        // a Latin TVmaze name stays.
        let show = detail(id_of("In Her Car")).await;
        assert_eq!(show["title"]["tvmaze_id"], 777);
        let names: Vec<Value> = show["episodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].clone())
            .collect();
        assert_eq!(
            names,
            vec![json!(null), json!("Die Fahrt"), json!("Three Roads")]
        );
        // Episode scores from TVmaze; an episode without enough votes has none.
        let scores: Vec<Value> = show["episodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["score"].clone())
            .collect();
        assert_eq!(scores, vec![json!(8.3), json!(null), json!(null)]);
        let file = show["files"][0]["id"].as_i64().unwrap();
        let heading = state
            .with_store(|s| s.file_heading(file))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(heading.episode_name, None);
        // The same names in a catalog language written in Cyrillic stay as TVmaze has them.
        state
            .with_store(|s| s.set_setting("language", "uk"))
            .unwrap()
            .unwrap();
        let (_, uk) = call(
            &app,
            "GET",
            &format!("/api/v1/titles/{}", id_of("In Her Car")),
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(uk["episodes"][0]["name"], "Дві сестри");
    }

    /// A match confirmed by hand queues what an automatic match run queues: cover art, the facts
    /// and the intro and credits analysis, so the file does not wait for the next scan.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_match_by_hand_queues_art_facts_and_markers() {
        let tools = tempfile::tempdir().unwrap();
        let http = Arc::new(Recorded::from_fixture(FIXTURE));
        let (dir, state) = state();
        let state: AppState = state
            .with_data_dir(dir.path().to_path_buf())
            .with_ffprobe(fake_ffprobe(tools.path()))
            .with_metadata(http.clone());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let films = media.path().join("Filme");
        touch(&films, "The Awakening/The Awakening.mkv");
        let (status, created) = call(
            &app,
            "POST",
            "/api/v1/libraries",
            &owner,
            json!({"name": "Filme", "kind": "movie", "path": films}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        crate::server::testing::scan(&app, &state, &owner, created["id"].as_i64().unwrap()).await;
        let (_, unmatched) =
            call(&app, "GET", "/api/v1/files/unmatched", &owner, json!(null)).await;
        let file = unmatched["files"][0]["id"].as_i64().unwrap();
        let last_job = |state: &AppState| -> i64 {
            state
                .with_store(|s| {
                    s.conn()
                        .query_row("SELECT COALESCE(MAX(id), 0) FROM job", [], |r| r.get(0))
                })
                .unwrap()
                .unwrap()
        };
        let before = last_job(&state);

        let (status, body) = call(
            &app,
            "POST",
            &format!("/api/v1/files/{file}/match"),
            &owner,
            json!({"wikidata_id": "Q2474154"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for key in ["artwork_backfill", "facts_backfill", "markers"] {
            let queued: i64 = state
                .with_store(|s| {
                    s.conn().query_row(
                        "SELECT COUNT(*) FROM job
                         WHERE key = ?1 AND (id > ?2 OR state IN ('pending', 'leased'))",
                        rusqlite::params![key, before],
                        |r| r.get(0),
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(queued, 1, "{key} after a match by hand");
        }
    }
}
