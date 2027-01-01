//! Wishes and requests (M2a phase 2; R01, R52, D63; ADR 0003). A wish is a command of kind
//! `wanted`: members propose it, an account with `approve` decides, and accounts with the auto
//! right for the kind skip the approval. Executing it creates a `wanted` row; only then does
//! acquisition watch for the title. Every wish counts against the account's quota (rolling
//! window) unless it was rejected.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::books::BookFormat;
use symmedia_domain::permissions::{Libraries, Permission, PermissionSet, RequestKind};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::metadata::{Catalog, DISCOVER_LIMIT, EpisodeInfo, Kind, MetaError, TitleInfo};
use crate::replacement::Replacement;
use crate::search_filter::{DiscoverFilter, DiscoverInput};
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::wanted_scope::{SeriesScope, json_column};

pub(crate) const DEFAULT_DOWNLOAD_HEIGHT: &str = "download.default_height";
pub(crate) const DOWNLOAD_HEIGHTS: [u32; 3] = [720, 1080, 2160];

impl Store {
    pub(crate) fn default_download_height(&self) -> Result<Option<u32>, StoreError> {
        Ok(self
            .setting(DEFAULT_DOWNLOAD_HEIGHT)?
            .and_then(|s| s.parse().ok())
            .filter(|h| DOWNLOAD_HEIGHTS.contains(h)))
    }
}

/// What the server knows about a wished title; ids come from the open sources, never the client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WishTitle {
    pub kind: RequestKind,
    pub name: String,
    pub year: Option<i32>,
    pub wikidata_id: Option<String>,
    pub tvmaze_id: Option<i64>,
    pub imdb_id: Option<String>,
    /// Books: the wished format; a work's E-Book and audiobook are separate wishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<BookFormat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SeriesScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<Replacement>,
}

impl WishTitle {
    fn from_info(kind: RequestKind, info: TitleInfo) -> Self {
        Self {
            kind,
            name: info.name,
            year: info.year,
            wikidata_id: info.wikidata_id,
            tvmaze_id: info.tvmaze_id,
            imdb_id: info.imdb_id,
            format: None,
            authors: Vec::new(),
            quality_height: None,
            scope: None,
            replacement: None,
        }
    }

    fn format_str(&self) -> &'static str {
        self.format.map_or("", BookFormat::as_str)
    }
}

#[derive(Debug, Serialize)]
pub struct Wanted {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub year: Option<i32>,
    pub wikidata_id: Option<String>,
    pub tvmaze_id: Option<i64>,
    pub state: String,
    pub requested_by: Option<String>,
    pub title_id: Option<i64>,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<SeriesScope>,
    /// When acquisition last searched for this wish, how many releases it found and how many of
    /// them the rules accepted (#91); none until the first search ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_search_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_search_candidates: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_search_accepted: Option<i64>,
    /// Wished only to watch it now (D108): fetched as watched, removed unless kept.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub watch_now: bool,
    /// Made by the server to replace a film by a better version.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quality_rule: bool,
    /// Why the last search took nothing although it found the title (#94).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nothing_fits: Option<crate::rules::NothingFits>,
}

/// A wish as a request: the command plus the title it names.
#[derive(Debug, Serialize)]
pub struct WishRequest {
    pub id: i64,
    pub state: String,
    pub title: Value,
    pub note: String,
    pub requested_by: Option<String>,
    pub via_agent: bool,
    pub created_at: i64,
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub result: Option<Value>,
    /// What acquisition does with an accepted wish: `monitored`, `downloading`, `available`,
    /// `cancelled`; none before it is accepted.
    pub wanted_state: Option<String>,
    /// Progress (0 to 1) of the running download while `downloading`; no release names, so
    /// the apps can show it (D34).
    pub progress: Option<f64>,
    pub download_state: Option<String>,
    pub eta_seconds: Option<i64>,
    /// The catalog title once the wish is in the library, so the apps can open it.
    pub title_id: Option<i64>,
    /// An open wish made only to watch the film now (D108): it ends after a day unless kept.
    pub watch_now: bool,
    /// Made by the server to replace a film by a better version.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quality_rule: bool,
    /// Why the last search took nothing although it found the title (#94).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nothing_fits: Option<crate::rules::NothingFits>,
}

/// Why a wish cannot be made; the code goes to the client.
#[derive(Debug, PartialEq, Eq)]
pub enum Conflict {
    /// The title is already in the catalog.
    Present,
    /// Acquisition already watches for it.
    Wanted,
    /// An open request names it.
    Requested,
    TargetChanged,
}

impl Conflict {
    pub(crate) fn error(&self) -> ApiError {
        match self {
            Self::Present => ApiError::conflict("already_present", "this title is already here"),
            Self::Wanted => ApiError::conflict("already_wanted", "this title is already wished"),
            Self::TargetChanged => ApiError::conflict(
                "replacement_changed",
                "the original file no longer matches the request",
            ),
            Self::Requested => {
                ApiError::conflict("already_requested", "a request for this title is open")
            }
        }
    }
}

/// Whether a stored book has this title and one of these authors. Without an author on either
/// side it is not known to be the same book: many share a short title.
fn same_book(name: &str, authors: &[String], stored_name: &str, stored_authors: &str) -> bool {
    use symmedia_domain::matching::norm;
    let (a, b) = (norm(name), norm(stored_name));
    if a != b || (a.is_empty() && name != stored_name) {
        return false;
    }
    let stored: Vec<String> = serde_json::from_str(stored_authors).unwrap_or_default();
    authors
        .iter()
        .any(|a| stored.iter().any(|b| crate::metadata::same_person(a, b)))
}

fn kind_str(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Movie => "movie",
        RequestKind::Series => "series",
        RequestKind::Book => "book",
    }
}

const WANTED_COLUMNS: &str = "w.id, w.kind, w.name, w.year, w.wikidata_id, w.tvmaze_id, w.state,
    a.name, w.title_id, w.created_at, w.format, w.authors, w.scope, w.last_search_at,
    w.last_search_candidates, w.last_search_accepted, w.watch_now AND NOT w.watch_keep,
    w.quality_rule";

fn wanted_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Wanted> {
    Ok(Wanted {
        id: r.get(0)?,
        kind: r.get(1)?,
        name: r.get(2)?,
        year: r.get(3)?,
        wikidata_id: r.get(4)?,
        tvmaze_id: r.get(5)?,
        state: r.get(6)?,
        requested_by: r.get(7)?,
        title_id: r.get(8)?,
        created_at: r.get(9)?,
        format: r.get(10)?,
        authors: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
        scope: json_column(r, 12)?,
        last_search_at: r.get(13)?,
        last_search_candidates: r.get(14)?,
        last_search_accepted: r.get(15)?,
        watch_now: r.get(16)?,
        quality_rule: r.get(17)?,
        nothing_fits: None,
    })
}

