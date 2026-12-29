//! Provider history imports (M4 phase 2, R15, ADR 0005).
//!
//! The self-build app fetches the viewing history from the provider on the device and sends
//! only normalized entries; no provider session ever reaches the server (Q08). The server keeps
//! the entries per profile, matches them to titles (own catalog first, then open metadata in a
//! job) and leaves the rest for a person. A different provider account is refused until the
//! person confirms it, so nothing is imported silently into the wrong history.

use std::collections::{BTreeSet, HashMap};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use symmedia_domain::matching;

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::catalog;
use crate::library::LibraryKind;
use crate::metadata::{Catalog, Kind, MetaError};
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Providers whose history the self-build app can fetch (WatchCore connectors).
pub const PROVIDERS: &[&str] = &["netflix", "prime_video", "crunchyroll", "mubi"];
const MAX_ENTRIES: usize = 10_000;
const MAX_TEXT: usize = 300;
/// 2000-01-01: older timestamps are broken data, not history.
const EARLIEST: i64 = 946_684_800;

#[derive(Deserialize)]
pub(crate) struct ImportBody {
    provider: String,
    /// Opaque, stable id of the provider account and profile (the app hashes it).
    account_key: String,
    account_label: Option<String>,
    #[serde(default)]
    confirm_account_change: bool,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    /// Film title or, for an episode, the show title.
    pub title: String,
    /// `movie`, `episode` or `unknown` (default).
    pub kind: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub episode_title: Option<String>,
    pub watched_at: i64,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ImportReport {
    pub imported: usize,
    pub duplicates: usize,
    pub matched: usize,
    pub pending: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OpenGroup {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub sources: Vec<String>,
    pub entries: i64,
    pub last_watched_at: i64,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProviderLink {
    pub provider: String,
    pub account_label: Option<String>,
    pub last_import_at: i64,
    pub open: i64,
}

/// `movie`, `series` or `unknown`: what a group can match.
fn kind_class(kind: &str) -> &'static str {
    match kind {
        "movie" => "movie",
        "episode" => "series",
        _ => "unknown",
    }
}

fn digest(parts: &[&str], len: usize) -> String {
    let joined = parts.join("\u{1f}");
    hex::encode(Sha256::digest(joined.as_bytes()))[..len].to_owned()
}

pub fn group_key(kind: &str, title: &str) -> String {
    digest(&[kind_class(kind), &matching::norm(title)], 24)
}

fn item_key(kind: &str, e: &Entry) -> String {
    let season = e.season.map(|s| s.to_string()).unwrap_or_default();
    let episode = e.episode.map(|n| n.to_string()).unwrap_or_default();
    let episode_title = matching::norm(e.episode_title.as_deref().unwrap_or(""));
    digest(
        &[
            kind,
            &matching::norm(&e.title),
            &season,
            &episode,
            &episode_title,
        ],
        32,
    )
}

fn clean(text: Option<&str>) -> Option<String> {
    text.map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(MAX_TEXT).collect())
}

impl Store {
    /// `Ok(None)` when the account is new or the same; `Ok(Some(label))` names the known one.
    pub fn provider_account_conflict(
        &self,
        profile_id: i64,
        provider: &str,
        account_key: &str,
    ) -> Result<Option<Option<String>>, StoreError> {
        let known: Option<(String, Option<String>)> = self
            .conn()
            .query_row(
                "SELECT account_key, account_label FROM provider_link WHERE profile_id = ?1 AND provider = ?2",
                params![profile_id, provider],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(match known {
            Some((key, label)) if key != account_key => Some(label),
            _ => None,
        })
    }

    pub fn save_provider_link(
        &self,
        profile_id: i64,
        provider: &str,
        account_key: &str,
        account_label: Option<&str>,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO provider_link (profile_id, provider, account_key, account_label, last_import_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (profile_id, provider) DO UPDATE SET account_key = excluded.account_key,
                account_label = excluded.account_label, last_import_at = excluded.last_import_at",
            params![profile_id, provider, account_key, account_label, auth::now()],
        )?;
        Ok(())
    }

    /// Stores new entries as `pending`; returns (new, duplicates).
    pub fn insert_provider_entries(
        &self,
        profile_id: i64,
        provider: &str,
        entries: &[Entry],
    ) -> Result<(usize, usize), StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        let mut added = 0;
        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO view_event (profile_id, source, item_key, watched_at, match_state,
                    group_key, label, kind_hint, season, episode_number, episode_title)
                 VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for e in entries {
                let kind = e.kind.as_deref().unwrap_or("unknown");
                added += stmt.execute(params![
                    profile_id,
                    provider,
                    item_key(kind, e),
                    e.watched_at,
                    group_key(kind, &e.title),
                    e.title.trim(),
                    kind,
                    e.season,
                    e.episode,
                    clean(e.episode_title.as_deref()),
                ])?;
            }
        }
        tx.commit()?;
        Ok((added, entries.len() - added))
    }