impl Store {
    /// The first reason that blocks a new wish for these ids, if any. Book wishes count per
    /// format: an E-Book in the library does not block the audiobook (D64).
    pub fn wish_conflict(&self, title: &WishTitle) -> Result<Option<Conflict>, StoreError> {
        if let Some(original) = &title.replacement {
            if original.current(self)?.is_none() {
                return Ok(Some(Conflict::TargetChanged));
            }
            let active: bool = self.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM wanted WHERE state IN ('monitored', 'downloading')
                 AND json_extract(replacement, '$.file_id') = ?1)",
                [original.file_id],
                |r| r.get(0),
            )?;
            if active {
                return Ok(Some(Conflict::Wanted));
            }
            let pending: bool = self.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM command WHERE kind = 'wanted' AND state = 'proposed'
                 AND json_extract(payload, '$.replacement.file_id') = ?1)",
                [original.file_id],
                |r| r.get(0),
            )?;
            return Ok(pending.then_some(Conflict::Requested));
        }
        let (wd, mz, fmt) = (
            title.wikidata_id.as_deref(),
            title.tvmaze_id,
            title.format_str(),
        );
        if title.kind == RequestKind::Book && wd.is_none() {
            return self.named_book_conflict(title);
        }
        let present = match &title.scope {
            Some(scope) => scope.missing(self, mz)?.is_empty(),
            None => self.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM title t JOIN media_file f ON f.title_id = t.id
                 WHERE (t.wikidata_id = ?1 OR t.tvmaze_id = ?2) AND f.stream_download_id IS NULL
                   AND (?3 = '' OR json_extract(f.book, '$.format') = ?3))",
                params![wd, mz, fmt],
                |r| r.get(0),
            )?,
        };
        let (season, episode, library) = title.scope.as_ref().map_or((None, None, None), |scope| {
            (Some(scope.season), scope.episode, scope.library_id)
        });
        let default_library = if season.is_some() {
            self.first_series_library(&Libraries::All)?
        } else {
            None
        };
        let library = library.or(default_library);
        let hit = |sql: &str| -> Result<bool, StoreError> {
            Ok(self.conn().query_row(
                sql,
                params![wd, mz, fmt, season, episode, library, default_library],
                |r| r.get(0),
            )?)
        };
        if present {
            return Ok(Some(Conflict::Present));
        }
        if hit(
            "SELECT EXISTS (SELECT 1 FROM wanted WHERE state <> 'cancelled'
             AND (wikidata_id = ?1 OR tvmaze_id = ?2) AND coalesce(format, '') = ?3
             AND replacement IS NULL AND (state <> 'available' OR (?4 IS NULL AND scope IS NULL))
             AND (?6 IS NULL OR coalesce(json_extract(scope, '$.library_id'), ?7) = ?6)
             AND (?4 IS NULL OR scope IS NULL OR (json_extract(scope, '$.season') = ?4 AND
                 (?5 IS NULL OR json_extract(scope, '$.episode') IS NULL OR json_extract(scope, '$.episode') = ?5))))",
        )? {
            return Ok(Some(Conflict::Wanted));
        }
        // Before the open requests: approving one ignores that it is itself requested, but not a
        // book that arrived or was wished by name meanwhile.
        let named = if title.kind == RequestKind::Book {
            self.named_book_conflict(title)?
        } else {
            None
        };
        if matches!(named, Some(Conflict::Present | Conflict::Wanted)) {
            return Ok(named);
        }
        if hit("SELECT EXISTS (SELECT 1 FROM command WHERE kind = 'wanted'
             AND state IN ('proposed', 'running')
             AND (json_extract(payload, '$.wikidata_id') = ?1
                  OR json_extract(payload, '$.tvmaze_id') = ?2)
             AND json_extract(payload, '$.replacement') IS NULL
             AND coalesce(json_extract(payload, '$.format'), '') = ?3
             AND (?6 IS NULL OR coalesce(json_extract(payload, '$.scope.library_id'), ?7) = ?6)
             AND (?4 IS NULL OR json_extract(payload, '$.scope') IS NULL OR
                 (json_extract(payload, '$.scope.season') = ?4 AND (?5 IS NULL OR
                  json_extract(payload, '$.scope.episode') IS NULL OR json_extract(payload, '$.scope.episode') = ?5))))")?
        {
            return Ok(Some(Conflict::Requested));
        }
        Ok(named)
    }

    /// `wish_conflict` by title, one common author and format (#47). A book without a source id is
    /// compared with every wish and library work, one with an id only with those that have none:
    /// two different ids are two works.
    fn named_book_conflict(&self, title: &WishTitle) -> Result<Option<Conflict>, StoreError> {
        let without_id = title.wikidata_id.is_some();
        if self
            .held_book(&title.name, &title.authors, title.format, without_id)?
            .is_some()
        {
            return Ok(Some(Conflict::Present));
        }
        let named = |sql: &str| -> Result<bool, StoreError> {
            let mut stmt = self.conn().prepare(sql)?;
            let mut rows = stmt.query(params![title.format_str(), without_id])?;
            while let Some(row) = rows.next()? {
                let (name, authors): (String, String) = (row.get(0)?, row.get(1)?);
                if same_book(&title.name, &title.authors, &name, &authors) {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        if named(
            "SELECT name, authors FROM wanted WHERE kind = 'book' AND state <> 'cancelled'
             AND coalesce(format, '') = ?1 AND (NOT ?2 OR wikidata_id IS NULL)
             AND replacement IS NULL",
        )? {
            return Ok(Some(Conflict::Wanted));
        }
        let pending = named(
            "SELECT json_extract(payload, '$.name'),
                    coalesce(json_extract(payload, '$.authors'), '[]') FROM command
             WHERE kind = 'wanted' AND state IN ('proposed', 'running')
             AND json_extract(payload, '$.kind') = 'book'
             AND coalesce(json_extract(payload, '$.format'), '') = ?1
             AND (NOT ?2 OR json_extract(payload, '$.wikidata_id') IS NULL)
             AND json_extract(payload, '$.replacement') IS NULL",
        )?;
        Ok(pending.then_some(Conflict::Requested))
    }

    /// The library work with this title and one of these authors that has a file in `format`
    /// (any format with `None`); `without_id` looks only at works no source identified.
    // ponytail: reads every book of the library, since SQLite only folds ASCII; a stored
    // normalised name with an index once this shows up in a profile.
    pub(crate) fn held_book(
        &self,
        name: &str,
        authors: &[String],
        format: Option<BookFormat>,
        without_id: bool,
    ) -> Result<Option<i64>, StoreError> {
        if authors.is_empty() {
            return Ok(None);
        }
        let mut stmt = self.conn().prepare(
            "SELECT t.id, t.authors, t.name, t.original_name FROM title t
             WHERE t.kind = 'book' AND (NOT ?2 OR t.wikidata_id IS NULL)
               AND EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id
                           AND (?1 = '' OR json_extract(f.book, '$.format') = ?1))
             ORDER BY t.id",
        )?;
        let mut rows = stmt.query(params![format.map_or("", BookFormat::as_str), without_id])?;
        while let Some(row) = rows.next()? {
            let stored: String = row.get(1)?;
            let names: [Option<String>; 2] = [row.get(2)?, row.get(3)?];
            if names
                .iter()
                .flatten()
                .any(|n| same_book(name, authors, n, &stored))
            {
                return Ok(Some(row.get(0)?));
            }
        }
        Ok(None)
    }

    /// Wishes of an account and kind since `since` that count against its quota, and the
    /// time of the oldest of them.
    pub fn quota_usage(
        &self,
        account_id: i64,
        kind: RequestKind,
        since: i64,
    ) -> Result<(u32, Option<i64>), StoreError> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*), MIN(created_at) FROM command
             WHERE kind = 'wanted' AND account_id = ?1 AND created_at >= ?3
               AND json_extract(payload, '$.kind') = ?2 AND state <> 'rejected'
               AND NOT EXISTS (SELECT 1 FROM wanted w
                               WHERE w.command_id = command.id AND w.quality_rule = 1)",
            params![account_id, kind_str(kind), since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    fn insert_wanted(
        &self,
        title: &WishTitle,
        account_id: Option<i64>,
        command_id: i64,
    ) -> Result<i64, StoreError> {
        let now = auth::now();
        self.conn().execute(
            "INSERT INTO wanted (kind, wikidata_id, tvmaze_id, imdb_id, name, year, account_id,
                command_id, created_at, updated_at, format, authors, scope, replacement, title_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                kind_str(title.kind),
                title.wikidata_id,
                title.tvmaze_id,
                title.imdb_id,
                title.name,
                title.year,
                account_id,
                command_id,
                now,
                title.format.map(BookFormat::as_str),
                serde_json::to_string(&title.authors)?,
                title
                    .scope
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                title
                    .replacement
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                title.replacement.as_ref().map(|r| r.title_id),
            ],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    /// Records a wish; with `auto` it is approved by its author at once. Returns the command
    /// id and, if approved, the wanted id. The conflict check and the insert share one
    /// transaction, so two identical wishes cannot both pass.
    pub fn create_wish(
        &self,
        title: &WishTitle,
        note: &str,
        account_id: i64,
        auto: bool,
        agent_key: Option<i64>,
    ) -> Result<Result<(i64, Option<i64>), Conflict>, StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        let recorded = self.record_wish(title, note, account_id, auto, agent_key)?;
        tx.commit()?;
        Ok(recorded)
    }

    /// The same inside a transaction of the caller, who writes more with it.
    pub(crate) fn record_wish(
        &self,
        title: &WishTitle,
        note: &str,
        account_id: i64,
        auto: bool,
        agent_key: Option<i64>,
    ) -> Result<Result<(i64, Option<i64>), Conflict>, StoreError> {
        if let Some(conflict) = self.wish_conflict(title)? {
            return Ok(Err(conflict));
        }
        let command = self.propose_wish(title, note, account_id, agent_key)?;
        let wanted = if auto {
            Some(self.approve_own_wish(title, account_id, command)?)
        } else {
            None
        };
        Ok(Ok((command, wanted)))
    }

    fn propose_wish(
        &self,
        title: &WishTitle,
        note: &str,
        account_id: i64,
        agent_key: Option<i64>,
    ) -> Result<i64, StoreError> {
        let payload = serde_json::to_value(title)?;
        self.propose("wanted", &payload, note, account_id, agent_key)
    }

    fn approve_own_wish(
        &self,
        title: &WishTitle,
        account_id: i64,
        command: i64,
    ) -> Result<i64, StoreError> {
        let id = self.insert_wanted(title, Some(account_id), command)?;
        let result = json!({ "wanted_id": id, "auto": true });
        self.transition(command, "proposed", "executed", account_id, Some(&result))?;
        Ok(id)
    }

    /// Records a wish beside one that covers it too, approved by its author: an episode watched
    /// now of a series that is wished as a whole. Returns the wanted id.
    pub(crate) fn create_wish_beside(
        &self,
        title: &WishTitle,
        account_id: i64,
    ) -> Result<i64, StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        let command = self.propose_wish(title, "", account_id, None)?;
        let id = self.approve_own_wish(title, account_id, command)?;
        tx.commit()?;
        Ok(id)
    }

    /// Approves an open request: creates the wanted row, or fails it if the title arrived or
    /// was wished meanwhile. `None` if the request is not open (any more).
    pub fn approve_wish(
        &self,
        command_id: i64,
        approver: i64,
    ) -> Result<Option<Result<i64, Conflict>>, StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        let row: Option<(String, Option<i64>)> = self
            .conn()
            .query_row(
                "SELECT payload, account_id FROM command
                 WHERE id = ?1 AND kind = 'wanted' AND state = 'proposed'",
                [command_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((payload, account_id)) = row else {
            return Ok(None);
        };
        let mut title: WishTitle = serde_json::from_str(&payload)?;
        // Persist the same default destination used by the decision permission check.
        if let Some(scope) = &mut title.scope
            && scope.library_id.is_none()
        {
            scope.library_id = self.first_series_library(&Libraries::All)?;
        }
        // The request itself is open, so look for other reasons only.
        let conflict = match self.wish_conflict(&title)? {
            Some(Conflict::Requested) | None => None,
            Some(other) => Some(other),
        };
        let outcome = match conflict {
            Some(c) => {
                self.transition(
                    command_id,
                    "proposed",
                    "failed",
                    approver,
                    Some(&json!({ "code": c.error().code() })),
                )?;
                Err(c)
            }
            None => {
                let id = self.insert_wanted(&title, account_id, command_id)?;
                self.transition(
                    command_id,
                    "proposed",
                    "executed",
                    approver,
                    Some(&json!({ "wanted_id": id })),
                )?;
                Ok(id)
            }
        };
        tx.commit()?;
        Ok(Some(outcome))
    }

    pub(crate) fn check_wish_decision_scope(
        &self,
        id: i64,
        caller: &Caller,
    ) -> Result<(), ApiError> {
        let target: (Option<i64>, Option<i64>, bool) = self.conn().query_row(
            "SELECT json_extract(payload, '$.replacement.title_id'), coalesce(
                json_extract(payload, '$.replacement.library_id'), json_extract(payload, '$.scope.library_id')),
                json_type(payload, '$.scope') IS 'object'
             FROM command WHERE id = ?1 AND kind = 'wanted'",
            [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional().map_err(ApiError::internal)?.unwrap_or_default();
        if let Libraries::Only(_) = &caller.effective.libraries {
            let library = match target {
                (_, Some(id), _) => Some(id),
                (_, None, true) => Some(
                    self.first_series_library(&Libraries::All)
                        .map_err(ApiError::internal)?
                        .ok_or_else(ApiError::forbidden)?,
                ),
                _ => None,
            };
            if library.is_some_and(|id| !caller.effective.libraries.allows(id)) {
                return Err(ApiError::forbidden());
            }
        }
        if let Some(title) = target.0 {
            if !caller.effective.has(Permission::LibraryDelete) {
                return Err(ApiError::forbidden());
            }
            if self
                .title(title, &caller.effective)
                .map_err(ApiError::internal)?
                .is_none()
            {
                return Err(ApiError::not_found());
            }
        }
        Ok(())
    }

    pub(crate) fn approve_wish_for(
        &self,
        id: i64,
        caller: &Caller,
    ) -> Result<Option<Result<i64, Conflict>>, ApiError> {
        self.check_wish_decision_scope(id, caller)?;
        self.approve_wish(id, caller.account.id)
            .map_err(ApiError::internal)
    }

    /// Wanted titles, all or those of one account.
    pub fn wanted_list(&self, account_id: Option<i64>) -> Result<Vec<Wanted>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {WANTED_COLUMNS} FROM wanted w LEFT JOIN account a ON a.id = w.account_id
             WHERE (?1 IS NULL OR w.account_id = ?1)
               AND NOT (w.quality_rule = 1 AND w.state = 'cancelled')
             ORDER BY w.id DESC LIMIT 500"
        ))?;
        let rows = stmt.query_map([account_id], wanted_from_row)?;
        let mut wishes: Vec<Wanted> = rows.collect::<Result<_, _>>()?;
        for w in &mut wishes {
            if w.last_search_accepted == Some(0) {
                w.nothing_fits = self.nothing_fits(w.id)?;
            }
        }
        Ok(wishes)
    }

    /// Wish requests, all or those of one account, optionally in one state.
    pub fn wish_requests(
        &self,
        account_id: Option<i64>,
        state: Option<&str>,
    ) -> Result<Vec<WishRequest>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT c.id, c.state, c.payload, c.reason, a.name, c.agent_key_name IS NOT NULL,
                c.created_at, d.name, c.decided_at, c.result,
                w.state,
                active.progress,
                COALESCE(
                  w.title_id,
                  (SELECT t.id FROM title t
                    WHERE t.wikidata_id = json_extract(c.payload, '$.wikidata_id')),
                  (SELECT t.id FROM title t
                    WHERE t.tvmaze_id = json_extract(c.payload, '$.tvmaze_id'))),
                CASE WHEN active.paused THEN 'paused'
                     WHEN w.state = 'monitored' AND ?3 THEN 'shadow'
                     ELSE active.state END,
                CASE WHEN active.updated_at >= unixepoch() - 30 AND NOT active.paused
                     THEN active.eta_seconds END,
                coalesce(w.watch_now AND NOT w.watch_keep
                         AND w.state IN ('monitored', 'downloading'), 0),
                coalesce(w.quality_rule, 0),
                CASE WHEN w.last_search_accepted = 0 THEN w.id END
             FROM command c LEFT JOIN account a ON a.id = c.account_id
             LEFT JOIN account d ON d.id = c.decided_by
             LEFT JOIN wanted w ON w.id = (SELECT MAX(id) FROM wanted WHERE command_id = c.id)
             LEFT JOIN download active ON active.id = (
                 SELECT dl.id FROM download dl
                 WHERE dl.wanted_id = w.id AND dl.state IN ('queued', 'downloading', 'completed')
                 ORDER BY dl.paused, dl.state = 'completed', dl.progress, dl.id LIMIT 1
             )
             WHERE c.kind = 'wanted' AND (?1 IS NULL OR c.account_id = ?1)
               AND (?2 IS NULL OR c.state = ?2)
               AND NOT coalesce(w.quality_rule = 1 AND w.state = 'cancelled', 0)
             ORDER BY c.id DESC LIMIT 500",
        )?;
        let rows = stmt.query_map(params![account_id, state, self.shadow_mode()?], |r| {
            let payload: String = r.get(2)?;
            let result: Option<String> = r.get(9)?;
            let request = WishRequest {
                id: r.get(0)?,
                state: r.get(1)?,
                title: {
                    let mut value: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
                    if let Some(replacement) =
                        value.get_mut("replacement").and_then(Value::as_object_mut)
                    {
                        replacement.remove("fingerprint");
                    }
                    value
                },
                note: r.get(3)?,
                requested_by: r.get(4)?,
                via_agent: r.get(5)?,
                created_at: r.get(6)?,
                decided_by: r.get(7)?,
                decided_at: r.get(8)?,
                result: result.and_then(|s| serde_json::from_str(&s).ok()),
                wanted_state: r.get(10)?,
                progress: r.get(11)?,
                title_id: r.get(12)?,
                download_state: r.get(13)?,
                eta_seconds: r.get(14)?,
                watch_now: r.get(15)?,
                quality_rule: r.get(16)?,
                nothing_fits: None,
            };
            Ok((request, r.get::<_, Option<i64>>(17)?))
        })?;
        let mut requests = Vec::new();
        for row in rows {
            let (mut request, searched) = row?;
            if let Some(wish) = searched {
                request.nothing_fits = self.nothing_fits(wish)?;
            }
            requests.push(request);
        }
        Ok(requests)
    }
}

/// Seconds in a quota day.
const DAY: i64 = 86_400;

/// Checks the quotas of `set` for `kind`: `Err(next_at)` when the account must wait.
pub fn check_quota(
    s: &Store,
    set: &PermissionSet,
    account_id: i64,
    kind: RequestKind,
    now: i64,
) -> Result<Result<(), i64>, StoreError> {
    for quota in set.quotas.iter().filter(|q| q.kind == kind) {
        let window = i64::from(quota.period_days) * DAY;
        let (used, oldest) = s.quota_usage(account_id, kind, now - window)?;
        if used >= quota.count {
            // The oldest counted wish leaves the window first.
            return Ok(Err(oldest.unwrap_or(now) + window));
        }
    }
    Ok(Ok(()))
}

pub(crate) fn rights_for(kind: RequestKind) -> (Permission, Permission) {
    let auto = match kind {
        RequestKind::Movie => Permission::RequestAutoMovie,
        RequestKind::Series => Permission::RequestAutoSeries,
        RequestKind::Book => Permission::RequestAutoBook,
    };
    (kind.right(), auto)
}

fn meta_error(e: MetaError) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "adapter_unavailable",
        e.to_string(),
    )
}

/// A book wished by title and authors because no source has an item for it (#47). The
/// acquisition search matches releases on exactly these, so an author is required: a short title
/// alone would accept foreign books.
fn manual_book(
    name: &str,
    authors: &[String],
    format: Option<BookFormat>,
) -> Result<WishTitle, ApiError> {
    let format =
        format.ok_or_else(|| ApiError::invalid("a book wish needs format (ebook or audiobook)"))?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(ApiError::invalid("name must have 1 to 200 characters"));
    }
    let authors: Vec<String> = authors
        .iter()
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty())
        .collect();
    if authors.is_empty() || authors.len() > 10 || authors.iter().any(|a| a.chars().count() > 100) {
        return Err(ApiError::invalid(
            "authors must name 1 to 10 people with at most 100 characters each",
        ));
    }
    Ok(WishTitle {
        kind: RequestKind::Book,
        name: name.to_owned(),
        year: None,
        wikidata_id: None,
        tvmaze_id: None,
        imdb_id: None,
        format: Some(format),
        authors,
        quality_height: None,
        scope: None,
        replacement: None,
    })
}

/// What the open sources said about a title a moment ago, by language and id. Whoever presses
/// "watch now" has just looked at the title, and the start waits for every question asked twice:
/// a series takes four, half a second apart.
#[derive(Default)]
pub(crate) struct Looked {
    films: Recent<WishTitle>,
    series: Recent<(TitleInfo, Vec<EpisodeInfo>)>,
}

struct Recent<T>(VecDeque<(Instant, String, T)>);

impl<T> Default for Recent<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T: Clone> Recent<T> {
    const HOLDS: Duration = Duration::from_secs(15 * 60);
    const MOST: usize = 100;

    fn get(&self, key: &str) -> Option<T> {
        let mut found = self.0.iter().rev().filter(|(_, k, _)| k == key);
        let (at, _, value) = found.next()?;
        (at.elapsed() < Self::HOLDS).then(|| value.clone())
    }

    fn keep(&mut self, key: String, value: T) {
        self.0.retain(|(_, k, _)| *k != key);
        self.0.push_back((Instant::now(), key, value));
        if self.0.len() > Self::MOST {
            self.0.pop_front();
        }
    }
}

/// Details and episodes of a series, from memory when somebody has just looked at it.
fn series_details(
    state: &AppState,
    language: &str,
    id: i64,
) -> Result<(TitleInfo, Vec<EpisodeInfo>), ApiError> {
    let key = format!("{language} {id}");
    let kept = state.looked().series.get(&key);
    if let Some(details) = kept {
        return Ok(details);
    }
    let details = Catalog::new(state.metadata(), language)
        .series_details(id)
        .map_err(meta_error)?
        .ok_or_else(ApiError::not_found)?;
    state.looked().series.keep(key, details.clone());
    Ok(details)
}

impl Store {
    /// An episode the library lists, with or without a file: no source has to be asked for it.
    fn listed_episode(
        &self,
        tvmaze: i64,
        season: u32,
        episode: u32,
    ) -> Result<Option<WishTitle>, StoreError> {
        let title = self.conn().query_row(
            "SELECT t.name, t.year, t.wikidata_id, t.imdb_id FROM title t
             JOIN episode e ON e.title_id = t.id AND e.season = ?2 AND e.number = ?3
             WHERE t.kind = 'series' AND t.tvmaze_id = ?1",
            params![tvmaze, season, episode],
            |r| {
                Ok(WishTitle {
                    kind: RequestKind::Series,
                    name: r.get(0)?,
                    year: r.get(1)?,
                    wikidata_id: r.get(2)?,
                    tvmaze_id: Some(tvmaze),
                    imdb_id: r.get(3)?,
                    format: None,
                    authors: Vec::new(),
                    quality_height: None,
                    scope: Some(SeriesScope {
                        season,
                        episode: Some(episode),
                        episodes: vec![episode],
                        library_id: None,
                    }),
                    replacement: None,
                })
            },
        );
        Ok(title.optional()?)
    }
}