    /// Open groups of a profile: (group_key, label, kind) of `pending` entries.
    fn pending_groups(&self, profile_id: i64) -> Result<Vec<(String, String, String)>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT group_key, MIN(label), MIN(kind_hint) FROM view_event
             WHERE profile_id = ?1 AND match_state = 'pending' GROUP BY group_key",
        )?;
        let rows = stmt.query_map([profile_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Matches pending groups against titles the server already knows; exactly one title with
    /// the same normalized name (and fitting kind) wins. Returns the matched entries.
    pub fn match_pending_locally(&self, profile_id: i64) -> Result<usize, StoreError> {
        let groups = self.pending_groups(profile_id)?;
        if groups.is_empty() {
            return Ok(0);
        }
        let mut by_key: HashMap<String, BTreeSet<(i64, String)>> = HashMap::new();
        {
            let mut stmt = self
                .conn()
                .prepare("SELECT id, kind, name, original_name FROM title")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (id, kind, name, original) = row?;
                for n in std::iter::once(name).chain(original) {
                    for key in matching::keys(&n) {
                        by_key.entry(key).or_default().insert((id, kind.clone()));
                    }
                }
            }
        }
        let mut matched = 0;
        for (group, label, kind) in groups {
            let class = kind_class(&kind);
            let found: BTreeSet<i64> = matching::keys(&label)
                .iter()
                .filter_map(|k| by_key.get(k))
                .flatten()
                .filter(|(_, k)| class == "unknown" || k == class)
                .map(|(id, _)| *id)
                .collect();
            if found.len() == 1 {
                matched += self.assign_group(profile_id, &group, *found.first().unwrap())?;
            }
        }
        Ok(matched)
    }

    /// Assigns all open entries of a group to a title and resolves their episodes.
    pub fn assign_group(
        &self,
        profile_id: i64,
        group: &str,
        title_id: i64,
    ) -> Result<usize, StoreError> {
        let changed = self.conn().execute(
            "UPDATE view_event SET title_id = ?3, match_state = 'matched'
             WHERE profile_id = ?1 AND group_key = ?2 AND match_state IN ('pending', 'unmatched')",
            params![profile_id, group, title_id],
        )?;
        self.conn().execute(
            "UPDATE view_event SET episode_id = (SELECT e.id FROM episode e WHERE e.title_id = ?3
                AND e.season = view_event.season AND e.number = view_event.episode_number)
             WHERE profile_id = ?1 AND group_key = ?2 AND title_id = ?3 AND episode_id IS NULL
                AND season IS NOT NULL AND episode_number IS NOT NULL",
            params![profile_id, group, title_id],
        )?;
        // Netflix names episodes instead of numbering them: compare names within the season.
        let mut stmt = self.conn().prepare(
            "SELECT id, season, episode_title FROM view_event WHERE profile_id = ?1 AND group_key = ?2
                AND title_id = ?3 AND episode_id IS NULL AND episode_title IS NOT NULL",
        )?;
        let named: Vec<(i64, Option<i64>, String)> = stmt
            .query_map(params![profile_id, group, title_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        if !named.is_empty() {
            let episodes = self.episodes(title_id)?;
            for (event, season, name) in named {
                let wanted = matching::norm(&name);
                let hits: Vec<i64> = episodes
                    .iter()
                    .filter(|e| season.is_none_or(|s| i64::from(e.season) == s))
                    .filter(|e| e.name.as_deref().map(matching::norm).as_deref() == Some(&wanted))
                    .map(|e| e.id)
                    .collect();
                if let [only] = hits.as_slice() {
                    self.conn().execute(
                        "UPDATE view_event SET episode_id = ?2 WHERE id = ?1",
                        params![event, only],
                    )?;
                }
            }
        }
        Ok(changed)
    }

    pub fn mark_group(
        &self,
        profile_id: i64,
        group: &str,
        state: &str,
    ) -> Result<usize, StoreError> {
        Ok(self.conn().execute(
            "UPDATE view_event SET match_state = ?3, title_id = NULL, episode_id = NULL
             WHERE profile_id = ?1 AND group_key = ?2 AND match_state IN ('pending', 'unmatched')",
            params![profile_id, group, state],
        )?)
    }

    pub fn open_groups(&self, profile_id: i64) -> Result<Vec<OpenGroup>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT group_key, MIN(label), MIN(kind_hint), GROUP_CONCAT(DISTINCT source), COUNT(*),
                    MAX(watched_at), MIN(match_state)
             FROM view_event WHERE profile_id = ?1 AND match_state IN ('pending', 'unmatched')
             GROUP BY group_key ORDER BY MAX(watched_at) DESC",
        )?;
        let rows = stmt.query_map([profile_id], |row| {
            let sources: String = row.get(3)?;
            let mut sources: Vec<String> = sources.split(',').map(str::to_owned).collect();
            sources.sort();
            let kind: String = row.get(2)?;
            Ok(OpenGroup {
                key: row.get(0)?,
                label: row.get(1)?,
                kind: kind_class(&kind).to_owned(),
                sources,
                entries: row.get(4)?,
                last_watched_at: row.get(5)?,
                // 'pending' sorts before 'unmatched': a group still waiting on the lookup.
                state: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn provider_links(&self, profile_id: i64) -> Result<Vec<ProviderLink>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT l.provider, l.account_label, l.last_import_at,
                    (SELECT COUNT(DISTINCT v.group_key) FROM view_event v WHERE v.profile_id = l.profile_id
                       AND v.source = l.provider AND v.match_state IN ('pending', 'unmatched'))
             FROM provider_link l WHERE l.profile_id = ?1 ORDER BY l.provider",
        )?;
        let rows = stmt.query_map([profile_id], |row| {
            Ok(ProviderLink {
                provider: row.get(0)?,
                account_label: row.get(1)?,
                last_import_at: row.get(2)?,
                open: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn validate(body: &ImportBody) -> Result<(), ApiError> {
    if !PROVIDERS.contains(&body.provider.as_str()) {
        return Err(ApiError::invalid(format!(
            "provider must be one of {}",
            PROVIDERS.join(", ")
        )));
    }
    let key = body.account_key.trim();
    if key.is_empty() || key.len() > 128 {
        return Err(ApiError::invalid(
            "account_key must have 1 to 128 characters",
        ));
    }
    if body.entries.len() > MAX_ENTRIES {
        return Err(ApiError::invalid(format!(
            "at most {MAX_ENTRIES} entries per request"
        )));
    }
    let latest = auth::now() + 86_400;
    for (i, e) in body.entries.iter().enumerate() {
        let bad = |what: &str| ApiError::invalid(format!("entry {i}: {what}"));
        let title = e.title.trim();
        if title.is_empty() || title.chars().count() > MAX_TEXT {
            return Err(bad("title must have 1 to 300 characters"));
        }
        if !matches!(
            e.kind.as_deref(),
            None | Some("movie" | "episode" | "unknown")
        ) {
            return Err(bad("kind must be movie, episode or unknown"));
        }
        if !(EARLIEST..=latest).contains(&e.watched_at) {
            return Err(bad("watched_at is not a plausible time"));
        }
        if e.season.is_some_and(|s| !(0..=1000).contains(&s))
            || e.episode.is_some_and(|n| !(0..=100_000).contains(&n))
        {
            return Err(bad("season or episode out of range"));
        }
    }
    Ok(())
}

const JOB_KIND: &str = "history_match";

/// One job per newest entry: a job that runs has read its groups already, so entries that came
/// since need another one.
fn enqueue_lookup(state: &AppState, profile_id: i64) -> Result<(), ApiError> {
    state
        .with_store(|s| -> Result<(), StoreError> {
            let newest: i64 = s.conn().query_row(
                "SELECT COALESCE(MAX(id), 0) FROM view_event
                 WHERE profile_id = ?1 AND match_state = 'pending'",
                [profile_id],
                |r| r.get(0),
            )?;
            s.enqueue_job(
                JOB_KIND,
                &format!("{JOB_KIND}:{profile_id}:{newest}"),
                &json!({ "profile_id": profile_id }),
                auth::now(),
            )?;
            Ok(())
        })?
        .map_err(ApiError::internal)?;
    crate::jobs::wake(state);
    Ok(())
}

pub(crate) async fn import(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<ImportBody>,
) -> Result<Json<Value>, ApiError> {
    validate(&body)?;
    let profile = caller.need_profile()?;
    let label = clean(body.account_label.as_deref());
    let report = state.with_store(|s| -> Result<ImportReport, ApiError> {
        let conflict = s
            .provider_account_conflict(profile, &body.provider, body.account_key.trim())
            .map_err(ApiError::internal)?;
        if let Some(known) = conflict
            && !body.confirm_account_change
        {
            return Err(ApiError::conflict(
                "provider_account_changed",
                "this profile imports from another account of this provider; confirm the change",
            )
            .with_details(json!({ "known_account": known, "new_account": label })));
        }
        s.save_provider_link(
            profile,
            &body.provider,
            body.account_key.trim(),
            label.as_deref(),
        )
        .map_err(ApiError::internal)?;
        let (imported, duplicates) = s
            .insert_provider_entries(profile, &body.provider, &body.entries)
            .map_err(ApiError::internal)?;
        let matched = s
            .match_pending_locally(profile)
            .map_err(ApiError::internal)?;
        let pending = s
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM view_event WHERE profile_id = ?1 AND match_state = 'pending'",
                [profile],
                |r| r.get::<_, i64>(0),
            )
            .map_err(ApiError::internal)? as usize;
        Ok(ImportReport {
            imported,
            duplicates,
            matched,
            pending,
        })
    })??;
    if report.pending > 0 {
        enqueue_lookup(&state, profile)?;
    }
    Ok(api::ok(json!(report)))
}

pub(crate) async fn providers(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let links = match caller.profile {
        Some(p) => state
            .with_store(|s| s.provider_links(p))?
            .map_err(ApiError::internal)?,
        None => Vec::new(),
    };
    Ok(api::ok(json!({ "providers": links })))
}

pub(crate) async fn unmatched(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let groups = match caller.profile {
        Some(p) => state
            .with_store(|s| s.open_groups(p))?
            .map_err(ApiError::internal)?,
        None => Vec::new(),
    };
    Ok(api::ok(json!({ "groups": groups })))
}

#[derive(Deserialize)]
pub(crate) struct Decision {
    title_id: Option<i64>,
    #[serde(default)]
    ignore: bool,
}

pub(crate) async fn decide(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<Decision>,
) -> Result<StatusCode, ApiError> {
    let profile = caller.need_profile()?;
    let changed = state.with_store(|s| -> Result<usize, ApiError> {
        match (body.title_id, body.ignore) {
            (Some(title), false) => {
                if !s
                    .title_visible(title, &caller.effective)
                    .map_err(ApiError::internal)?
                {
                    return Err(ApiError::not_found());
                }
                s.assign_group(profile, &key, title)
                    .map_err(ApiError::internal)
            }
            (None, true) => s
                .mark_group(profile, &key, "ignored")
                .map_err(ApiError::internal),
            _ => Err(ApiError::invalid("send either title_id or ignore")),
        }
    })??;
    if changed == 0 {
        return Err(ApiError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Job `history_match`: looks the open groups of one profile up in open metadata (films in
/// Wikidata, series in TVmaze). Only an exact name match with a single hit is taken; the rest
/// waits for a person. An unreachable source keeps the entries pending for the retry.
pub fn run_lookup(state: &AppState, profile_id: i64) -> Result<Value, String> {
    let groups = state
        .with_store(|s| s.pending_groups(profile_id))
        .map_err(|e| e.code().to_owned())?
        .map_err(|e| e.to_string())?;
    let language = state
        .with_store(|s| s.language())
        .map_err(|e| e.code().to_owned())?
        .unwrap_or_else(|_| "en".into());
    let catalog = Catalog::new(state.metadata(), &language);
    let (mut matched, mut unmatched) = (0, 0);
    for (group, label, kind) in groups {
        let kinds: &[Kind] = match kind_class(&kind) {
            "movie" => &[Kind::Movie],
            "series" => &[Kind::Series],
            _ => &[Kind::Series, Kind::Movie],
        };
        let mut exact = Vec::new();
        for k in kinds {
            let found = catalog.discover(&label, *k).map_err(|e| match e {
                MetaError::Unavailable(m) => format!("metadata unavailable: {m}"),
                other => other.to_string(),
            })?;
            exact.extend(
                found
                    .into_iter()
                    .filter(|f| matching::sim(&label, &[f.name.as_str()]) >= 1.0),
            );
        }
        let title = match exact.as_slice() {
            [only] => {
                let (lib_kind, id) = match only.kind {
                    Kind::Movie => (LibraryKind::Movie, only.wikidata_id.clone()),
                    Kind::Series => (LibraryKind::Series, only.tvmaze_id.map(|i| i.to_string())),
                    // Provider history names films and series only.
                    Kind::Book => (LibraryKind::Book, None),
                };
                match id {
                    Some(id) => catalog::import_title(&catalog, state, lib_kind, &id)
                        .map_err(|e| e.to_string())?,
                    None => None,
                }
            }
            _ => None,
        };
        let outcome = state
            .with_store(|s| match title {
                Some(t) => s.assign_group(profile_id, &group, t).map(|n| (n, 0)),
                None => s
                    .mark_group(profile_id, &group, "unmatched")
                    .map(|n| (0, n)),
            })
            .map_err(|e| e.code().to_owned())?
            .map_err(|e| e.to_string())?;
        matched += outcome.0;
        unmatched += outcome.1;
    }
    Ok(json!({ "profile_id": profile_id, "matched": matched, "unmatched": unmatched }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::metadata::recorded::Recorded;
    use crate::server::testing::*;
    use crate::server::{AppState, router};

    const FIXTURE: &str = include_str!("../tests/fixtures/metadata_recorded.json");

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(app, request(method, uri, Some(token), body)).await
    }

    /// Catalog with "Urmel" (movie, in the library) and "Memento" (movie, not in the library).
    fn seed(state: &AppState) {
        let media = tempfile::tempdir().unwrap();
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{}', 0);
                     INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES
                       (1, 'movie', 'Urmel', 1996, 0, 0), (2, 'movie', 'Memento', 2000, 0, 0);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state)
                       VALUES (1, 1, 'u.mkv', 1, 0, 0, 1, 'matched');",
                    media.path().display()
                ))
            })
            .unwrap()
            .unwrap();
    }

    fn netflix(entries: Value) -> Value {
        json!({"provider": "netflix", "account_key": "a1", "account_label": "Daniel", "entries": entries})
    }

    #[tokio::test]
    async fn import_is_idempotent_matches_known_titles_and_keeps_the_rest_open() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        seed(&state);
        let entries = json!([
            {"title": "Memento", "kind": "movie", "watched_at": 1_700_000_000},
            {"title": "urmel", "watched_at": 1_700_100_000},
            {"title": "Unbekannte Serie", "kind": "episode", "season": 1, "episode": 2, "watched_at": 1_700_200_000},
            {"title": "Unbekannte Serie", "kind": "episode", "season": 1, "episode": 3, "watched_at": 1_700_300_000},
        ]);
        let (status, report) = call(
            &app,
            "POST",
            "/api/v1/history/imports",
            &owner,
            netflix(entries.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{report}");
        assert_eq!(
            (
                report["imported"].as_i64(),
                report["matched"].as_i64(),
                report["pending"].as_i64()
            ),
            (Some(4), Some(2), Some(2)),
            "{report}"
        );
        let (_, again) = call(
            &app,
            "POST",
            "/api/v1/history/imports",
            &owner,
            netflix(entries),
        )
        .await;
        assert_eq!(
            (again["imported"].as_i64(), again["duplicates"].as_i64()),
            (Some(0), Some(4))
        );

        let (_, history) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        let items = history["items"].as_array().unwrap();
        let names: Vec<&str> = items.iter().map(|i| i["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["Urmel", "Memento"], "{history}");
        assert_eq!(items[0]["sources"], json!(["netflix"]));
        assert_eq!(
            items[1]["in_library"], false,
            "seen at Netflix, not in the library"
        );

        let (_, open) = call(
            &app,
            "GET",
            "/api/v1/history/unmatched",
            &owner,
            json!(null),
        )
        .await;
        let groups = open["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{open}");
        assert_eq!(
            (
                groups[0]["label"].as_str(),
                groups[0]["entries"].as_i64(),
                groups[0]["kind"].as_str()
            ),
            (Some("Unbekannte Serie"), Some(2), Some("series"))
        );

        // A person assigns the group; a title outside the age limit or unknown is refused.
        let key = groups[0]["key"].as_str().unwrap();
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/v1/history/unmatched/{key}/match"),
            &owner,
            json!({"title_id": 99}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/v1/history/unmatched/{key}/match"),
            &owner,
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            &app,
            "POST",
            &format!("/api/v1/history/unmatched/{key}/match"),
            &owner,
            json!({"ignore": true}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, open) = call(
            &app,
            "GET",
            "/api/v1/history/unmatched",
            &owner,
            json!(null),
        )
        .await;
        assert!(open["groups"].as_array().unwrap().is_empty());

        let (_, links) = call(
            &app,
            "GET",
            "/api/v1/history/providers",
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(links["providers"][0]["provider"], "netflix");
        assert_eq!(links["providers"][0]["account_label"], "Daniel");
    }

    #[tokio::test]
    async fn another_provider_account_needs_confirmation_and_bad_entries_import_nothing() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        seed(&state);
        let one = json!([{"title": "Memento", "kind": "movie", "watched_at": 1_700_000_000}]);
        call(
            &app,
            "POST",
            "/api/v1/history/imports",
            &owner,
            netflix(one.clone()),
        )
        .await;
        let other = json!({"provider": "netflix", "account_key": "b2", "account_label": "Ida", "entries": one});
        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/history/imports",
            &owner,
            other.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "provider_account_changed");
        assert_eq!(body["error"]["details"]["known_account"], "Daniel");
        let mut confirmed = other;
        confirmed["confirm_account_change"] = json!(true);
        let (status, _) = call(&app, "POST", "/api/v1/history/imports", &owner, confirmed).await;
        assert_eq!(status, StatusCode::OK);

        for (bad, why) in [
            (
                json!({"provider": "disney", "account_key": "a", "entries": []}),
                "unknown provider",
            ),
            (
                netflix(json!([{"title": " ", "watched_at": 1_700_000_000}])),
                "empty title",
            ),
            (
                netflix(json!([{"title": "X", "watched_at": 12}])),
                "implausible time",
            ),
            (
                netflix(json!([{"title": "X", "kind": "film", "watched_at": 1_700_000_000}])),
                "kind",
            ),
        ] {
            let (status, _) = call(&app, "POST", "/api/v1/history/imports", &owner, bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
        }
        let count: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM view_event", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(count, 1, "duplicates and refused requests add nothing");
    }

    fn entry(title: &str, episode: i64) -> super::Entry {
        super::Entry {
            title: title.into(),
            kind: Some("episode".into()),
            season: Some(1),
            episode: Some(episode),
            episode_title: Some(format!("Folge {episode}")),
            watched_at: 1_700_000_000 + episode,
        }
    }

    /// #75: the job that runs has read its groups; what arrives now gets its own.
    #[test]
    fn an_import_during_the_matching_is_matched_as_well() {
        let (_dir, state) = state();
        let store = |title: &str| {
            let entries = [entry(title, 1)];
            state
                .with_store(|s| s.insert_provider_entries(1, "netflix", &entries))
                .unwrap()
                .unwrap();
            super::enqueue_lookup(&state, 1).unwrap();
        };
        let claim = || {
            state
                .with_store(|s| s.claim_job(crate::auth::now()))
                .unwrap()
                .unwrap()
        };
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                         VALUES (1, 'A', 'owner', 'x', 'active', '{}', 0);
                     INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'A');",
                )
            })
            .unwrap()
            .unwrap();
        store("Erste Serie");
        let running = claim().expect("the first import is matched");
        // Asked again without anything new: the running job knows these entries.
        super::enqueue_lookup(&state, 1).unwrap();
        assert!(claim().is_none());
        store("Zweite Serie");
        let next = claim().expect("the second import does not wait for a third");
        assert_ne!(running.id, next.id);
        assert_eq!(next.payload["profile_id"], 1);
    }

    /// #75: the same name can belong to two titles; assigning what is open leaves the rest alone.
    #[test]
    fn assigning_a_group_leaves_entries_of_another_title_alone() {
        let (_dir, state) = state();
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                             VALUES (1, 'A', 'owner', 'x', 'active', '{}', 0);
                         INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'A');
                         INSERT INTO title (id, kind, name, created_at, updated_at) VALUES
                             (1, 'series', 'Serie', 0, 0), (2, 'series', 'Serie', 0, 0);
                         INSERT INTO episode (id, title_id, season, number, name) VALUES
                             (21, 2, 1, 1, 'Folge 1'), (22, 2, 1, 2, 'Folge 2'), (23, 2, 1, 3, 'Folge 3');",
                    )
                    .unwrap();
                let mut by_name = entry("Serie", 2);
                by_name.episode = None;
                s.insert_provider_entries(1, "netflix", &[entry("Serie", 1), by_name])
                    .unwrap();
                let group = super::group_key("episode", "Serie");
                // Title 1 has no episodes yet, so its entries stay without one.
                assert_eq!(s.assign_group(1, &group, 1).unwrap(), 2);
                s.insert_provider_entries(1, "netflix", &[entry("Serie", 3)])
                    .unwrap();
                assert_eq!(s.assign_group(1, &group, 2).unwrap(), 1);
                let mut q = s
                    .conn()
                    .prepare("SELECT title_id, episode_id FROM view_event ORDER BY id")
                    .unwrap();
                let rows: Vec<(i64, Option<i64>)> = q
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(rows, [(1, None), (1, None), (2, Some(23))]);
            })
            .unwrap();
    }

    /// The lookup job with real recorded TVmaze answers: an exact single hit is imported into the
    /// catalog with its episodes and the entries land on the right episode; no hit stays open.
    #[tokio::test(flavor = "multi_thread")]
    async fn lookup_imports_an_exact_series_and_resolves_episodes() {
        let (_dir, state) = state();
        let http = Arc::new(Recorded::from_fixture(FIXTURE));
        let state: AppState = state.with_metadata(http.clone());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        call(
            &app,
            "PATCH",
            "/api/v1/settings",
            &owner,
            json!({"language": "de"}),
        )
        .await;
        let entries = json!([
            {"title": "Der letzte Zeuge", "kind": "episode", "season": 1, "episode": 2, "watched_at": 1_700_000_000},
        ]);
        let (_, report) = call(
            &app,
            "POST",
            "/api/v1/history/imports",
            &owner,
            netflix(entries),
        )
        .await;
        assert_eq!(report["pending"], 1, "{report}");
        let (_, me) = call(&app, "GET", "/api/v1/me", &owner, json!(null)).await;
        let profile = me["profile_id"].as_i64().unwrap();
        let worker = state.clone();
        let outcome = tokio::task::spawn_blocking(move || super::run_lookup(&worker, profile))
            .await
            .unwrap();
        assert!(
            outcome.is_ok(),
            "{outcome:?}, misses {:?}",
            http.misses.lock().unwrap()
        );
        let (_, history) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        assert_eq!(history["items"][0]["name"], "Der letzte Zeuge", "{history}");
        let episode: Option<i64> = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT e.number FROM view_event v JOIN episode e ON e.id = v.episode_id",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .ok();
        assert_eq!(episode, Some(2));
    }
}