/// Looks the title up at its source; blocking network calls run off the async workers.
pub(crate) async fn lookup(
    state: &AppState,
    kind: RequestKind,
    wikidata_id: Option<String>,
    tvmaze_id: Option<i64>,
    format: Option<BookFormat>,
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<WishTitle, ApiError> {
    if (season.is_some() || episode.is_some()) && (kind != RequestKind::Series || season.is_none())
    {
        return Err(ApiError::invalid(
            "a series and season are required to select episodes",
        ));
    }
    let state = state.clone();
    let language = state
        .with_store(|s| s.language())?
        .unwrap_or_else(|_| "en".into());
    tokio::task::spawn_blocking(move || -> Result<WishTitle, ApiError> {
        let catalog = Catalog::new(state.metadata(), &language);
        let valid_qid = |qid: &str| qid.starts_with('Q') && qid[1..].parse::<u64>().is_ok();
        if let (RequestKind::Book, Some(qid)) = (kind, &wikidata_id) {
            let format = format.ok_or_else(|| {
                ApiError::invalid("a book wish needs format (ebook or audiobook)")
            })?;
            if !valid_qid(qid) {
                return Err(ApiError::invalid("wikidata_id must look like Q123"));
            }
            let work = catalog.book_work(qid).map_err(meta_error)?;
            return work
                .map(|w| WishTitle {
                    kind,
                    name: w.name,
                    year: w.year,
                    wikidata_id: w.wikidata_id,
                    tvmaze_id: None,
                    imdb_id: None,
                    format: Some(format),
                    authors: w.authors,
                    quality_height: None,
                    scope: None,
                    replacement: None,
                })
                .ok_or_else(ApiError::not_found);
        }
        let info = match (kind, wikidata_id, tvmaze_id) {
            (RequestKind::Movie, Some(qid), _) => {
                if !valid_qid(&qid) {
                    return Err(ApiError::invalid("wikidata_id must look like Q123"));
                }
                let kept = state.looked().films.get(&format!("{language} {qid}"));
                if let Some(title) = kept {
                    return Ok(title);
                }
                catalog.movie_details(&qid).map_err(meta_error)?
            }
            (RequestKind::Series, _, Some(id)) if id > 0 => {
                if let (Some(season), Some(episode)) = (season, episode)
                    && let Some(title) = state
                        .with_store(|s| s.listed_episode(id, season, episode))?
                        .map_err(ApiError::internal)?
                {
                    return Ok(title);
                }
                let (info, choices) = series_details(&state, &language, id)?;
                let mut title = WishTitle::from_info(kind, info);
                if let Some(season) = season {
                    let mut episodes: Vec<_> = choices
                        .iter()
                        .filter(|e| e.season == season && episode.is_none_or(|n| n == e.number))
                        .map(|e| e.number)
                        .collect();
                    episodes.sort_unstable();
                    episodes.dedup();
                    if episodes.is_empty() {
                        return Err(ApiError::invalid("unknown season or episode"));
                    }
                    title.scope = Some(SeriesScope {
                        season,
                        episode,
                        episodes,
                        library_id: None,
                    });
                }
                return Ok(title);
            }
            (RequestKind::Movie, ..) => {
                return Err(ApiError::invalid("a film needs wikidata_id"));
            }
            (RequestKind::Series, ..) => {
                return Err(ApiError::invalid("a series needs tvmaze_id"));
            }
            (RequestKind::Book, ..) => {
                return Err(ApiError::invalid(
                    "a book needs wikidata_id, or name and authors",
                ));
            }
        };
        info.map(|i| WishTitle::from_info(kind, i))
            .ok_or_else(ApiError::not_found)
    })
    .await
    .map_err(ApiError::internal)?
}

pub(crate) async fn series_choices(
    state: &AppState,
    id: i64,
) -> Result<(TitleInfo, Vec<EpisodeInfo>), ApiError> {
    if id <= 0 {
        return Err(ApiError::not_found());
    }
    let language = state
        .with_store(|s| s.language())?
        .map_err(ApiError::internal)?;
    let worker = state.clone();
    tokio::task::spawn_blocking(move || series_details(&worker, &language, id))
        .await
        .map_err(ApiError::internal)?
}

pub(crate) async fn series_episodes(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (_, episodes) = series_choices(&state, api::parse_id(&key)?).await?;
    Ok(api::ok(json!({ "episodes": episodes })))
}

#[derive(Deserialize)]
pub(crate) struct NewWish {
    kind: RequestKind,
    wikidata_id: Option<String>,
    tvmaze_id: Option<i64>,
    #[serde(default)]
    format: Option<BookFormat>,
    #[serde(default)]
    note: String,
    quality_height: Option<u32>,
    season: Option<u32>,
    episode: Option<u32>,
    /// A book without a Wikidata item (#47): title and authors instead of `wikidata_id`.
    name: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
}

impl NewWish {
    async fn title(&self, state: &AppState) -> Result<WishTitle, ApiError> {
        if self.kind == RequestKind::Book
            && self.wikidata_id.is_none()
            && let Some(name) = &self.name
        {
            return manual_book(name, &self.authors, self.format);
        }
        lookup(
            state,
            self.kind,
            self.wikidata_id.clone(),
            self.tvmaze_id,
            self.format,
            self.season,
            self.episode,
        )
        .await
    }
}

fn set_request_quality(
    s: &Store,
    title: &mut WishTitle,
    height: Option<u32>,
) -> Result<(), ApiError> {
    if height.is_some_and(|h| !DOWNLOAD_HEIGHTS.contains(&h))
        || (title.kind == RequestKind::Book && height.is_some())
    {
        return Err(ApiError::invalid(
            "quality_height must be 720, 1080 or 2160 and is only for video",
        ));
    }
    if title.kind != RequestKind::Book {
        title.quality_height =
            height.or(s.default_download_height().map_err(ApiError::internal)?);
    }
    Ok(())
}

pub(crate) fn bind_series_library(
    s: &Store,
    title: &mut WishTitle,
    libraries: &Libraries,
) -> Result<(), ApiError> {
    if let Some(scope) = &mut title.scope {
        scope.library_id = s
            .first_series_library(libraries)
            .map_err(ApiError::internal)?;
        if scope.library_id.is_none() && matches!(libraries, Libraries::Only(_)) {
            return Err(ApiError::forbidden());
        }
    }
    Ok(())
}

fn wish_response(s: &Store, command: i64, account: i64) -> Result<Value, ApiError> {
    let request = s
        .wish_requests(Some(account), None)
        .map_err(ApiError::internal)?
        .into_iter()
        .find(|r| r.id == command);
    Ok(json!({ "request": request }))
}

pub(crate) fn quota_reached(next_at: i64) -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "request_quota_reached",
        "the wish quota of this account is used up",
    )
    .with_details(json!({ "next_at": next_at }))
}

/// `POST /api/v1/commands` with kind `wanted` (agent tool `propose_wanted`, R20): always a
/// proposal, even with the auto right; the reason is the request's note. Same right and quota
/// as a wish of the account; a person approves it under "Anfragen".
pub(crate) async fn propose_wish(
    state: &AppState,
    caller: &Caller,
    payload: Value,
    reason: &str,
) -> Result<i64, ApiError> {
    // `kind` of the command body is the command kind; the wish kind travels as `wish_kind`.
    let mut payload = payload;
    if let Some(kind) = payload.get("wish_kind").cloned() {
        payload["kind"] = kind;
    }
    let body: NewWish =
        serde_json::from_value(payload).map_err(|e| ApiError::invalid(e.to_string()))?;
    let (right, _) = rights_for(body.kind);
    if !caller.effective.has(right) {
        return Err(ApiError::forbidden());
    }
    let mut title = body.title(state).await?;
    let account = caller.account.id;
    state.with_store(|s| -> Result<i64, ApiError> {
        bind_series_library(s, &mut title, &caller.effective.libraries)?;
        set_request_quality(s, &mut title, body.quality_height)?;
        if let Err(next_at) = check_quota(s, &caller.effective, account, body.kind, auth::now())
            .map_err(ApiError::internal)?
        {
            return Err(quota_reached(next_at));
        }
        let (command, _) = s
            .create_wish(&title, reason, account, false, caller.agent_key)
            .map_err(ApiError::internal)?
            .map_err(|c| c.error())?;
        Ok(command)
    })?
}

/// `POST /api/v1/wanted`: a wish from the "Entdecken" page or the app (R01).
pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<NewWish>,
) -> Result<Response, ApiError> {
    let (right, auto_right) = rights_for(body.kind);
    if !caller.effective.has(right) {
        return Err(ApiError::forbidden());
    }
    let note = body.note.trim();
    if note.chars().count() > 500 {
        return Err(ApiError::invalid("note must have at most 500 characters"));
    }
    let mut title = body.title(&state).await?;
    let account = caller.account.id;
    let auto = caller.effective.has(auto_right);
    let value = state.with_store(|s| -> Result<(Value, Option<i64>), ApiError> {
        bind_series_library(s, &mut title, &caller.effective.libraries)?;
        set_request_quality(s, &mut title, body.quality_height)?;
        if let Err(next_at) = check_quota(s, &caller.effective, account, body.kind, auth::now())
            .map_err(ApiError::internal)?
        {
            return Err(quota_reached(next_at));
        }
        let (command, wanted) = s
            .create_wish(&title, note, account, auto, None)
            .map_err(ApiError::internal)?
            .map_err(|c| c.error())?;
        Ok((wish_response(s, command, account)?, wanted))
    })??;
    let (value, wanted) = value;
    crate::status::emit(
        &state,
        "proposal",
        json!({ "kind": "wanted", "request": value["request"]["id"], "auto": wanted.is_some() }),
    );
    if let Some(id) = wanted {
        crate::indexers::enqueue_search(&state, id);
    }
    Ok((StatusCode::CREATED, api::ok(value)).into_response())
}

/// Approvers (and acquisition managers) see everything, others their own wishes.
fn scope_of(caller: &Caller) -> Option<i64> {
    let all = caller.effective.has(Permission::Approve)
        || caller.effective.has(Permission::AcquisitionManage);
    (!all).then_some(caller.account.id)
}

#[derive(Deserialize)]
pub(crate) struct RequestQuery {
    state: Option<String>,
}

pub(crate) async fn list_requests(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<RequestQuery>,
) -> Result<Json<Value>, ApiError> {
    let filter = match query.state.as_deref() {
        None | Some("") => None,
        Some(s @ ("proposed" | "executed" | "rejected" | "failed")) => Some(s.to_owned()),
        Some(_) => {
            return Err(ApiError::invalid(
                "state must be proposed, executed, rejected or failed",
            ));
        }
    };
    let requests = state
        .with_store(|s| s.wish_requests(scope_of(&caller), filter.as_deref()))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "requests": requests })))
}

pub(crate) async fn list_wanted(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let wanted = state
        .with_store(|s| s.wanted_list(scope_of(&caller)))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "wanted": wanted })))
}

fn request_exists(s: &Store, id: i64) -> Result<bool, ApiError> {
    s.conn()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM command WHERE id = ?1 AND kind = 'wanted')",
            [id],
            |r| r.get(0),
        )
        .map_err(ApiError::internal)
}

fn decided() -> ApiError {
    ApiError::conflict("command_decided", "this request was already decided")
}

#[derive(Deserialize)]
pub(crate) struct NewReplacement {
    file_id: i64,
    quality_height: u32,
}

pub(crate) async fn replace_quality(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<NewReplacement>,
) -> Result<Response, ApiError> {
    if caller.agent_key.is_some() || !caller.effective.has(Permission::LibraryDelete) {
        return Err(ApiError::forbidden());
    }
    let id = api::parse_id(&key)?;
    let account = caller.account.id;
    let (value, wanted) = state.with_store(|s| -> Result<_, ApiError> {
        let title = s
            .title(id, &caller.effective)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        let kind = match title.summary.kind.as_str() {
            "movie" if title.wikidata_id.is_some() => RequestKind::Movie,
            "series" if title.tvmaze_id.is_some() => RequestKind::Series,
            _ => {
                return Err(ApiError::invalid(
                    "replacement needs a matched film or episode",
                ));
            }
        };
        let (right, auto_right) = rights_for(kind);
        if !caller.effective.has(right) {
            return Err(ApiError::forbidden());
        }
        let original = s
            .replacement_file(id, body.file_id)
            .map_err(ApiError::internal)?
            .filter(|f| caller.effective.libraries.allows(f.identity.library_id))
            .ok_or_else(ApiError::not_found)?;
        let scope = if kind == RequestKind::Series {
            let e = s
                .episodes(id)
                .map_err(ApiError::internal)?
                .into_iter()
                .find(|e| Some(e.id) == original.identity.episode_id)
                .ok_or_else(|| ApiError::invalid("the file is not matched to an episode"))?;
            Some(SeriesScope {
                season: e.season,
                episode: Some(e.number),
                episodes: vec![e.number],
                library_id: Some(original.identity.library_id),
            })
        } else {
            None
        };
        let mut wish = WishTitle {
            kind,
            name: title.summary.name,
            year: title.summary.year,
            wikidata_id: title.wikidata_id,
            tvmaze_id: title.tvmaze_id,
            imdb_id: title.imdb_id,
            format: None,
            authors: Vec::new(),
            quality_height: None,
            scope,
            replacement: Some(original.identity),
        };
        set_request_quality(s, &mut wish, Some(body.quality_height))?;
        if let Err(next) = check_quota(s, &caller.effective, account, kind, auth::now())
            .map_err(ApiError::internal)?
        {
            return Err(quota_reached(next));
        }
        let auto = caller.effective.has(auto_right) && caller.effective.has(Permission::Approve);
        let (command, wanted) = s
            .create_wish(&wish, "", account, auto, None)
            .map_err(ApiError::internal)?
            .map_err(|e| e.error())?;
        Ok((wish_response(s, command, account)?, wanted))
    })??;
    crate::status::emit(
        &state,
        "proposal",
        json!({"kind":"wanted", "request":value["request"]["id"], "auto":wanted.is_some()}),
    );
    if let Some(wanted) = wanted {
        crate::indexers::enqueue_search(&state, wanted);
    }
    Ok((StatusCode::CREATED, api::ok(value)).into_response())
}

pub(crate) async fn approve(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let value = state.with_store(|s| -> Result<(Value, i64), ApiError> {
        if !request_exists(s, id)? {
            return Err(ApiError::not_found());
        }
        let outcome = s.approve_wish_for(id, &caller)?.ok_or_else(decided)?;
        let wanted = outcome.map_err(|c| c.error())?;
        let request = s
            .wish_requests(None, None)
            .map_err(ApiError::internal)?
            .into_iter()
            .find(|r| r.id == id);
        Ok((json!({ "request": request }), wanted))
    })??;
    let (value, wanted) = value;
    crate::indexers::enqueue_search(&state, wanted);
    Ok(api::ok(value))
}

#[derive(Deserialize, Default)]
pub(crate) struct Rejection {
    #[serde(default)]
    reason: String,
}

pub(crate) async fn reject(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let rejection: Rejection = if body.is_empty() {
        Rejection::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::invalid(e.to_string()))?
    };
    let reason = rejection.reason.trim().to_owned();
    if reason.chars().count() > 500 {
        return Err(ApiError::invalid("reason must have at most 500 characters"));
    }
    let value = state.with_store(|s| -> Result<Value, ApiError> {
        if !request_exists(s, id)? {
            return Err(ApiError::not_found());
        }
        s.check_wish_decision_scope(id, &caller)?;
        let result = json!({ "reason": reason });
        if !s
            .transition(id, "proposed", "rejected", caller.account.id, Some(&result))
            .map_err(ApiError::internal)?
        {
            return Err(decided());
        }
        let request = s
            .wish_requests(None, None)
            .map_err(ApiError::internal)?
            .into_iter()
            .find(|r| r.id == id);
        Ok(json!({ "request": request }))
    })??;
    Ok(api::ok(value))
}

#[derive(Deserialize)]
pub(crate) struct DiscoverQuery {
    pub q: String,
    #[serde(default)]
    pub kind: Option<RequestKind>,
}

/// A discover hit with what the server already knows about it.
#[derive(Debug, Serialize)]
pub struct DiscoverHit {
    #[serde(flatten)]
    pub found: crate::metadata::Found,
    /// Catalog title the caller may open, if present.
    pub title_id: Option<i64>,
    /// `present`, `wanted`, `requested` or none. Books: set only when no format is free.
    pub status: Option<&'static str>,
    /// Books: the same per format (`ebook`, `audiobook`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<FormatStatus>,
    /// Display only: the cover as a server path (`/api/v1/discover/artwork/{kind}/{id}`),
    /// review scores and the age rating in the server's country. Agent keys get no cover.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scores: Vec<crate::metadata::Score>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age: Option<u8>,
    /// The active profile's own marks of a title the server knows, also one outside the
    /// library: whether it saw it (from any source), its stars, and the catalog id to change
    /// them with. All three only where there is a mark.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known_title_id: Option<i64>,
}

/// Fills the marks of the active profile into the hits (#86). Books are read, not seen.
fn add_own_marks(
    state: &AppState,
    caller: &Caller,
    hits: &mut [DiscoverHit],
) -> Result<(), ApiError> {
    let Some(profile) = caller.profile else {
        return Ok(());
    };
    if !caller.effective.has(Permission::Play) {
        return Ok(());
    }
    state
        .with_store(|s| -> Result<(), StoreError> {
            for hit in hits.iter_mut().filter(|h| h.found.kind != Kind::Book) {
                let id =
                    s.title_by_source(hit.found.wikidata_id.as_deref(), hit.found.tvmaze_id)?;
                let Some(id) = id else { continue };
                // Above the age limit a title can be neither marked nor rated.
                if !s.title_visible(id, &caller.effective)? {
                    continue;
                }
                let seen = s.last_view(profile, id)?.is_some();
                let (rating, _) = s.title_marks(profile, id)?;
                if seen || rating.is_some() {
                    hit.seen = Some(seen);
                    hit.rating = rating;
                    hit.known_title_id = Some(id);
                }
            }
            Ok(())
        })?
        .map_err(ApiError::internal)
}

/// Where the cover of a hit can come from: a film's TMDB poster needs the owner's key, a series
/// has TVmaze, a book its Open Library id.
fn discover_poster(found: &crate::metadata::Found, tmdb: bool) -> Option<String> {
    let (kind, id) = match found.kind {
        Kind::Movie if tmdb => ("movie", found.wikidata_id.clone()?),
        Kind::Movie => return None,
        Kind::Series => ("series", found.tvmaze_id?.to_string()),
        Kind::Book => ("book", found.extra.openlibrary_id.clone()?),
    };
    crate::artwork::path_safe(&id).then(|| format!("/api/v1/discover/artwork/{kind}/{id}"))
}

#[derive(Debug, Serialize)]
pub struct FormatStatus {
    pub format: BookFormat,
    pub status: Option<&'static str>,
}

fn conflict_status(c: Conflict) -> &'static str {
    match c {
        Conflict::Present => "present",
        Conflict::Wanted => "wanted",
        Conflict::Requested | Conflict::TargetChanged => "requested",
    }
}

/// What an "Entdecken" search shows.
#[derive(Default)]
pub struct Discovered {
    pub hits: Vec<DiscoverHit>,
    /// Hits a year or language filter left out because the sources do not know the value.
    pub unknown: usize,
}

/// Runs the open-source search, filters and sorts all its candidates and marks the shown ones
/// the server already has or watches.
pub async fn discover_hits(
    state: &AppState,
    rights: &PermissionSet,
    query: &str,
    kind: RequestKind,
    filter: DiscoverFilter,
) -> Result<Discovered, ApiError> {
    let query = query.trim().to_owned();
    if query.chars().count() < 2 || query.chars().count() > 200 {
        return Err(ApiError::invalid("q must have 2 to 200 characters"));
    }
    let (language, country, tmdb) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok((s.language()?, s.country()?, s.tmdb_key_set()?))
        })?
        .map_err(ApiError::internal)?;
    let worker = state.clone();
    let found = tokio::task::spawn_blocking(move || {
        let meta_kind = match kind {
            RequestKind::Movie => Kind::Movie,
            RequestKind::Series => Kind::Series,
            RequestKind::Book => Kind::Book,
        };
        Catalog::new(worker.metadata(), &language).discover_all(&query, meta_kind)
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(meta_error)?;
    let (found, unknown) = filter.apply(found);
    // Only as many as are shown are looked up; hiding known ones takes the next in line.
    let mut hits: Vec<DiscoverHit> = Vec::new();
    let mut rest = found.into_iter();
    while hits.len() < DISCOVER_LIMIT {
        let next: Vec<_> = rest.by_ref().take(DISCOVER_LIMIT).collect();
        if next.is_empty() {
            break;
        }
        let marked = annotate(state, rights, next, &country, tmdb)?;
        hits.extend(
            marked
                .into_iter()
                .filter(|h| !filter.only_new || h.status.is_none()),
        );
    }
    hits.truncate(DISCOVER_LIMIT);
    Ok(Discovered { hits, unknown })
}

/// Marks open-source hits the server already has or watches, with the title the caller may
/// open, the state per book format, cover, scores and age rating.
fn annotate(
    state: &AppState,
    rights: &PermissionSet,
    found: Vec<crate::metadata::Found>,
    country: &str,
    tmdb: bool,
) -> Result<Vec<DiscoverHit>, ApiError> {
    state.with_store(|s| -> Result<Vec<DiscoverHit>, ApiError> {
        let language = s.language().map_err(ApiError::internal)?;
        found
            .into_iter()
            .map(|f| {
                let kind = match f.kind {
                    Kind::Movie => RequestKind::Movie,
                    Kind::Series => RequestKind::Series,
                    Kind::Book => RequestKind::Book,
                };
                let title = WishTitle {
                    kind,
                    name: f.name.clone(),
                    year: f.year,
                    wikidata_id: f.wikidata_id.clone(),
                    tvmaze_id: f.tvmaze_id,
                    imdb_id: None,
                    format: None,
                    authors: f.authors.clone(),
                    quality_height: None,
                    scope: None,
                    replacement: None,
                };
                if let (RequestKind::Movie, Some(qid)) = (kind, &f.wikidata_id) {
                    let mut film = title.clone();
                    film.imdb_id = f.extra.imdb_id.clone();
                    let key = format!("{language} {qid}");
                    state.looked().films.keep(key, film);
                }
                let (status, formats) = if kind == RequestKind::Book {
                    let formats = s.formats_of(&title).map_err(ApiError::internal)?;
                    let all_taken = formats.iter().all(|f| f.status.is_some());
                    let status = if all_taken {
                        formats.iter().find_map(|f| f.status)
                    } else {
                        None
                    };
                    (status, formats)
                } else {
                    let status = s
                        .wish_conflict(&title)
                        .map_err(ApiError::internal)?
                        .map(conflict_status);
                    (status, Vec::new())
                };
                let present = status == Some("present")
                    || formats.iter().any(|f| f.status == Some("present"));
                let title_id = if !present {
                    None
                } else {
                    let by_id = s
                        .visible_title_by_source(f.wikidata_id.as_deref(), f.tvmaze_id, rights)
                        .map_err(ApiError::internal)?;
                    match by_id {
                        None if kind == RequestKind::Book => s
                            .held_book(&f.name, &f.authors, None, f.wikidata_id.is_some())
                            .and_then(|id| match id {
                                Some(id) => Ok(s.title(id, rights)?.map(|_| id)),
                                None => Ok(None),
                            })
                            .map_err(ApiError::internal)?,
                        other => other,
                    }
                };
                Ok(DiscoverHit {
                    poster: discover_poster(&f, tmdb),
                    scores: f.extra.scores.clone(),
                    age: crate::ratings::title_age(&f.extra.ratings, country),
                    found: f,
                    title_id,
                    status,
                    formats,
                    seen: None,
                    rating: None,
                    known_title_id: None,
                })
            })
            .collect()
    })?
}

pub(crate) async fn discover(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<DiscoverQuery>,
    Query(input): Query<DiscoverInput>,
) -> Result<Json<Value>, ApiError> {
    let kind = query.kind.unwrap_or(RequestKind::Movie);
    let filter = DiscoverFilter::parse(&input, kind).map_err(ApiError::invalid)?;
    let Discovered { mut hits, unknown } =
        discover_hits(&state, &caller.effective, &query.q, kind, filter).await?;
    add_own_marks(&state, &caller, &mut hits)?;
    if caller.agent_key.is_some() {
        // Images are for people only (ADR 0006).
        hits.iter_mut().for_each(|h| h.poster = None);
    }
    let mut answer = json!({ "results": hits });
    if filter.needs_facts() {
        answer["left_out_unknown"] = json!(unknown);
    }
    Ok(api::ok(answer))
}

/// `GET /api/v1/people/{qid}/titles`: a person's films and series from Wikidata, newest first,
/// marked like discover hits (TestFlight feedback ABcddT7BFrSbirVp6eVVtIs). Accounts without
/// the discover right see only what they can open in the library.
pub(crate) async fn person_titles(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(qid): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !crate::catalog_api::is_qid(&qid) || qid.len() > 16 {
        return Err(ApiError::not_found());
    }
    let (language, country, tmdb) = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok((s.language()?, s.country()?, s.tmdb_key_set()?))
        })?
        .map_err(ApiError::internal)?;
    let worker = state.clone();
    let person = tokio::task::spawn_blocking(move || {
        Catalog::new(worker.metadata(), &language).person_titles(&qid)
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(meta_error)?;
    let Some((name, found)) = person else {
        return Err(ApiError::not_found());
    };
    let mut hits = annotate(&state, &caller.effective, found, &country, tmdb)?;
    if !caller.effective.has(Permission::Discover) {
        hits.retain(|h| h.title_id.is_some());
    }
    add_own_marks(&state, &caller, &mut hits)?;
    if caller.agent_key.is_some() {
        // Images are for people only (ADR 0006).
        hits.iter_mut().for_each(|h| h.poster = None);
    }
    Ok(api::ok(json!({ "name": name, "results": hits })))
}

/// One wish quota of the caller: how many wishes it allows, how many count now, and when the
/// next one frees up once it is used up.
#[derive(Debug, Serialize)]
pub struct QuotaLeft {
    pub kind: RequestKind,
    pub count: u32,
    pub period_days: u32,
    pub used: u32,
    pub next_at: Option<i64>,
}

/// Free space of one library folder the caller may see.
#[derive(Debug, Serialize)]
pub struct Space {
    pub library: String,
    pub kind: crate::library::LibraryKind,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// Device id of the folder's file system: libraries on one volume share it.
    pub volume: Option<u64>,
}

/// `GET /api/v1/activity`: the caller's wish quotas with what is left, and the free space of
/// the libraries they see. The app's activity page shows it next to requests and downloads.
pub(crate) async fn activity(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let now = auth::now();
    let account = caller.account.id;
    let (quotas, libraries) = state
        .with_store(|s| -> Result<_, StoreError> {
            let mut quotas = Vec::new();
            for q in &caller.effective.quotas {
                let window = i64::from(q.period_days) * DAY;
                let (used, oldest) = s.quota_usage(account, q.kind, now - window)?;
                quotas.push(QuotaLeft {
                    kind: q.kind,
                    count: q.count,
                    period_days: q.period_days,
                    used,
                    next_at: (used >= q.count).then(|| oldest.unwrap_or(now) + window),
                });
            }
            Ok((quotas, s.list_libraries(&caller.effective.libraries)?))
        })?
        .map_err(ApiError::internal)?;
    let space = tokio::task::spawn_blocking(move || {
        libraries
            .into_iter()
            .map(|l| {
                let stat = rustix::fs::statvfs(l.path.as_str()).ok();
                Space {
                    library: l.name,
                    kind: l.kind,
                    free_bytes: stat.as_ref().map(|v| v.f_bavail * v.f_frsize),
                    total_bytes: stat.as_ref().map(|v| v.f_blocks * v.f_frsize),
                    volume: std::fs::metadata(&l.path)
                        .ok()
                        .map(|m| std::os::unix::fs::MetadataExt::dev(&m)),
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "quotas": quotas, "storage": space })))
}

impl Store {
    /// The formats a work can be wished in, with what blocks each: only formats with a library
    /// of their kind, since the import needs one.
    pub fn book_formats(
        &self,
        qid: &str,
        name: &str,
        authors: &[String],
    ) -> Result<Vec<FormatStatus>, StoreError> {
        self.formats_of(&WishTitle {
            kind: RequestKind::Book,
            name: name.to_owned(),
            year: None,
            wikidata_id: Some(qid.to_owned()),
            tvmaze_id: None,
            imdb_id: None,
            format: None,
            authors: authors.to_vec(),
            quality_height: None,
            scope: None,
            replacement: None,
        })
    }

    /// `book_formats` for any book hit; one without a source id counts by title and author (#47).
    pub(crate) fn formats_of(&self, book: &WishTitle) -> Result<Vec<FormatStatus>, StoreError> {
        let mut out = Vec::new();
        for (format, library) in [
            (BookFormat::Ebook, "book"),
            (BookFormat::Audiobook, "audiobook"),
        ] {
            let exists: bool = self.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM library WHERE kind = ?1)",
                [library],
                |r| r.get(0),
            )?;
            if !exists {
                continue;
            }
            let title = WishTitle {
                format: Some(format),
                ..book.clone()
            };
            out.push(FormatStatus {
                format,
                status: self.wish_conflict(&title)?.map(conflict_status),
            });
        }
        Ok(out)
    }

    fn title_by_source(
        &self,
        wikidata_id: Option<&str>,
        tvmaze_id: Option<i64>,
    ) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id FROM title WHERE wikidata_id = ?1 OR tvmaze_id = ?2 LIMIT 1",
                params![wikidata_id, tvmaze_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Catalog title with these source ids, if the rights let the caller see it.
    pub fn visible_title_by_source(
        &self,
        wikidata_id: Option<&str>,
        tvmaze_id: Option<i64>,
        rights: &PermissionSet,
    ) -> Result<Option<i64>, StoreError> {
        let id = self.title_by_source(wikidata_id, tvmaze_id)?;
        Ok(match id {
            Some(id) if self.title(id, rights)?.is_some() => Some(id),
            _ => None,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use symmedia_domain::permissions::Quota;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn film(qid: &str) -> WishTitle {
        WishTitle {
            kind: RequestKind::Movie,
            name: format!("Film {qid}"),
            year: Some(2020),
            wikidata_id: Some(qid.into()),
            tvmaze_id: None,
            imdb_id: None,
            format: None,
            authors: Vec::new(),
            quality_height: None,
            scope: None,
            replacement: None,
        }
    }

    fn account(s: &Store) -> i64 {
        let set = symmedia_domain::permissions::Template::WatchAndRequest.permission_set();
        s.create_account("Ada", crate::accounts::AccountKind::Guest, "unused", &set)
            .unwrap()
    }

    #[test]
    fn series_request_and_decision_use_the_same_library() {
        let (_dir, s) = store();
        let id = account(&s);
        let mut caller = Caller {
            account: s.account_by_id(id).unwrap().unwrap(),
            profile: None,
            effective: PermissionSet {
                libraries: Libraries::Only([2].into()),
                ..PermissionSet::default()
            },
            agent_key: None,
            device: None,
            is_child: false,
        };
        s.conn().execute_batch(
            "INSERT INTO library (id, name, kind, path, created_at) VALUES
                 (1, 'First', 'series', '/first-series', 0), (2, 'Second', 'series', '/second-series', 0);"
        ).unwrap();
        let mut title = WishTitle {
            kind: RequestKind::Series,
            wikidata_id: None,
            tvmaze_id: Some(1),
            scope: Some(SeriesScope {
                season: 1,
                episode: Some(1),
                episodes: vec![1],
                library_id: None,
            }),
            ..film("Q1")
        };
        let (legacy, _) = s.create_wish(&title, "", id, false, None).unwrap().unwrap();
        assert_eq!(
            s.check_wish_decision_scope(legacy, &caller)
                .unwrap_err()
                .code(),
            "forbidden"
        );
        let mut default_title = title.clone();
        bind_series_library(&s, &mut default_title, &Libraries::All).unwrap();
        assert_eq!(default_title.scope.as_ref().unwrap().library_id, Some(1));
        assert_eq!(
            s.wish_conflict(&default_title).unwrap(),
            Some(Conflict::Requested)
        );
        bind_series_library(&s, &mut title, &caller.effective.libraries).unwrap();
        assert_eq!(title.scope.as_ref().unwrap().library_id, Some(2));
        let (command, _) = s.create_wish(&title, "", id, false, None).unwrap().unwrap();
        s.check_wish_decision_scope(command, &caller).unwrap();
        caller.effective.libraries = Libraries::Only([1].into());
        let approved = s
            .approve_wish_for(legacy, &caller)
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            s.wanted_list(None)
                .unwrap()
                .into_iter()
                .find(|w| w.id == approved)
                .unwrap()
                .scope
                .unwrap()
                .library_id,
            Some(1)
        );
        assert_eq!(
            s.check_wish_decision_scope(command, &caller)
                .unwrap_err()
                .code(),
            "forbidden"
        );
    }

    #[test]
    fn request_waits_for_approval_and_auto_skips_it() {
        let (_dir, s) = store();
        let ada = account(&s);
        let (cmd, wanted) = s
            .create_wish(&film("Q1"), "", ada, false, None)
            .unwrap()
            .unwrap();
        assert_eq!(wanted, None, "no watching before approval (R01)");
        assert!(s.wanted_list(None).unwrap().is_empty());
        assert_eq!(
            s.create_wish(&film("Q1"), "", ada, false, None).unwrap(),
            Err(Conflict::Requested)
        );
        let id = s.approve_wish(cmd, ada).unwrap().unwrap().unwrap();
        assert_eq!(s.wanted_list(None).unwrap()[0].id, id);
        assert!(s.approve_wish(cmd, ada).unwrap().is_none(), "decided once");
        assert_eq!(
            s.create_wish(&film("Q1"), "", ada, true, None).unwrap(),
            Err(Conflict::Wanted)
        );
        let (_, auto) = s
            .create_wish(&film("Q2"), "", ada, true, None)
            .unwrap()
            .unwrap();
        assert!(auto.is_some());
    }

    /// R52: the quota counts wishes in a rolling window; rejected ones are refunded, and the
    /// error names the moment the oldest wish leaves the window.
    #[test]
    fn quota_rolls_and_names_the_next_free_moment() {
        let (_dir, s) = store();
        let ada = account(&s);
        let set = PermissionSet {
            quotas: vec![Quota {
                kind: RequestKind::Movie,
                count: 2,
                period_days: 7,
            }],
            ..PermissionSet::default()
        };
        let now = auth::now();
        let (first, _) = s
            .create_wish(&film("Q1"), "", ada, false, None)
            .unwrap()
            .unwrap();
        s.create_wish(&film("Q2"), "", ada, false, None)
            .unwrap()
            .unwrap();
        let first_at: i64 = s
            .conn()
            .query_row(
                "SELECT created_at FROM command WHERE id = ?1",
                [first],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            check_quota(&s, &set, ada, RequestKind::Movie, now).unwrap(),
            Err(first_at + 7 * DAY)
        );
        assert_eq!(
            check_quota(&s, &set, ada, RequestKind::Series, now).unwrap(),
            Ok(()),
            "series have their own quota"
        );
        s.transition(first, "proposed", "rejected", ada, None)
            .unwrap();
        assert_eq!(
            check_quota(&s, &set, ada, RequestKind::Movie, now).unwrap(),
            Ok(())
        );
        assert_eq!(
            check_quota(&s, &set, ada, RequestKind::Movie, now + 8 * DAY).unwrap(),
            Ok(()),
            "window rolled"
        );
    }

    /// Answers wbgetentities for any Q-id with a film and TVmaze shows with a series.
    pub(crate) struct FakeSource;

    impl crate::metadata::Http for FakeSource {
        fn get_json(
            &self,
            url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<Value>, MetaError> {
            let param = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
            if url.contains("wikidata") {
                if param("action").as_deref() == Some("query") {
                    return Ok(Some(json!({"query": {"search": []}})));
                }
                let id = param("ids").unwrap_or_default();
                return Ok(Some(json!({"entities": {id.clone(): {
                    "labels": {"de": {"value": format!("Film {id}")}},
                    "claims": {"P577": [{"mainsnak": {"datavalue": {"value": {"time": "+2020-01-01T00:00:00Z"}}}}]}
                }}})));
            }
            if let Some(id) = url
                .strip_suffix("/episodes")
                .and_then(|u| u.rsplit('/').next())
            {
                return Ok(Some(if id == "42" {
                    json!([
                        {"season":1,"number":1,"name":"First"},
                        {"season":1,"number":2,"name":"Second"},
                        {"season":2,"number":1,"name":"Third"}
                    ])
                } else {
                    json!([])
                }));
            }
            let id: i64 = url.rsplit('/').next().unwrap().parse().unwrap_or(0);
            Ok(Some(
                json!({"id": id, "name": format!("Serie {id}"), "premiered": "2021-05-01"}),
            ))
        }
    }

    /// The built-in engine, a news server and a Usenet indexer, all out of reach.
    fn can_watch_now(state: &AppState) {
        state
            .with_store(|s| {
                s.save_usenet_server(
                    None,
                    &crate::usenet::ServerInput {
                        name: "Haupt".into(),
                        host: "127.0.0.1".into(),
                        port: Some(9),
                        tls: false,
                        username: None,
                        password: None,
                        connections: 1,
                        priority: 0,
                        enabled: true,
                    },
                )
                .unwrap()
                .unwrap();
                s.conn().execute_batch(
                    "INSERT INTO download_client (name, kind, url, created_at, options)
                         VALUES ('Eingebaut', 'usenet', '', 0, '{}');
                     INSERT INTO indexer (name, protocol, url, created_at)
                         VALUES ('Test', 'newznab', 'http://127.0.0.1:9', 0);",
                )
            })
            .unwrap()
            .unwrap();
    }

    /// D108: "Jetzt schauen" needs the built-in engine, a news server and a Usenet indexer;
    /// it makes an auto wish marked `watch_now`, searches at once and a second press follows
    /// the same wish. Its page follows it.
    #[tokio::test]
    async fn watch_now_wishes_a_film_and_follows_it() {
        use crate::server::testing::*;
        let (_dir, state) = state();
        let state = state.with_metadata(std::sync::Arc::new(FakeSource));
        // The searches stay queued; run, they find nothing.
        crate::jobs::hold(&state);
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let press = || {
            let (app, owner) = (app.clone(), owner.clone());
            async move {
                send(
                    &app,
                    request(
                        "POST",
                        "/api/v1/watch-now",
                        Some(&owner),
                        json!({"wikidata_id": "Q7"}),
                    ),
                )
                .await
            }
        };
        let (status, body) = press().await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], json!("watch_now_unavailable"));
        can_watch_now(&state);
        let (status, body) = press().await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["state"], json!("searching"));
        assert_eq!(body["kept"], json!(false));
        let id = body["wanted_id"].as_i64().unwrap();
        let (watch_now, searches): (bool, i64) = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT watch_now, (SELECT COUNT(*) FROM job WHERE kind = 'search')
                     FROM wanted WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!((watch_now, searches), (true, 1));
        let (status, again) = press().await;
        assert_eq!(
            (status, &again["wanted_id"]),
            (StatusCode::CREATED, &json!(id))
        );
        let (status, markup) = page(&app, &format!("/watch-now/{id}"), Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(markup.contains(&format!("data-watch-now=\"{id}\"")));

        // The paired app of the same account does all of it too (#49).
        let (_, paired) = send(
            &app,
            request(
                "POST",
                "/api/v1/auth/pair",
                None,
                json!({"device_name": "iPhone", "platform": "ios", "name": "Daniel", "password": "geheim123"}),
            ),
        )
        .await;
        let device = paired["token"].as_str().unwrap().to_owned();
        let from_app = |method: &'static str, uri: String, body: Value| {
            let (app, device) = (app.clone(), device.clone());
            async move { send(&app, request(method, &uri, Some(&device), body)).await }
        };
        let start = |qid: &str| {
            from_app(
                "POST",
                "/api/v1/watch-now".into(),
                json!({ "wikidata_id": qid }),
            )
        };
        let (status, body) = start("Q8").await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let path = format!("/api/v1/watch-now/{}", body["wanted_id"]);
        let (status, body) = from_app("GET", path.clone(), json!(null)).await;
        assert_eq!((status, &body["kept"]), (StatusCode::OK, &json!(false)));
        let (_, key) = state
            .with_store(|s| s.create_agent_key(1, "Agent"))
            .unwrap()
            .unwrap()
            .unwrap();
        let (status, _) = send(&app, request("GET", &path, Some(&key), json!(null))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "agents follow no such wish");
        let (status, body) = from_app("POST", format!("{path}/keep"), json!(null)).await;
        assert_eq!((status, &body["kept"]), (StatusCode::OK, &json!(true)));
        let (_, body) = start("Q9").await;
        let path = format!("/api/v1/watch-now/{}", body["wanted_id"]);
        let (status, _) = from_app("DELETE", path, json!(null)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // One episode, named like a wish; a second press follows it, its page names it.
        let episode = |body: Value| from_app("POST", "/api/v1/watch-now".into(), body);
        let second = json!({"kind": "series", "tvmaze_id": 42, "season": 1, "episode": 2});
        let (status, body) = episode(second.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["wanted_id"].clone();
        let (_, again) = episode(json!({"tvmaze_id": 42, "season": 1, "episode": 2})).await;
        assert_eq!(again["wanted_id"], id);
        let (status, _) = episode(json!({"tvmaze_id": 42, "season": 1})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a whole season");
        let (status, body) = from_app("GET", format!("/api/v1/watch-now/{id}"), json!(null)).await;
        assert_eq!(
            (status, &body["state"]),
            (StatusCode::OK, &json!("searching"))
        );
        let (status, markup) = page(&app, &format!("/watch-now/{id}"), Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(markup.contains("Serie 42 S01E02"), "{markup}");
        // A season wish covers its episodes.
        let (status, _) = from_app(
            "POST",
            "/api/v1/wanted".into(),
            json!({"kind": "series", "tvmaze_id": 42, "season": 2}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, body) = episode(json!({"tvmaze_id": 42, "season": 2, "episode": 1})).await;
        assert_eq!((status, &body["kept"]), (StatusCode::CREATED, &json!(true)));
        let (_, markup) = page(&app, "/discover?series=42", Some(&owner)).await;
        assert!(
            markup.contains("data-api=\"/api/v1/watch-now\""),
            "{markup}"
        );
    }

    /// What is wished already is watched now, too, and stays: a film through its wish, an episode
    /// of a series wished as a whole through one beside it. When nothing plays, or it does, the
    /// wish is an ordinary one again.
    #[tokio::test]
    async fn what_is_wished_already_is_watched_and_stays() {
        use crate::server::testing::*;
        let (_dir, state) = state();
        let state = state.with_metadata(std::sync::Arc::new(FakeSource));
        crate::jobs::hold(&state);
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        can_watch_now(&state);
        let call = |method: &'static str, uri: String, body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move { send(&app, request(method, &uri, Some(&owner), body)).await }
        };
        let row = |id: i64| {
            let sql = "SELECT state, watch_now, watch_keep, scope,
                           (SELECT count(*) FROM job WHERE key = 'search:' || wanted.id
                            AND state = 'pending')
                       FROM wanted WHERE id = ?1";
            type Row = (String, bool, bool, Option<String>, i64);
            let read = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Row> {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            };
            let row = state.with_store(|s| s.conn().query_row(sql, [id], read));
            row.unwrap().unwrap()
        };
        let searched = |id: i64| {
            let sql = "UPDATE job SET state = 'done' WHERE key = 'search:' || ?1";
            state
                .with_store(|s| s.conn().execute(sql, [id]))
                .unwrap()
                .unwrap();
            // A while ago.
            let sql = "UPDATE wanted SET created_at = created_at - 600,
                           last_search_at = created_at - 600 WHERE id = ?1";
            state
                .with_store(|s| s.conn().execute(sql, [id]))
                .unwrap()
                .unwrap();
        };

        let film = json!({"kind": "movie", "wikidata_id": "Q7"});
        let (status, body) = call("POST", "/api/v1/wanted".into(), film).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let wish = 1;
        searched(wish);
        // Its last download failed, and the server stopped before it said so.
        let sql = "UPDATE wanted SET state = 'downloading' WHERE id = ?1";
        state
            .with_store(|s| s.conn().execute(sql, [wish]))
            .unwrap()
            .unwrap();
        let watch = json!({"wikidata_id": "Q7"});
        let (status, body) = call("POST", "/api/v1/watch-now".into(), watch.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["wanted_id"], json!(wish));
        assert_eq!(
            (&body["state"], &body["kept"]),
            (&json!("searching"), &json!(true))
        );
        assert_eq!(row(wish), ("monitored".into(), true, true, None, 1));
        // Pressed again it is only followed; it cannot be removed, and its page offers nothing.
        let (_, again) = call("POST", "/api/v1/watch-now".into(), watch.clone()).await;
        assert_eq!(again["wanted_id"], json!(wish));
        assert_eq!(row(wish).4, 1);
        let uri = format!("/api/v1/watch-now/{wish}");
        let (status, body) = call("DELETE", uri.clone(), json!(null)).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (StatusCode::CONFLICT, &json!("watch_now_kept"))
        );
        let (_, body) = call("GET", "/api/v1/requests".into(), json!(null)).await;
        assert_eq!(body["requests"][0]["watch_now"], json!(false));
        // Nothing plays.
        searched(wish);
        assert!(crate::watch_now::settle(&state, wish) && !crate::watch_now::settle(&state, wish));
        assert_eq!(row(wish), ("monitored".into(), false, false, None, 0));
        let (_, body) = call("GET", uri, json!(null)).await;
        assert_eq!(
            (&body["state"], &body["kept"]),
            (&json!("not_found"), &json!(true))
        );
        // Pressed once more right after a search: there is nothing new, and indexers count.
        let sql = "UPDATE wanted SET last_search_at = ?2 WHERE id = ?1";
        state
            .with_store(|s| s.conn().execute(sql, [wish, auth::now() - 60]))
            .unwrap()
            .unwrap();
        let (_, body) = call("POST", "/api/v1/watch-now".into(), watch).await;
        assert_eq!(body["state"], json!("not_found"));
        assert_eq!(row(wish), ("monitored".into(), false, false, None, 0));

        let series = json!({"kind": "series", "tvmaze_id": 42});
        let (status, body) = call("POST", "/api/v1/wanted".into(), series).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let episode = json!({"tvmaze_id": 42, "season": 1, "episode": 2});
        let (status, body) = call("POST", "/api/v1/watch-now".into(), episode.clone()).await;
        assert_eq!(
            (status, &body["kept"]),
            (StatusCode::CREATED, &json!(true)),
            "{body}"
        );
        let beside = body["wanted_id"].as_i64().unwrap();
        let (_, on, stays, scope, searches) = row(beside);
        assert!(on && stays && scope.unwrap().contains(r#""episode":2"#));
        assert_eq!((beside > 2, searches), (true, 1));
        assert_eq!(row(2).0, "monitored", "the series is wished as before");
        let (_, again) = call("POST", "/api/v1/watch-now".into(), episode).await;
        assert_eq!(again["wanted_id"], json!(beside));
        let (_, me) = call("GET", "/api/v1/me".into(), json!(null)).await;
        assert_eq!(
            (&me["watch_now"], &me["watch_now_episodes"]),
            (&json!(true), &json!(true))
        );

        // An unkept one that nobody watched goes a day after the press, one that stays becomes
        // ordinary; how long it was wished before says nothing.
        for (time, stays_on) in [("created_at", true), ("updated_at", false)] {
            let sql = format!("UPDATE wanted SET {time} = 0");
            state
                .with_store(|s| s.conn().execute(&sql, []))
                .unwrap()
                .unwrap();
            crate::watch_now::expire(&state);
            let (now, on, stays, ..) = row(beside);
            assert_eq!(
                (now.as_str(), on, stays),
                ("monitored", stays_on, stays_on),
                "{time}"
            );
        }
    }

    /// A title comes once for everybody: somebody else's wish is watched, too, and stays theirs.
    /// Not when its episodes land in a library the caller does not see.
    #[tokio::test]
    async fn the_wish_of_another_account_is_watched_and_stays_theirs() {
        use crate::server::testing::*;
        let (_dir, state) = state();
        let state = state.with_metadata(std::sync::Arc::new(FakeSource));
        crate::jobs::hold(&state);
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        can_watch_now(&state);
        let guest = auth::new_token().unwrap();
        state
            .with_store(|s| {
                s.conn()
                    .execute_batch(
                        "INSERT INTO library (id, name, kind, path, created_at) VALUES
                             (1, 'Eins', 'series', '/eins', 0), (2, 'Zwei', 'series', '/zwei', 0);",
                    )
                    .unwrap();
                let mut rights = symmedia_domain::permissions::Template::Family.permission_set();
                // May wish without approval, but does not decide about the wishes of others.
                rights
                    .rights
                    .remove(&symmedia_domain::permissions::Permission::Approve);
                rights.libraries = Libraries::Only([2].into());
                let kind = crate::accounts::AccountKind::Guest;
                let id = s.create_account("Gast", kind, "x", &rights).unwrap();
                s.create_session(id, &guest).unwrap();
            })
            .unwrap();
        let call = |token: &str, method: &'static str, uri: String, body: Value| {
            let (app, token) = (app.clone(), token.to_owned());
            async move { send(&app, request(method, &uri, Some(&token), body)).await }
        };
        let film = json!({"kind": "movie", "wikidata_id": "Q7"});
        let (status, body) = call(&owner, "POST", "/api/v1/wanted".into(), film).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let watch =
            |token: &str, body: Value| call(token, "POST", "/api/v1/watch-now".into(), body);
        // Only who pressed it too may follow somebody else's wish.
        let follow = || call(&guest, "GET", "/api/v1/watch-now/1".into(), json!(null));
        let page = || call(&guest, "GET", "/watch-now/1".into(), json!(null));
        assert_eq!(follow().await.0, StatusCode::NOT_FOUND);
        assert_eq!(page().await.0, StatusCode::NOT_FOUND);
        let (status, body) = watch(&guest, json!({"wikidata_id": "Q7"})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(follow().await.0, StatusCode::OK);
        assert_eq!(
            (&body["wanted_id"], &body["kept"]),
            (&json!(1), &json!(true))
        );
        for (method, uri) in [
            ("POST", "/api/v1/watch-now/1/keep"),
            ("DELETE", "/api/v1/watch-now/1"),
        ] {
            let (status, _) = call(&guest, method, uri.into(), json!(null)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method}");
        }
        let account = |id: i64| -> i64 {
            let sql = "SELECT account_id FROM wanted WHERE id = ?1";
            let row = state.with_store(|s| s.conn().query_row(sql, [id], |r| r.get(0)));
            row.unwrap().unwrap()
        };
        assert_eq!(account(1), 1, "still the owner's");

        let episode = json!({"tvmaze_id": 42, "season": 1, "episode": 2});
        let mut own = Vec::new();
        for token in [&guest, &owner] {
            let (status, body) = watch(token, episode.clone()).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            own.push(body["wanted_id"].as_i64().unwrap());
        }
        assert_ne!(own[0], own[1], "one for each library");
        assert_eq!((account(own[0]), account(own[1])), (2, 1));
        // Pressed again, each follows the one for the own library, not the latest.
        for (token, id) in [(&guest, own[0]), (&owner, own[1])] {
            let (_, body) = watch(token, episode.clone()).await;
            assert_eq!(body["wanted_id"], json!(id));
        }
    }

    /// What the page has just asked is not asked again by the press, a listed episode needs no
    /// question at all, and a drive without space says so instead of letting anyone wait.
    #[tokio::test]
    async fn watching_now_asks_the_sources_once() {
        use crate::server::testing::*;
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Counting(FakeSource, AtomicUsize);
        impl crate::metadata::Http for Counting {
            fn get_json(
                &self,
                url: &str,
                params: &[(&str, String)],
            ) -> Result<Option<Value>, MetaError> {
                self.1.fetch_add(1, Ordering::SeqCst);
                self.0.get_json(url, params)
            }
        }
        let (dir, state) = state();
        let source = std::sync::Arc::new(Counting(FakeSource, AtomicUsize::new(0)));
        let state = state.with_metadata(source.clone());
        crate::jobs::hold(&state);
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        can_watch_now(&state);
        let asked = || source.1.swap(0, Ordering::SeqCst);
        let call = |method: &'static str, uri: &'static str, body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move { send(&app, request(method, uri, Some(&owner), body)).await }
        };
        let watch = |body: Value| call("POST", "/api/v1/watch-now", body);

        let page = "/api/v1/series/42/episodes";
        let (status, body) = call("GET", page, json!(null)).await;
        assert_eq!(
            (status, body["episodes"].as_array().unwrap().len()),
            (StatusCode::OK, 3)
        );
        assert_eq!(asked(), 3);
        let (status, body) = watch(json!({"tvmaze_id": 42, "season": 2, "episode": 1})).await;
        assert_eq!((status, asked()), (StatusCode::CREATED, 0), "{body}");
        let sql = "INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                       VALUES (9, 'series', 'Eigene Serie', 77, 0, 0);
                   INSERT INTO episode (title_id, season, number) VALUES (9, 3, 4);";
        state
            .with_store(|s| s.conn().execute_batch(sql))
            .unwrap()
            .unwrap();
        let (status, body) = watch(json!({"tvmaze_id": 77, "season": 3, "episode": 4})).await;
        assert_eq!((status, asked()), (StatusCode::CREATED, 0), "{body}");
        let sql = "SELECT name || ' ' || scope FROM wanted WHERE tvmaze_id = 77";
        let wish = state.with_store(|s| s.conn().query_row(sql, [], |r| r.get::<_, String>(0)));
        let scope = r#"{"season":3,"episode":4,"episodes":[4]}"#;
        assert_eq!(wish.unwrap().unwrap(), format!("Eigene Serie {scope}"));

        // A film comes from the search that found it.
        let film = WishTitle {
            kind: RequestKind::Movie,
            name: "Aus der Suche".into(),
            year: Some(2020),
            wikidata_id: Some("Q8".into()),
            tvmaze_id: None,
            imdb_id: Some("tt1".into()),
            format: None,
            authors: Vec::new(),
            quality_height: None,
            scope: None,
            replacement: None,
        };
        state.looked().films.keep("en Q8".into(), film.clone());
        let found = lookup(
            &state,
            RequestKind::Movie,
            Some("Q8".into()),
            None,
            None,
            None,
            None,
        );
        assert_eq!((found.await.unwrap(), asked()), (film, 0));

        let sql = "UPDATE download_client SET options = json_object('download_dir', ?1)";
        let folder = dir.path().to_string_lossy().into_owned();
        state
            .with_store(|s| s.conn().execute(sql, [folder]))
            .unwrap()
            .unwrap();
        let reserve = |gb: &str| {
            let set = |s: &mut Store| s.set_setting(crate::storage::RESERVE_SETTING, gb);
            state.with_store(set).unwrap().unwrap();
        };
        reserve("100000");
        let (status, body) = watch(json!({"wikidata_id": "Q7"})).await;
        let code = &body["error"]["code"];
        assert_eq!((status, code), (StatusCode::CONFLICT, &json!("no_space")));
        reserve("0");
        let (status, _) = watch(json!({"wikidata_id": "Q7"})).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn series_submission_validates_catalog_and_prevents_overlaps() {
        use crate::server::testing::*;
        let (_dir, state) = state();
        let state = state.with_metadata(std::sync::Arc::new(FakeSource));
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let (status, markup) = page(&app, "/discover?series=42", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(markup.contains("name=\"episode\""));
        assert!(markup.contains("Second") && markup.contains("Third"));
        let choose = |season, episode: Option<u32>| {
            let (app, owner) = (app.clone(), owner.clone());
            async move {
                send(
                    &app,
                    request(
                        "POST",
                        "/api/v1/wanted",
                        Some(&owner),
                        json!({
                            "kind":"series", "tvmaze_id":42, "season":season, "episode":episode
                        }),
                    ),
                )
                .await
            }
        };
        assert_eq!(choose(1, Some(99)).await.0, StatusCode::BAD_REQUEST);
        let (status, body) = choose(1, Some(2)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["request"]["title"]["scope"]["episodes"], json!([2]));
        assert_eq!(choose(1, None).await.0, StatusCode::CONFLICT);
        assert_eq!(choose(1, Some(1)).await.0, StatusCode::CREATED);
        assert_eq!(choose(2, None).await.0, StatusCode::CREATED);
        let (status, body) = send(
            &app,
            request(
                "GET",
                "/api/v1/series/42/episodes",
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["episodes"].as_array().unwrap().len(), 3);
        let (status, markup) = page(&app, "/requests", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(markup.contains("Serie 42 · S01E02"));
        assert!(markup.contains("Serie 42 · S02"));
    }

    /// #47: a book no source has an item for is wished by title and authors; title, author and
    /// format identify it against wishes, open requests and the library.
    #[tokio::test]
    async fn books_can_be_wished_by_title_and_author() {
        use crate::server::testing::*;
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let wish = |body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move {
                let (status, body) =
                    send(&app, request("POST", "/api/v1/wanted", Some(&owner), body)).await;
                (status.as_u16(), body)
            }
        };
        let book = |name: &str, author: &str, format: &str| json!({"kind": "book", "name": name, "authors": [author], "format": format});

        let (status, body) = wish(book(" Übungsbuch ", "Erika Muster", "ebook")).await;
        assert_eq!(status, 201, "{body}");
        let title = &body["request"]["title"];
        assert_eq!(title["name"], "Übungsbuch");
        assert_eq!(title["authors"], json!(["Erika Muster"]));
        assert!(title["wikidata_id"].is_null());

        let (status, body) = wish(book("Übungsbuch", "Muster, Erika", "ebook")).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (409, &json!("already_wanted"))
        );
        let (status, body) = wish(book("ÜBUNGSBUCH", "Erika Muster", "ebook")).await;
        assert_eq!(status, 409, "{body}");
        let (status, _) = wish(book("Übungsbuch", "Erika Muster", "audiobook")).await;
        assert_eq!(status, 201, "the other format is a wish of its own");
        let (status, _) = wish(book("Übungsbuch", "Max Beispiel", "ebook")).await;
        assert_eq!(status, 201, "same title, other author");

        for bad in [
            json!({"kind": "book", "format": "ebook"}),
            json!({"kind": "book", "format": "ebook", "name": "Übungsbuch"}),
            json!({"kind": "book", "format": "ebook", "name": " ", "authors": ["Erika Muster"]}),
            json!({"kind": "book", "name": "Anderes Buch", "authors": ["Erika Muster"]}),
            book(&"x".repeat(201), "Erika Muster", "ebook"),
            book("Anderes Buch", &"x".repeat(101), "ebook"),
            json!({"kind": "movie", "name": "Ein Film", "authors": ["Erika Muster"]}),
        ] {
            let (status, body) = wish(bad.clone()).await;
            assert_eq!(status, 400, "{bad}: {body}");
        }

        // The other way round: the same book with a Wikidata id is the wish that already stands.
        let conflict = |name: &str, authors: &[&str]| {
            let authors: Vec<String> = authors.iter().map(|&a| a.to_owned()).collect();
            state
                .with_store(|s| s.book_formats("Q1", name, &authors))
                .unwrap()
                .unwrap()
        };
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    r#"INSERT INTO library (id, name, kind, path, created_at) VALUES (91, 'C', 'book', '/c', 0);
                     INSERT INTO title (id, kind, name, authors, created_at, updated_at)
                         VALUES (91, 'book', 'Übungsbuch', '[]', 0, 0);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, book)
                         VALUES (91, 'c.epub', 1, 0, 0, 91, '{"format":"ebook"}');"#,
                )?;
                s.settle_present_wishes()
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            conflict("übungsbuch", &["Erika Muster"])[0].status,
            Some("wanted")
        );
        assert_eq!(conflict("Übungsbuch", &["Eva Anders"])[0].status, None);
        assert_eq!(conflict("Übungsbuch", &[])[0].status, None);
        let (_, listed) = send(
            &app,
            request("GET", "/api/v1/wanted", Some(&owner), json!(null)),
        )
        .await;
        assert!(
            !listed.to_string().contains(r#""available""#),
            "a book of unknown authors settles nothing: {listed}"
        );

        // A request with an id waits while the same book arrives without one: approving it must
        // not fetch it again.
        let waiting = WishTitle {
            kind: RequestKind::Book,
            name: "Wartebuch".into(),
            year: None,
            wikidata_id: Some("Q2".into()),
            tvmaze_id: None,
            imdb_id: None,
            format: Some(BookFormat::Ebook),
            authors: vec!["Erika Muster".into()],
            quality_height: None,
            scope: None,
            replacement: None,
        };
        let approved = state
            .with_store(|s| {
                let payload = serde_json::to_string(&waiting).unwrap();
                s.conn().execute(
                    "INSERT INTO command (id, kind, payload, reason, account_id, created_at)
                     VALUES (900, 'wanted', ?1, '', 1, 0)",
                    [payload],
                )?;
                assert_eq!(s.wish_conflict(&waiting)?, Some(Conflict::Requested));
                s.conn().execute_batch(
                    r#"INSERT INTO title (id, kind, name, authors, created_at, updated_at)
                         VALUES (92, 'book', 'WARTEBUCH', '["Muster, Erika"]', 0, 0);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, book)
                         VALUES (91, 'w.epub', 1, 0, 0, 92, '{"format":"ebook"}');"#,
                )?;
                s.approve_wish(900, 1)
            })
            .unwrap()
            .unwrap();
        assert_eq!(approved, Some(Err(Conflict::Present)));

        // A copy that reaches the library ends the wish and blocks the next one.
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    r#"INSERT INTO library (id, name, kind, path, created_at) VALUES (90, 'B', 'book', '/b', 0);
                     INSERT INTO title (id, kind, name, authors, created_at, updated_at)
                         VALUES (90, 'book', 'Übungsbuch', '["Erika Muster"]', 0, 0);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, book)
                         VALUES (90, 'a.epub', 1, 0, 0, 90, '{"format":"ebook"}');"#,
                )?;
                s.settle_present_wishes()
            })
            .unwrap()
            .unwrap();
        let settled: Vec<(String, Option<i64>)> = state
            .with_store(|s| {
                s.conn()
                    .prepare("SELECT state, title_id FROM wanted ORDER BY id")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            settled,
            [
                ("available".to_owned(), Some(90)),
                ("monitored".to_owned(), None),
                ("monitored".to_owned(), None)
            ]
        );
        let (_, body) = wish(book("Übungsbuch", "Erika Muster", "ebook")).await;
        assert_eq!(body["error"]["code"], "already_present");
    }

    /// Wikidata knows nothing, Open Library one book (#47).
    struct OnlyOpenLibrary;

    impl crate::metadata::Http for OnlyOpenLibrary {
        fn get_json(
            &self,
            url: &str,
            params: &[(&str, String)],
        ) -> Result<Option<Value>, MetaError> {
            let nothing = params.iter().any(|(_, v)| v == "Unbekannt");
            Ok(Some(if url.ends_with("/search.json") && !nothing {
                json!({"docs": [{"key": "/works/OL3W", "title": "Übungsbuch",
                                 "first_publish_year": 2017, "author_name": ["Erika Muster"]}]})
            } else {
                json!({"search": [], "query": {"search": []}, "entities": {}, "docs": []})
            }))
        }
    }

    /// The Books tab offers an Open Library hit per format, marks a wished one, and always has
    /// the form for a book nobody lists (#47).
    #[tokio::test]
    async fn the_books_tab_requests_books_without_a_wikidata_item() {
        use crate::server::testing::*;
        let (_dir, state) = state();
        let state = state.with_metadata(std::sync::Arc::new(OnlyOpenLibrary));
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO library (name, kind, path, created_at) VALUES ('B', 'book', '/b', 0)",
                    [],
                )
            })
            .unwrap()
            .unwrap();
        let app = crate::server::router(state);
        let owner = owner_token(&app).await;
        let (_, markup) = page(&app, "/discover?kind=book&q=%C3%9Cbungsbuch", Some(&owner)).await;
        assert!(markup.contains(r#"name="authors" value="[&quot;Erika Muster&quot;]""#));
        assert!(
            markup.contains(r#"<details class="card"><summary>"#),
            "closed"
        );
        assert!(
            !markup.contains(r#"value="audiobook""#),
            "no audiobook library, no such format"
        );

        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/wanted",
                Some(&owner),
                json!({"kind": "book", "name": "Übungsbuch", "authors": ["Erika Muster"], "format": "ebook"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, body) = send(
            &app,
            request(
                "GET",
                "/api/v1/discover?kind=book&q=%C3%9Cbungsbuch",
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(body["results"][0]["status"], "wanted", "{body}");

        let (_, markup) = page(&app, "/discover?kind=book&q=Unbekannt", Some(&owner)).await;
        assert!(markup.contains(r#"<details class="card" open><summary>"#));
        assert!(markup.contains(r#"name="name" value="Unbekannt""#));
        let (_, markup) = page(&app, "/discover?kind=movie&q=Unbekannt", Some(&owner)).await;
        assert!(!markup.contains(r#"data-type="names""#));
    }

    /// Thirty films "Harbor 1" to "Harbor 30" of the years 1991 to 2020; every third is French,
    /// the last has no year. Counts the requests.
    #[derive(Default)]
    struct ManyFilms(std::sync::atomic::AtomicUsize);

    impl crate::metadata::Http for ManyFilms {
        fn get_json(&self, _: &str, params: &[(&str, String)]) -> Result<Option<Value>, MetaError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let param = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
            let item = |id: &str| json!([{"mainsnak": {"datavalue": {"value": {"id": id}}}}]);
            Ok(Some(match param("action").as_deref() {
                Some("wbsearchentities") => {
                    let ids: Vec<Value> =
                        (1..=30).map(|n| json!({"id": format!("Q{n}")})).collect();
                    json!({ "search": ids })
                }
                Some("wbgetentities") => {
                    let ids = param("ids").unwrap();
                    let entities = ids.split('|').map(|id| {
                        let n: i32 = id[1..].parse().unwrap();
                        let mut e = json!({"labels": {"de": {"value": format!("Harbor {n}")}},
                            "claims": {"P31": item("Q11424"),
                                "P364": item(if n % 3 == 0 { "Q150" } else { "Q1860" })}});
                        if n < 30 {
                            e["claims"]["P577"] = json!([{"mainsnak": {"datavalue":
                                {"value": {"time": format!("+{}-01-01T00:00:00Z", 1990 + n)}}}}]);
                        }
                        (id.to_owned(), e)
                    });
                    json!({ "entities": entities.collect::<serde_json::Map<_, _>>() })
                }
                _ => json!({"query": {"search": []}}),
            }))
        }
    }

    /// #58: filters and orders see every candidate, not only the 20 that are shown, and ask the
    /// sources nothing more.
    #[tokio::test]
    async fn discover_filters_and_sorts_before_the_cut() {
        use crate::server::testing::*;
        let (_dir, state) = state();
        let films = std::sync::Arc::new(ManyFilms::default());
        let app = crate::server::router(state.clone().with_metadata(films.clone()));
        let owner = owner_token(&app).await;
        let search = |more: &str| {
            let (app, owner) = (app.clone(), owner.clone());
            let uri = format!("/api/v1/discover?kind=movie&q=Harbor{more}");
            async move { send(&app, request("GET", &uri, Some(&owner), json!(null))).await }
        };
        let names = |body: &Value| -> Vec<String> {
            let results = body["results"].as_array().unwrap();
            results
                .iter()
                .map(|h| h["name"].as_str().unwrap().replace("Harbor ", ""))
                .collect()
        };
        let calls = || films.0.load(std::sync::atomic::Ordering::SeqCst);

        let (_, plain) = search("").await;
        assert_eq!(names(&plain).len(), 20);
        assert!(plain.get("left_out_unknown").is_none(), "answer unchanged");
        assert_eq!(names(&plain), names(&search("&sort=&year_from=").await.1));
        let per_search = calls() / 2;

        let (_, newest) = search("&sort=newest").await;
        assert_eq!(names(&newest)[..3], ["29", "28", "27"]);
        let (_, french) = search("&language=fr&sort=oldest&year_from=2010").await;
        assert_eq!(names(&french), ["21", "24", "27"]);
        assert_eq!(french["left_out_unknown"], 1, "30 is French without a year");
        assert_eq!(calls(), per_search * 4);

        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO wanted (kind, name, wikidata_id, created_at, updated_at)
                     VALUES ('movie', 'x', 'Q29', 0, 0)",
                )
            })
            .unwrap()
            .unwrap();
        let (_, new) = search("&sort=newest&status=new").await;
        assert_eq!(names(&new)[..2], ["28", "27"]);
        assert_eq!(names(&new).len(), 20, "the next in line fill up");

        for bad in ["&sort=best", "&year_from=2001&year_to=2000", "&match=title"] {
            let (status, body) = search(bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        }
    }

    /// Phase 2 acceptance over the API: request without auto right waits for approval, the
    /// quota answers with the next free moment, kids profiles and agents cannot wish or approve.
    #[tokio::test]
    async fn wishes_over_the_api() {
        use crate::server::testing::*;
        use axum::http::StatusCode;
        use symmedia_domain::permissions::Template;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let state = AppState::new(store).with_metadata(std::sync::Arc::new(FakeSource));
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let set = Template::WatchAndRequest.permission_set();
        let guest_id = state
            .with_store(|s| {
                s.create_account("Gast", crate::accounts::AccountKind::Guest, "x", &set)
            })
            .unwrap()
            .unwrap();
        let guest = auth::new_token().unwrap();
        state
            .with_store(|s| s.create_session(guest_id, &guest))
            .unwrap()
            .unwrap();
        let wish = |token: &str, body: Value| {
            let app = app.clone();
            let token = token.to_owned();
            async move { send(&app, request("POST", "/api/v1/wanted", Some(&token), body)).await }
        };

        let (status, body) = wish(&guest, json!({"kind": "movie", "wikidata_id": "Q1"})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["request"]["state"], "proposed");
        assert_eq!(
            body["request"]["title"]["name"], "Film Q1",
            "name from the source"
        );
        let request_id = body["request"]["id"].as_i64().unwrap();
        let (_, wanted) = send(
            &app,
            request("GET", "/api/v1/wanted", Some(&guest), Value::Null),
        )
        .await;
        assert!(
            wanted["wanted"].as_array().unwrap().is_empty(),
            "nothing watched yet"
        );
        let (status, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/requests/{request_id}/approve"),
                Some(&guest),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "guests cannot approve");

        let (_, open) = send(
            &app,
            request(
                "GET",
                "/api/v1/requests?state=proposed",
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(open["requests"][0]["requested_by"], "Gast");
        let (status, body) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/requests/{request_id}/approve"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["request"]["state"], "executed");
        let (_, wanted) = send(
            &app,
            request("GET", "/api/v1/wanted", Some(&guest), Value::Null),
        )
        .await;
        assert_eq!(wanted["wanted"][0]["state"], "monitored");
        // The request names the stage and, while it downloads, the progress; no release name.
        let mine = |app: axum::Router, token: String| async move {
            send(
                &app,
                request("GET", "/api/v1/requests", Some(&token), Value::Null),
            )
            .await
            .1
        };
        let list = mine(app.clone(), guest.clone()).await;
        assert_eq!(list["requests"][0]["wanted_state"], "monitored");
        assert!(list["requests"][0]["progress"].is_null());
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "UPDATE wanted SET state = 'downloading' WHERE command_id = {request_id};
                     INSERT INTO download (wanted_id, client_ref, name, protocol, state, progress, created_at, updated_at)
                     SELECT id, 'x', 'Film.Q1.2020.1080p', 'usenet', 'downloading', 0.42, 0, 0 FROM wanted WHERE command_id = {request_id};"
                ))
            })
            .unwrap()
            .unwrap();
        let list = mine(app.clone(), guest.clone()).await;
        assert_eq!(list["requests"][0]["wanted_state"], "downloading");
        assert_eq!(list["requests"][0]["progress"], 0.42);
        assert!(
            !list.to_string().contains("1080p"),
            "no release names (D34)"
        );
        assert!(list["requests"][0]["title_id"].is_null());
        // Once the title is in the catalog the request names it, so the apps can open it.
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO title (id, kind, name, created_at, updated_at) VALUES (77, 'movie', 'Film', 0, 0);
                     UPDATE wanted SET title_id = 77 WHERE command_id = {request_id};"
                ))
            })
            .unwrap()
            .unwrap();
        let list = mine(app.clone(), guest.clone()).await;
        assert_eq!(list["requests"][0]["title_id"], 77);

        // Quota: 5 films a week; the sixth names the moment the first leaves the window.
        for q in ["Q2", "Q3", "Q4", "Q5"] {
            let (status, body) = wish(&guest, json!({"kind": "movie", "wikidata_id": q})).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        let (status, body) = wish(&guest, json!({"kind": "movie", "wikidata_id": "Q6"})).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body["error"]["code"], "request_quota_reached");
        let next = body["error"]["details"]["next_at"].as_i64().unwrap();
        assert!(next > auth::now() + 6 * DAY && next <= auth::now() + 7 * DAY);
        let (status, _) = wish(&guest, json!({"kind": "series", "tvmaze_id": 7})).await;
        assert_eq!(status, StatusCode::CREATED, "series have their own quota");

        // The activity page names what is left per quota and when the next film frees up.
        let (status, body) = send(
            &app,
            request("GET", "/api/v1/activity", Some(&guest), Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let quotas = body["quotas"].as_array().unwrap();
        let film = quotas.iter().find(|q| q["kind"] == "movie").unwrap();
        assert_eq!(
            (film["count"].as_u64(), film["used"].as_u64()),
            (Some(5), Some(5))
        );
        assert_eq!(film["next_at"].as_i64(), Some(next));
        let series = quotas.iter().find(|q| q["kind"] == "series").unwrap();
        assert_eq!(series["used"], 1);
        assert!(series["next_at"].is_null());
        assert!(
            body["storage"].as_array().unwrap().is_empty(),
            "no library yet"
        );

        // The owner has the auto right: watched at once; a second wish is a conflict.
        let (_, body) = wish(&owner, json!({"kind": "series", "tvmaze_id": 8})).await;
        assert_eq!(body["request"]["state"], "executed");
        let (status, body) = wish(&owner, json!({"kind": "series", "tvmaze_id": 8})).await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (StatusCode::CONFLICT, Some("already_wanted"))
        );
        let (status, body) = wish(&owner, json!({"kind": "series", "tvmaze_id": 7})).await;
        assert_eq!(body["error"]["code"], "already_requested", "{status}");

        // A kids profile never wishes.
        let (_, kid) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Lio", "is_child": true, "max_age": 6}),
            ),
        )
        .await;
        let kid = kid["id"].as_i64().unwrap();
        send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{kid}/switch"),
                Some(&owner),
                json!({}),
            ),
        )
        .await;
        let (status, _) = wish(&owner, json!({"kind": "movie", "wikidata_id": "Q9"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    /// Indexer in memory for book searches: answers caps and every search with the same
    /// self-made releases (names as real indexers list them) and remembers the requests.
    struct BookIndexer {
        seen: std::sync::Mutex<Vec<crate::net::Request>>,
    }

    impl crate::net::Net for BookIndexer {
        fn send(&self, r: crate::net::Request) -> Result<crate::net::Reply, crate::net::NetError> {
            self.seen.lock().unwrap().push(r.clone());
            let body = if r.param("t") == Some("caps") {
                r#"<caps><searching><search available="yes" supportedParams="q"/></searching>
                   <categories><category id="7000" name="Books"/></categories></caps>"#
                    .to_owned()
            } else {
                let items: String = [
                    "Franz.Kafka.Die.Verwandlung.German.PDF-SYMTEST",
                    "Franz.Kafka.Die.Verwandlung.German.EPUB-SYMTEST",
                    "Franz.Kafka.Die.Verwandlung.Hoerbuch.German.MP3-SYMTEST",
                    "Franz.Kafka.Die.Verwandlung.Hoerbuch.ungekuerzt.German.M4B-SYMTEST",
                    "Mueller.Die.Verwandlung.der.Stadt.German.EPUB-SYMTEST",
                ]
                .iter()
                .map(|t| {
                    format!(
                        "<item><title>{t}</title><guid>{t}</guid>\
                         <link>http://idx.test/api?t=get&amp;id={t}</link><size>1048576</size></item>"
                    )
                })
                .collect();
                format!("<rss><channel>{items}</channel></rss>")
            };
            Ok(crate::net::Reply {
                status: 200,
                headers: Vec::new(),
                body: body.into_bytes(),
            })
        }
    }

    /// Stufe 2 phase 6 acceptance with recorded real Wikidata answers: "Entdecken" finds the
    /// work with its author, an E-Book wish searches the book category with author and title,
    /// the decision takes the EPUB, the import places it under `Author/Title/` and the work gets
    /// the wished Wikidata id; the E-Book then counts as present while the audiobook stays
    /// wishable, and the audiobook import joins the same work (D64).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn book_wishes_from_discovery_to_the_library() {
        run_book_scenario(std::sync::Arc::new(
            crate::metadata::recorded::Recorded::from_fixture(include_str!(
                "../tests/fixtures/book_wishes_recorded.json"
            )),
        ))
        .await;
    }

    /// Records `tests/fixtures/book_wishes_recorded.json` live (needs network):
    /// `cargo test -p symmedia --lib record_book_wishes_fixture -- --ignored`.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn record_book_wishes_fixture() {
        let http = std::sync::Arc::new(crate::metadata::recorded::Recording::default());
        run_book_scenario(http.clone()).await;
        http.write(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/book_wishes_recorded.json"),
            "live Wikidata answers for wanted::tests::book_wishes_from_discovery_to_the_library, recorded by record_book_wishes_fixture",
        );
    }

    async fn run_book_scenario(http: std::sync::Arc<dyn crate::metadata::Http>) {
        use crate::server::router;
        use crate::server::testing::*;
        use axum::http::StatusCode;
        let indexer = std::sync::Arc::new(BookIndexer {
            seen: std::sync::Mutex::new(Vec::new()),
        });
        let (dir, state) = state();
        let state = state
            .with_ffprobe("ffprobe".into())
            .with_metadata(http)
            .with_net(indexer.clone());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        send(
            &app,
            request(
                "PATCH",
                "/api/v1/settings",
                Some(&owner),
                json!({"language": "de"}),
            ),
        )
        .await;
        let books = dir.path().join("Bücher");
        let audio = dir.path().join("Hörbücher");
        for (name, kind, path) in [
            ("Bücher", "book", &books),
            ("Hörbücher", "audiobook", &audio),
        ] {
            std::fs::create_dir_all(path).unwrap();
            let (status, _) = send(
                &app,
                request(
                    "POST",
                    "/api/v1/libraries",
                    Some(&owner),
                    json!({"name": name, "kind": kind, "path": path}),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
        }
        state
            .with_store(|s| {
                s.save_indexer(
                    None,
                    &serde_json::from_value(json!({
                        "name": "Test", "protocol": "newznab", "url": "http://idx.test"
                    }))
                    .unwrap(),
                )
            })
            .unwrap()
            .unwrap()
            .unwrap();

        let discover = || async {
            let (status, body) = send(
                &app,
                request(
                    "GET",
                    "/api/v1/discover?kind=book&q=Die%20Verwandlung",
                    Some(&owner),
                    Value::Null,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body["results"]
                .as_array()
                .unwrap()
                .iter()
                .find(|h| {
                    h["authors"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|n| n == "Franz Kafka"))
                })
                .cloned()
                .unwrap_or_else(|| panic!("no Kafka work in {body}"))
        };
        let hit = discover().await;
        assert_eq!(hit["name"], "Die Verwandlung");
        assert_eq!(
            hit["formats"],
            json!([{"format": "ebook", "status": null}, {"format": "audiobook", "status": null}])
        );
        let qid = hit["wikidata_id"].as_str().unwrap().to_owned();

        let wish = |format: &'static str| {
            let app = app.clone();
            let owner = owner.clone();
            let qid = qid.clone();
            async move {
                send(
                    &app,
                    request(
                        "POST",
                        "/api/v1/wanted",
                        Some(&owner),
                        json!({"kind": "book", "wikidata_id": qid, "format": format}),
                    ),
                )
                .await
            }
        };
        let (status, body) = wish("ebook").await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["request"]["title"]["format"], "ebook");
        assert_eq!(body["request"]["title"]["authors"], json!(["Franz Kafka"]));

        // Search, decide, a finished download, import: once per format.
        let fixture = |name: &str| -> Vec<u8> {
            std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .join(name),
            )
            .unwrap()
        };
        let acquire = |format: &'static str, file: &'static str| {
            let state = state.clone();
            let downloads = dir.path().join("downloads");
            let bytes = fixture(file);
            async move {
                tokio::task::spawn_blocking(move || {
                    let wanted: i64 = state
                        .with_store(|s| {
                            s.conn().query_row(
                                "SELECT id FROM wanted WHERE format = ?1",
                                [format],
                                |r| r.get(0),
                            )
                        })
                        .unwrap()
                        .unwrap();
                    let report = crate::indexers::search_wanted(&state, wanted).unwrap();
                    let chosen = report.chosen.first().cloned().expect("a release is chosen");
                    let folder = downloads.join(&chosen);
                    std::fs::create_dir_all(&folder).unwrap();
                    let ext = file.rsplit('.').next().unwrap();
                    std::fs::write(folder.join(format!("{chosen}.{ext}")), bytes).unwrap();
                    std::fs::write(folder.join(format!("{chosen}.nfo")), b"x").unwrap();
                    let download = state
                        .with_store(|s| {
                            s.conn().execute(
                                "UPDATE wanted SET state = 'downloading' WHERE id = ?1",
                                [wanted],
                            )?;
                            s.conn().execute(
                                "INSERT INTO download (wanted_id, client_ref, name, protocol, state,
                                 local_path, created_at, updated_at)
                                 VALUES (?1, 'x', ?2, 'usenet', 'completed', ?3, 0, 0)",
                                params![wanted, chosen, folder.to_str().unwrap()],
                            )?;
                            Ok::<_, rusqlite::Error>(s.conn().last_insert_rowid())
                        })
                        .unwrap()
                        .unwrap();
                    let out = crate::import::run(&state, download).unwrap();
                    (chosen, out)
                })
                .await
                .unwrap()
            }
        };
        let (chosen, out) = acquire("ebook", "verwandlung.epub").await;
        assert_eq!(chosen, "Franz.Kafka.Die.Verwandlung.German.EPUB-SYMTEST");
        assert_eq!(
            out["imported"][0]["rel_path"], "Franz Kafka/Die Verwandlung/Die Verwandlung.epub",
            "{out}"
        );
        assert!(
            books
                .join("Franz Kafka/Die Verwandlung/Die Verwandlung.epub")
                .exists()
        );
        {
            let seen = indexer.seen.lock().unwrap();
            let search = seen
                .iter()
                .find(|r| r.param("t") == Some("search"))
                .unwrap();
            assert_eq!(search.param("cat"), Some("7020"));
            assert_eq!(search.param("q"), Some("Kafka Die Verwandlung"));
        }
        let title_id = out["title_id"]
            .as_i64()
            .expect("the work is in the catalog");
        let (status, detail) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/titles/{title_id}"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["title"]["wikidata_id"], qid.as_str(), "{detail}");
        assert_eq!(
            detail["wish_formats"],
            json!([{"format": "audiobook", "status": null}]),
            "the missing format can be wished from the work page"
        );

        let hit = discover().await;
        assert_eq!(hit["title_id"], title_id);
        assert_eq!(
            hit["formats"],
            json!([{"format": "ebook", "status": "present"}, {"format": "audiobook", "status": null}])
        );
        let (status, body) = wish("ebook").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "already_present");
        let (status, body) = wish("audiobook").await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let (chosen, out) = acquire("audiobook", "verwandlung.m4b").await;
        assert_eq!(
            chosen,
            "Franz.Kafka.Die.Verwandlung.Hoerbuch.ungekuerzt.German.M4B-SYMTEST"
        );
        assert_eq!(
            out["title_id"], title_id,
            "the audiobook joins the work: {out}"
        );
        assert!(
            audio
                .join("Franz Kafka/Die Verwandlung/Die Verwandlung.m4b")
                .exists()
        );
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null),
        )
        .await;
        let works = list["titles"].as_array().unwrap();
        assert_eq!(works.len(), 1, "{list}");
        assert_eq!(works[0]["formats"], json!(["audiobook", "ebook"]));
        let (_, wanted) = send(
            &app,
            request("GET", "/api/v1/wanted", Some(&owner), Value::Null),
        )
        .await;
        let states: Vec<(&str, &str)> = wanted["wanted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| (w["format"].as_str().unwrap(), w["state"].as_str().unwrap()))
            .collect();
        assert_eq!(states, [("audiobook", "available"), ("ebook", "available")]);
    }

    /// A book author's page (TestFlight feedback, D91): the person's books from Wikidata reach
    /// the library like their films do — with the title when the server has the work, and only
    /// those for accounts without the discover right.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_author_page_lists_the_books_of_the_library() {
        use crate::server::testing::*;
        use symmedia_domain::permissions::Template;

        struct Author;
        impl crate::metadata::Http for Author {
            fn get_json(
                &self,
                _: &str,
                params: &[(&str, String)],
            ) -> Result<Option<Value>, crate::metadata::MetaError> {
                let param = |k: &str| {
                    params
                        .iter()
                        .find(|(n, _)| *n == k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                if param("action") == "query" {
                    let hits = match param("srsearch").as_str() {
                        s if s.contains("P50=Q5") => {
                            json!([{"title": "Q123"}, {"title": "Q999"}])
                        }
                        _ => json!([]),
                    };
                    return Ok(Some(json!({"query": {"search": hits}})));
                }
                let mut entities = serde_json::Map::new();
                for id in param("ids").split('|') {
                    let written =
                        json!({"P50": [{"mainsnak": {"datavalue": {"value": {"id": "Q5"}}}}]});
                    let e = match id {
                        "Q5" => json!({"labels": {"de": {"value": "Franz Kafka"}},
                            "claims": {"P31": [{"mainsnak": {"datavalue": {"value": {"id": "Q5"}}}}]}}),
                        "Q123" => {
                            json!({"labels": {"de": {"value": "Der Process"}}, "claims": written})
                        }
                        "Q999" => {
                            json!({"labels": {"de": {"value": "Das Schloss"}}, "claims": written})
                        }
                        _ => json!({"missing": ""}),
                    };
                    entities.insert(id.to_owned(), e);
                }
                Ok(Some(json!({"entities": entities})))
            }
        }

        let (dir, state) = state();
        let state = state.with_metadata(std::sync::Arc::new(Author));
        let books = dir.path().join("Bücher");
        std::fs::create_dir_all(&books).unwrap();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let (_, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Bücher", "kind": "book", "path": books}),
            ),
        )
        .await;
        let library = created["id"].as_i64().unwrap();
        state
            .with_store(|s| -> Result<(), StoreError> {
                s.conn().execute(
                    "INSERT INTO title (id, kind, name, wikidata_id, created_at, updated_at)
                     VALUES (7, 'book', 'Der Process', 'Q123', 0, 0)",
                    [],
                )?;
                s.conn().execute(
                    "INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at,
                                             title_id, match_state, book)
                     VALUES (?1, 'Kafka/Der Process/Der Process.pdf', 1, 0, 0, 7, 'matched',
                             '{\"format\":\"ebook\",\"title\":\"Der Process\",\"source\":\"folder\"}')",
                    params![library],
                )?;
                Ok(())
            })
            .unwrap()
            .unwrap();

        let (status, body) = send(
            &app,
            request("GET", "/api/v1/people/Q5/titles", Some(&owner), Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["name"], "Franz Kafka");
        let results = body["results"].as_array().unwrap().clone();
        assert_eq!(results.len(), 2, "{body}");
        let book = |qid: &str| {
            results
                .iter()
                .find(|r| r["wikidata_id"] == qid)
                .unwrap()
                .clone()
        };
        assert_eq!(book("Q123")["kind"], "book");
        assert_eq!(book("Q123")["authors"], json!(["Franz Kafka"]));
        assert_eq!(book("Q123")["title_id"], 7, "the work the library has");
        assert!(book("Q999")["title_id"].is_null(), "not in the library");

        // Without the discover right only the book the library has stays.
        let viewer = state
            .with_store(|s| {
                s.create_account(
                    "Mitleser",
                    crate::accounts::AccountKind::Guest,
                    "x",
                    &Template::WatchOnly.permission_set(),
                )
            })
            .unwrap()
            .unwrap();
        let token = auth::new_token().unwrap();
        state
            .with_store(|s| s.create_session(viewer, &token))
            .unwrap()
            .unwrap();
        let (status, body) = send(
            &app,
            request("GET", "/api/v1/people/Q5/titles", Some(&token), Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let results = body["results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{body}");
        assert_eq!(results[0]["title_id"], 7);
    }

    /// #86: hits carry the active profile's own marks of titles the server knows, also outside
    /// the library, and never those of another profile.
    #[tokio::test]
    async fn hits_carry_the_marks_of_the_active_profile_only() {
        use crate::server::testing::*;

        struct Known;
        impl crate::metadata::Http for Known {
            fn get_json(
                &self,
                _: &str,
                params: &[(&str, String)],
            ) -> Result<Option<Value>, MetaError> {
                let param = |k: &str| {
                    params
                        .iter()
                        .find(|(n, _)| *n == k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                let item = |id: &str| json!([{"mainsnak": {"datavalue": {"value": {"id": id}}}}]);
                Ok(Some(match param("action").as_str() {
                    "wbsearchentities" => json!({"search": [{"id": "Q1"}, {"id": "Q2"}]}),
                    "query" if param("srsearch").contains("P161=Q5") => {
                        json!({"query": {"search": [{"title": "Q1"}, {"title": "Q2"}, {"title": "Q3"}]}})
                    }
                    "wbgetentities" => {
                        let ids = param("ids");
                        let entities = ids.split('|').map(|id| {
                            let claims = match id {
                                "Q3" => json!({"P31": item("Q5398426"),
                                    "P8600": [{"mainsnak": {"datavalue": {"value": "77"}}}]}),
                                "Q5" => json!({"P31": item("Q5")}),
                                _ => json!({"P31": item("Q11424")}),
                            };
                            let entity = json!({"labels": {"de": {"value": format!("Harbor {id}")}},
                                "claims": claims});
                            (id.to_owned(), entity)
                        });
                        json!({"entities": entities.collect::<serde_json::Map<_, _>>()})
                    }
                    _ => json!({"query": {"search": []}}),
                }))
            }
        }

        let (_dir, state) = state();
        let state = state.with_metadata(std::sync::Arc::new(Known));
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let call = |method: &'static str, uri: String, body: Value| {
            let (app, owner) = (app.clone(), owner.clone());
            async move { send(&app, request(method, &uri, Some(&owner), body)).await }
        };
        // Both known to the server, neither in a library.
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO title (id, kind, name, wikidata_id, created_at, updated_at)
                     VALUES (7, 'movie', 'Harbor Q1', 'Q1', 0, 0);
                     INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                     VALUES (8, 'series', 'Harbor Q3', 77, 0, 0)",
                )
            })
            .unwrap()
            .unwrap();
        // Title id → (seen, rating, known_title_id) of every hit, by Wikidata id.
        let marks = |body: &Value| -> Vec<(String, Value, Value, Value)> {
            let mut hits: Vec<_> = body["results"]
                .as_array()
                .unwrap_or_else(|| panic!("{body}"))
                .iter()
                .map(|h| {
                    (
                        h["wikidata_id"].as_str().unwrap().to_owned(),
                        h["seen"].clone(),
                        h["rating"].clone(),
                        h["known_title_id"].clone(),
                    )
                })
                .collect();
            hits.sort_by(|a, b| a.0.cmp(&b.0));
            hits
        };
        let none = |qid: &str| (qid.to_owned(), Value::Null, Value::Null, Value::Null);
        let discover = "/api/v1/discover?kind=movie&q=Harbor";
        let person = "/api/v1/people/Q5/titles";

        let (_, before) = call("GET", discover.into(), json!(null)).await;
        assert_eq!(marks(&before), [none("Q1"), none("Q2")]);

        let (status, _) = call(
            "POST",
            "/api/v1/history/manual".into(),
            json!({"title_id": 7}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        call(
            "PUT",
            "/api/v1/titles/7/stars".into(),
            json!({"stars": 4.5}),
        )
        .await;
        call("PUT", "/api/v1/titles/8/stars".into(), json!({"stars": 3})).await;

        let seen = ("Q1".to_owned(), json!(true), json!(4.5), json!(7));
        let rated = ("Q3".to_owned(), json!(false), json!(3.0), json!(8));
        let (_, found) = call("GET", discover.into(), json!(null)).await;
        assert_eq!(marks(&found), [seen.clone(), none("Q2")]);
        assert!(
            found["results"][0]["title_id"].is_null(),
            "not in the library"
        );
        let (_, works) = call("GET", person.into(), json!(null)).await;
        assert_eq!(marks(&works), [seen.clone(), none("Q2"), rated.clone()]);

        // A second profile of the same account sees none of them, only its own.
        let (_, profiles) = call("GET", "/api/v1/profiles".into(), json!(null)).await;
        let first = profiles["active_profile_id"].as_i64().unwrap();
        let (_, second) = call(
            "POST",
            "/api/v1/profiles".into(),
            json!({"name": "Zweites"}),
        )
        .await;
        let second = second["id"].as_i64().unwrap();
        call(
            "POST",
            format!("/api/v1/profiles/{second}/switch"),
            json!({}),
        )
        .await;
        for uri in [discover, person] {
            let (_, other) = call("GET", uri.into(), json!(null)).await;
            assert!(
                marks(&other).iter().all(|(qid, s, r, id)| (
                    qid.clone(),
                    s.clone(),
                    r.clone(),
                    id.clone()
                ) == none(qid)),
                "{other}"
            );
        }
        call("PUT", "/api/v1/titles/7/stars".into(), json!({"stars": 2})).await;
        let (_, own) = call("GET", discover.into(), json!(null)).await;
        assert_eq!(
            marks(&own)[0],
            ("Q1".to_owned(), json!(false), json!(2.0), json!(7))
        );

        call(
            "POST",
            format!("/api/v1/profiles/{first}/switch"),
            json!({}),
        )
        .await;
        let (_, back) = call("GET", discover.into(), json!(null)).await;
        assert_eq!(marks(&back)[0], seen);
    }

    /// Existing accounts and invitations that may wish films get the book rights and a book
    /// quota like their film quota (migration 0030).
    #[test]
    fn migration_grants_book_rights_like_film_rights() {
        let (_dir, s) = store();
        let old = json!({"rights": ["play", "request.movie", "request.auto.movie"],
            "quotas": [{"kind": "movie", "count": 3, "period_days": 7}]});
        let none = json!({"rights": ["play"]});
        for (name, set) in [("A", &old), ("B", &none)] {
            s.conn()
                .execute(
                    "INSERT INTO account (name, kind, password_hash, permissions, created_at)
                     VALUES (?1, 'guest', 'x', ?2, 0)",
                    params![name, set.to_string()],
                )
                .unwrap();
        }
        let sql = include_str!("../migrations/0030_book_wishes.sql");
        let updates = &sql[sql.find("UPDATE account").unwrap()..];
        s.conn().execute_batch(updates).unwrap();
        s.conn().execute_batch(updates).unwrap(); // idempotent
        let read = |name: &str| -> PermissionSet {
            let json: String = s
                .conn()
                .query_row(
                    "SELECT permissions FROM account WHERE name = ?1",
                    [name],
                    |r| r.get(0),
                )
                .unwrap();
            serde_json::from_str(&json).unwrap()
        };
        let a = read("A");
        assert!(a.has(Permission::RequestBook) && a.has(Permission::RequestAutoBook));
        assert_eq!(
            a.quotas,
            vec![
                Quota {
                    kind: RequestKind::Movie,
                    count: 3,
                    period_days: 7
                },
                Quota {
                    kind: RequestKind::Book,
                    count: 3,
                    period_days: 7
                },
            ]
        );
        let b = read("B");
        assert!(!b.has(Permission::RequestBook) && b.quotas.is_empty());
    }
}
