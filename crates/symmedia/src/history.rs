//! Shared history, stars and watchlist of a profile (M4 phase 1, R16).
//!
//! A title appears once in the history with every source it was seen on: the own library
//! (`local`) and, from phase 2, imported provider entries (ADR 0005). Titles outside the library
//! stay visible here, so the age limit of the profile is the only filter (R14).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::{Libraries, PermissionSet};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::library::{LibraryKind, library_scope};
use crate::metadata::Catalog;
use crate::ratings::age_scope;
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub const SOURCE_LOCAL: &str = "local";
/// Seen somewhere without a fetchable history (Disney+, cinema, a friend's TV), entered by hand.
pub const SOURCE_MANUAL: &str = "manual";
/// 2000-01-01: older timestamps are typing errors, not history.
const EARLIEST: i64 = 946_684_800;
const HISTORY_LIMIT_MAX: i64 = 500;

/// Another profile of this server that saw or rated a title (#1, D101).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct HouseholdView {
    pub profile: String,
    /// Latest view, here or watched together on another server.
    pub watched_at: Option<i64>,
    /// Stars from 0.5 to 5.
    pub rating: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct HistoryItem {
    pub title_id: i64,
    pub name: String,
    pub kind: String,
    pub year: Option<i64>,
    pub last_watched_at: i64,
    pub views: i64,
    pub sources: Vec<String>,
    /// Whole stars for apps that know no half (`rating` rounded).
    pub stars: Option<i64>,
    /// 0.5 to 5 in steps of a half.
    pub rating: Option<f64>,
    pub on_watchlist: bool,
    pub in_library: bool,
    /// Cover art as a relative URL, as in the catalog; absent without an image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    /// Books: the formats in the library (`ebook`, `audiobook`), so the apps can say "read" or
    /// "listened to".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
    /// Host display label when watched as a guest in a watch session (`together`, issue #79).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_label: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct WatchlistItem {
    pub title_id: i64,
    pub name: String,
    pub kind: String,
    pub year: Option<i64>,
    pub added_at: i64,
    /// Whole stars for apps that know no half (`rating` rounded).
    pub stars: Option<i64>,
    /// 0.5 to 5 in steps of a half.
    pub rating: Option<f64>,
    pub in_library: bool,
    /// Cover art as a relative URL, as in the catalog; absent without an image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
}

impl Store {
    /// A profile saw a local file to the end: one history entry per viewing. Back to a scene and
    /// on to the end again is the same one, so half the runtime has to pass before the next.
    pub fn record_local_view(
        &self,
        profile_id: i64,
        file_id: i64,
        at: i64,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR IGNORE INTO view_event (profile_id, title_id, episode_id, source, item_key, watched_at)
             SELECT ?1, f.title_id, f.episode_id, ?2, 'file:' || f.id, ?3
             FROM media_file f LEFT JOIN progress p ON p.file_id = f.id AND p.profile_id = ?1
             WHERE f.id = ?4 AND NOT EXISTS (SELECT 1 FROM view_event v
                WHERE v.profile_id = ?1 AND v.source = ?2 AND v.item_key = 'file:' || f.id
                  AND ABS(v.watched_at - ?3) < p.duration / 2)",
            params![profile_id, SOURCE_LOCAL, at, file_id],
        )?;
        Ok(())
    }

    /// A view entered by hand; one per title and moment.
    pub fn record_manual_view(
        &self,
        profile_id: i64,
        title_id: i64,
        watched_at: i64,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR IGNORE INTO view_event (profile_id, title_id, source, item_key, watched_at)
             VALUES (?1, ?2, ?3, 'title:' || ?2, ?4)",
            params![profile_id, title_id, SOURCE_MANUAL, watched_at],
        )?;
        Ok(())
    }

    pub fn has_manual_view(&self, profile_id: i64, title_id: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM view_event WHERE profile_id = ?1 AND title_id = ?2 AND source = ?3",
                params![profile_id, title_id, SOURCE_MANUAL],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// When the profile last saw the title and from which sources (`local`, `manual`, `together`,
    /// or a provider), for the title page (TestFlight feedback AO_exM8RmSwZXl3K7kuTlt0).
    pub fn last_view(
        &self,
        profile_id: i64,
        title_id: i64,
    ) -> Result<Option<(i64, Vec<String>)>, StoreError> {
        let row: (Option<i64>, Option<String>) = self.conn().query_row(
            "SELECT MAX(watched_at), GROUP_CONCAT(DISTINCT source) FROM view_event
             WHERE profile_id = ?1 AND title_id = ?2",
            params![profile_id, title_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let foreign_at: Option<i64> = self.conn().query_row(
            "SELECT MAX(watched_at) FROM foreign_view
             WHERE profile_id = ?1 AND title_id = ?2",
            params![profile_id, title_id],
            |row| row.get(0),
        )?;
        let latest = match (row.0, foreign_at) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        Ok(latest.map(|at| {
            let mut sources: Vec<String> = row
                .1
                .unwrap_or_default()
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if foreign_at.is_some() && !sources.iter().any(|s| s == "together") {
                sources.push("together".to_owned());
            }
            sources.sort();
            (at, sources)
        }))
    }

    /// Removes the hand-made views of a title; local and provider views stay.
    pub fn clear_manual_views(&self, profile_id: i64, title_id: i64) -> Result<usize, StoreError> {
        Ok(self.conn().execute(
            "DELETE FROM view_event WHERE profile_id = ?1 AND title_id = ?2 AND source = ?3",
            params![profile_id, title_id, SOURCE_MANUAL],
        )?)
    }

    /// Whether the profile may see the title at all: it exists, is within the age limit and is
    /// not one whose files all lie in libraries the account may not use.
    pub fn title_visible(&self, title_id: i64, rights: &PermissionSet) -> Result<bool, StoreError> {
        self.title_matches(title_id, rights, &not_elsewhere_sql(rights))
    }

    fn title_matches(
        &self,
        title_id: i64,
        rights: &PermissionSet,
        more: &str,
    ) -> Result<bool, StoreError> {
        let sql = format!(
            "SELECT 1 FROM title t WHERE t.id = ?1{}{more}",
            age_scope(rights.max_age, "t.id")
        );
        Ok(self
            .conn()
            .query_row(&sql, [title_id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn history(
        &self,
        profile_id: i64,
        rights: &PermissionSet,
        limit: i64,
    ) -> Result<Vec<HistoryItem>, StoreError> {
        let sql = format!(
            "SELECT t.id, t.name, t.kind, t.year, MAX(v.watched_at), COUNT(*),
                    GROUP_CONCAT(DISTINCT v.source), s.stars, w.title_id IS NOT NULL, {in_library},
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster'),
                    (SELECT GROUP_CONCAT(x, ',') FROM (SELECT DISTINCT json_extract(g.book, '$.format') AS x
                      FROM media_file g WHERE g.title_id = t.id AND g.book IS NOT NULL ORDER BY x))
             FROM view_event v
             JOIN title t ON t.id = v.title_id
             LEFT JOIN title_stars s ON s.profile_id = v.profile_id AND s.title_id = t.id
             LEFT JOIN watchlist w ON w.profile_id = v.profile_id AND w.title_id = t.id
             WHERE v.profile_id = ?1{age}
             GROUP BY t.id ORDER BY MAX(v.watched_at) DESC, t.id DESC LIMIT ?2",
            in_library = in_library_sql(rights),
            age = age_scope(rights.max_age, "t.id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(params![profile_id, limit], |row| {
            let rating: Option<f64> = row.get(7)?;
            let sources: String = row.get(6)?;
            let mut sources: Vec<String> = sources.split(',').map(str::to_owned).collect();
            sources.sort();
            Ok(HistoryItem {
                title_id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                year: row.get(3)?,
                last_watched_at: row.get(4)?,
                views: row.get(5)?,
                sources,
                stars: rating.map(whole_stars),
                rating,
                on_watchlist: row.get(8)?,
                in_library: row.get(9)?,
                poster: crate::artwork::art_url(
                    row.get(0)?,
                    crate::artwork::ArtKind::Poster,
                    row.get(10)?,
                ),
                formats: {
                    let formats: Option<String> = row.get(11)?;
                    formats
                        .map(|f| f.split(',').map(str::to_owned).collect())
                        .unwrap_or_default()
                },
                host_label: None,
            })
        })?;
        let mut items: Vec<HistoryItem> = rows.collect::<Result<_, _>>()?;

        // Merge guest visits from `foreign_view` as source `together` with host_label (issue #79).
        let fv_sql = format!(
            "SELECT t.id, t.name, t.kind, t.year, MAX(fv.watched_at), COUNT(*),
                    fv.host_label, s.stars, w.title_id IS NOT NULL, {in_library},
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster')
             FROM foreign_view fv
             JOIN title t ON t.id = fv.title_id
             LEFT JOIN title_stars s ON s.profile_id = fv.profile_id AND s.title_id = t.id
             LEFT JOIN watchlist w ON w.profile_id = fv.profile_id AND w.title_id = t.id
             WHERE fv.profile_id = ?1{age}
             GROUP BY t.id, fv.host_label",
            in_library = in_library_sql(rights),
            age = age_scope(rights.max_age, "t.id")
        );
        let mut fv_stmt = self.conn().prepare(&fv_sql)?;
        let fv_rows = fv_stmt.query_map([profile_id], |row| {
            let rating: Option<f64> = row.get(7)?;
            Ok(HistoryItem {
                title_id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                year: row.get(3)?,
                last_watched_at: row.get(4)?,
                views: row.get(5)?,
                sources: vec!["together".to_owned()],
                stars: rating.map(whole_stars),
                rating,
                on_watchlist: row.get(8)?,
                in_library: row.get(9)?,
                poster: crate::artwork::art_url(
                    row.get(0)?,
                    crate::artwork::ArtKind::Poster,
                    row.get(10)?,
                ),
                formats: Vec::new(),
                host_label: Some(row.get(6)?),
            })
        })?;
        for fv in fv_rows.collect::<Result<Vec<_>, _>>()? {
            if let Some(existing) = items.iter_mut().find(|i| i.title_id == fv.title_id) {
                if !existing.sources.iter().any(|s| s == "together") {
                    existing.sources.push("together".to_owned());
                    existing.sources.sort();
                }
                existing.views += fv.views;
                if fv.last_watched_at >= existing.last_watched_at {
                    existing.last_watched_at = fv.last_watched_at;
                    existing.host_label = fv.host_label;
                } else if existing.host_label.is_none() {
                    existing.host_label = fv.host_label;
                }
            } else {
                items.push(fv);
            }
        }
        items.sort_by(|a, b| {
            b.last_watched_at
                .cmp(&a.last_watched_at)
                .then_with(|| b.title_id.cmp(&a.title_id))
        });
        items.truncate(limit.max(0) as usize);
        Ok(items)
    }

    pub fn set_stars(&self, profile_id: i64, title_id: i64, stars: f64) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO title_stars (profile_id, title_id, stars, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (profile_id, title_id) DO UPDATE SET stars = excluded.stars, updated_at = excluded.updated_at",
            params![profile_id, title_id, stars, auth::now()],
        )?;
        Ok(())
    }

    pub fn clear_stars(&self, profile_id: i64, title_id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM title_stars WHERE profile_id = ?1 AND title_id = ?2",
            params![profile_id, title_id],
        )?;
        Ok(())
    }

    pub fn watchlist(
        &self,
        profile_id: i64,
        rights: &PermissionSet,
    ) -> Result<Vec<WatchlistItem>, StoreError> {
        let sql = format!(
            "SELECT t.id, t.name, t.kind, t.year, w.added_at, s.stars, {in_library},
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster')
             FROM watchlist w
             JOIN title t ON t.id = w.title_id
             LEFT JOIN title_stars s ON s.profile_id = w.profile_id AND s.title_id = t.id
             WHERE w.profile_id = ?1{age}{elsewhere}
             ORDER BY w.added_at DESC, t.id DESC",
            in_library = in_library_sql(rights),
            elsewhere = not_elsewhere_sql(rights),
            age = age_scope(rights.max_age, "t.id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([profile_id], |row| {
            let rating: Option<f64> = row.get(5)?;
            Ok(WatchlistItem {
                title_id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                year: row.get(3)?,
                added_at: row.get(4)?,
                stars: rating.map(whole_stars),
                rating,
                in_library: row.get(6)?,
                poster: crate::artwork::art_url(
                    row.get(0)?,
                    crate::artwork::ArtKind::Poster,
                    row.get(7)?,
                ),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn add_to_watchlist(&self, profile_id: i64, title_id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR IGNORE INTO watchlist (profile_id, title_id, added_at) VALUES (?1, ?2, ?3)",
            params![profile_id, title_id, auth::now()],
        )?;
        Ok(())
    }

    pub fn remove_from_watchlist(&self, profile_id: i64, title_id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM watchlist WHERE profile_id = ?1 AND title_id = ?2",
            params![profile_id, title_id],
        )?;
        Ok(())
    }

    /// What the other profiles of this server that share their views saw of a title and how
    /// they rated it, latest first (#1, D101). Only profiles of active owner and household
    /// accounts; the viewer's own profile is left out.
    pub fn household_views(
        &self,
        viewer_profile: i64,
        title_id: i64,
    ) -> Result<Vec<HouseholdView>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT p.name,
                    (SELECT MAX(watched_at) FROM view_event v WHERE v.profile_id = p.id AND v.title_id = ?2),
                    (SELECT MAX(watched_at) FROM foreign_view f WHERE f.profile_id = p.id AND f.title_id = ?2),
                    (SELECT stars FROM title_stars s WHERE s.profile_id = p.id AND s.title_id = ?2)
             FROM profile p JOIN account a ON a.id = p.account_id
             WHERE p.share_views = 1 AND p.id != ?1
               AND a.kind IN ('owner', 'household') AND a.status = 'active'",
        )?;
        let rows = stmt.query_map(params![viewer_profile, title_id], |r| {
            let local: Option<i64> = r.get(1)?;
            let foreign: Option<i64> = r.get(2)?;
            Ok(HouseholdView {
                profile: r.get(0)?,
                watched_at: local.max(foreign),
                rating: r.get(3)?,
            })
        })?;
        let mut views: Vec<HouseholdView> = rows.collect::<Result<_, _>>()?;
        views.retain(|v| v.watched_at.is_some() || v.rating.is_some());
        views.sort_by(|a, b| {
            b.watched_at
                .cmp(&a.watched_at)
                .then_with(|| a.profile.cmp(&b.profile))
        });
        Ok(views)
    }

    /// Stars and watchlist mark of one title for the title page.
    pub fn title_marks(
        &self,
        profile_id: i64,
        title_id: i64,
    ) -> Result<(Option<f64>, bool), StoreError> {
        let stars = self
            .conn()
            .query_row(
                "SELECT stars FROM title_stars WHERE profile_id = ?1 AND title_id = ?2",
                params![profile_id, title_id],
                |row| row.get(0),
            )
            .optional()?;
        let listed = self
            .conn()
            .query_row(
                "SELECT 1 FROM watchlist WHERE profile_id = ?1 AND title_id = ?2",
                params![profile_id, title_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        Ok((stars, listed))
    }
}

/// `in_library` column: a file of the title in one of the caller's libraries.
fn in_library_sql(rights: &PermissionSet) -> String {
    format!(
        "EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id{})",
        library_scope(&rights.libraries, "f.library_id")
    )
}

/// Leaves out titles that have files, but none in the caller's libraries: their names are not
/// for them. A title without files is only known from outside ("seen elsewhere").
fn not_elsewhere_sql(rights: &PermissionSet) -> String {
    if rights.libraries == Libraries::All {
        return String::new();
    }
    format!(
        " AND (NOT EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id) OR {})",
        in_library_sql(rights)
    )
}

/// A visible title of the request path, else 404 (hidden titles look like unknown ones).
pub(crate) fn visible_title(state: &AppState, caller: &Caller, key: &str) -> Result<i64, ApiError> {
    let id = api::parse_id(key)?;
    let visible = state
        .with_store(|s| s.title_visible(id, &caller.effective))?
        .map_err(ApiError::internal)?;
    if visible {
        Ok(id)
    } else {
        Err(ApiError::not_found())
    }
}

#[derive(Deserialize)]
pub(crate) struct HistoryQuery {
    limit: Option<i64>,
}

pub(crate) async fn get_history(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(100).clamp(1, HISTORY_LIMIT_MAX);
    let items = match caller.profile {
        Some(p) => state
            .with_store(|s| s.history(p, &caller.effective, limit))?
            .map_err(ApiError::internal)?,
        None => Vec::new(),
    };
    Ok(api::ok(json!({ "items": items })))
}

#[derive(Deserialize)]
pub(crate) struct Stars {
    /// Older apps send whole numbers, newer ones halves too.
    stars: f64,
}

/// A rating from 0.5 to 5 in steps of a half (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA).
pub fn valid_rating(rating: f64) -> bool {
    (0.5..=5.0).contains(&rating) && (rating * 2.0).fract() == 0.0
}

/// Whole stars for apps that decode an integer (build 27 and older): 3.5 becomes 4.
pub fn whole_stars(rating: f64) -> i64 {
    rating.round() as i64
}

pub(crate) async fn put_stars(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<Stars>,
) -> Result<StatusCode, ApiError> {
    if !valid_rating(body.stars) {
        return Err(ApiError::invalid("stars must be 0.5 to 5 in steps of 0.5"));
    }
    let profile = caller.need_profile()?;
    let title = visible_title(&state, &caller, &key)?;
    state
        .with_store(|s| s.set_stars(profile, title, body.stars))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete_stars(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let profile = caller.need_profile()?;
    let title = visible_title(&state, &caller, &key)?;
    state
        .with_store(|s| s.clear_stars(profile, title))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn get_watchlist(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let items = match caller.profile {
        Some(p) => state
            .with_store(|s| s.watchlist(p, &caller.effective))?
            .map_err(ApiError::internal)?,
        None => Vec::new(),
    };
    Ok(api::ok(json!({ "items": items })))
}

pub(crate) async fn put_watchlist(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let profile = caller.need_profile()?;
    let title = visible_title(&state, &caller, &key)?;
    state
        .with_store(|s| s.add_to_watchlist(profile, title))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete_watchlist(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let profile = caller.need_profile()?;
    let title = visible_title(&state, &caller, &key)?;
    state
        .with_store(|s| s.remove_from_watchlist(profile, title))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct ManualView {
    /// A title the server knows, or a film by `wikidata_id` / a series by `tvmaze_id`.
    title_id: Option<i64>,
    kind: Option<String>,
    wikidata_id: Option<String>,
    tvmaze_id: Option<i64>,
    watched_at: Option<i64>,
}

/// `POST /api/v1/history/manual`: "seen elsewhere" for services without a fetchable history.
/// Titles outside the library come from open metadata like a match (ADR 0006).
pub(crate) async fn post_manual(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<ManualView>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let profile = caller.need_profile()?;
    let now = auth::now();
    let at = body.watched_at.unwrap_or(now);
    if !(EARLIEST..=now + 60).contains(&at) {
        return Err(ApiError::invalid(
            "watched_at must lie between 2000 and now",
        ));
    }
    let title = match body.title_id {
        Some(id) => visible_title(&state, &caller, &id.to_string())?,
        None => {
            let kind = match body.kind.as_deref() {
                Some("movie") => LibraryKind::Movie,
                Some("series") => LibraryKind::Series,
                _ => return Err(ApiError::invalid("send title_id, or kind movie or series")),
            };
            let source =
                crate::catalog_api::source_id(kind, body.wikidata_id.as_deref(), body.tvmaze_id)?;
            let language = state
                .with_store(|s| s.language())?
                .map_err(ApiError::internal)?;
            let worker = state.clone();
            let id = tokio::task::spawn_blocking(move || -> Result<i64, ApiError> {
                let catalog = Catalog::new(worker.metadata(), &language);
                crate::catalog::import_title(&catalog, &worker, kind, &source)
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
                    })
            })
            .await
            .map_err(ApiError::internal)??;
            // A child profile cannot add what it may not see (R14). Whether another library has
            // the title is not told: the caller named it by its source.
            let allowed = state
                .with_store(|s| s.title_matches(id, &caller.effective, ""))?
                .map_err(ApiError::internal)?;
            if !allowed {
                return Err(ApiError::not_found());
            }
            id
        }
    };
    state
        .with_store(|s| s.record_manual_view(profile, title, at))?
        .map_err(ApiError::internal)?;
    Ok((StatusCode::CREATED, api::ok(json!({ "title_id": title }))))
}

pub(crate) async fn delete_manual(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let profile = caller.need_profile()?;
    let title = api::parse_id(&key)?;
    // What somebody entered they may take back, wherever the title lies by now.
    let own = state
        .with_store(|s| {
            s.conn().query_row(
                "SELECT EXISTS (SELECT 1 FROM view_event
                 WHERE profile_id = ?1 AND title_id = ?2 AND source = 'manual')",
                params![profile, title],
                |r| r.get::<_, bool>(0),
            )
        })?
        .map_err(ApiError::internal)?;
    if !own {
        visible_title(&state, &caller, &key)?;
    }
    state
        .with_store(|s| s.clear_manual_views(profile, title))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::server::testing::*;
    use crate::server::{AppState, router};

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(app, request(method, uri, Some(token), body)).await
    }

    /// Library with one movie (title 1, FSK 0, file 1) and one title outside the library
    /// (title 2, FSK 16); the owner's active profile is returned with the app.
    async fn fixture() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        AppState,
        Router,
        String,
        i64,
    ) {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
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
                ))?;
                let rating = |age: u8| crate::ratings::Rating {
                    system: "fsk".into(),
                    country: Some("DE".into()),
                    value: Some("x".into()),
                    label: None,
                    min_age: age,
                };
                s.replace_ratings(1, &[rating(0)])?;
                s.replace_ratings(2, &[rating(16)])?;
                Ok::<_, crate::store::StoreError>(())
            })
            .unwrap()
            .unwrap();
        let (_, me) = call(&app, "GET", "/api/v1/me", &owner, json!(null)).await;
        let profile = me["profile_id"]
            .as_i64()
            .expect("owner has an active profile");
        (dir, media, state, app, owner, profile)
    }

    fn views(state: &AppState, profile: i64) -> i64 {
        state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT COUNT(*) FROM view_event WHERE profile_id = ?1",
                    [profile],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .unwrap()
    }

    /// #1, D101: the title page lists what other accounts of the server saw and rated, only for
    /// profiles that share it, never guests; the own profile turns its sharing on itself.
    #[tokio::test]
    async fn household_views_on_the_title_page() {
        let (_d, _m, state, app, owner, profile) = fixture().await;
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO account (id, name, kind, password_hash, permissions, created_at)
                       SELECT 50, 'Alex', 'household', 'x', permissions, 0 FROM account WHERE kind = 'owner';
                     INSERT INTO account (id, name, kind, password_hash, permissions, created_at)
                       SELECT 51, 'Gast', 'guest', 'x', permissions, 0 FROM account WHERE kind = 'owner';
                     INSERT INTO profile (id, account_id, name) VALUES (60, 50, 'Alex'), (61, 51, 'Gast');
                     INSERT INTO view_event (profile_id, title_id, source, item_key, watched_at) VALUES
                       (60, 1, 'local', 'file:1', 1750000000), (61, 1, 'local', 'file:1', 1750000100);
                     INSERT INTO title_stars (profile_id, title_id, stars, updated_at) VALUES
                       (60, 1, 4.5, 0), (61, 1, 1.0, 0);",
                )
            })
            .unwrap()
            .unwrap();
        let (_, body) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert!(body.get("household").is_none(), "nobody shares yet");

        state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE profile SET share_views = 1 WHERE id IN (60, 61)",
                    [],
                )
            })
            .unwrap()
            .unwrap();
        let (_, body) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(
            body["household"],
            json!([{"profile": "Alex", "watched_at": 1_750_000_000, "rating": 4.5}]),
            "the guest's profile stays out"
        );

        let (status, _) = call(
            &app,
            "PATCH",
            "/api/v1/me",
            &owner,
            json!({"share_views": true}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, list) = call(&app, "GET", "/api/v1/profiles", &owner, json!(null)).await;
        let own = list["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == profile)
            .unwrap()
            .clone();
        assert_eq!(own["share_views"], true);
        let (_, body) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(
            body["household"].as_array().unwrap().len(),
            1,
            "the own profile is never listed"
        );
        let (_, html) = page(&app, "/titles/1", Some(&owner)).await;
        assert!(html.contains(r#"id="household""#) && html.contains("Alex"));
        let (_, html) = page(&app, "/account", Some(&owner)).await;
        assert!(html.contains(r#"name="share_views""#));
    }

    #[tokio::test]
    async fn manual_views_count_as_seen_and_can_be_removed() {
        let (_d, _m, _state, app, owner, _profile) = fixture().await;
        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/history/manual",
            &owner,
            json!({"title_id": 2, "watched_at": 1_700_000_000}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["title_id"], 2);
        let (_, history) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        assert_eq!(history["items"][0]["name"], "Memento");
        assert_eq!(history["items"][0]["sources"], json!(["manual"]));
        assert_eq!(history["items"][0]["in_library"], false);
        for bad in [
            json!({"title_id": 2, "watched_at": 100}),
            json!({"title_id": 2, "watched_at": 9_999_999_999i64}),
            json!({"kind": "music", "wikidata_id": "Q1"}),
            json!({"kind": "movie", "tvmaze_id": 5}),
        ] {
            let (status, _) =
                call(&app, "POST", "/api/v1/history/manual", &owner, bad.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        }
        let (status, _) = call(
            &app,
            "POST",
            "/api/v1/history/manual",
            &owner,
            json!({"title_id": 99}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(
            &app,
            "DELETE",
            "/api/v1/history/manual/2",
            &owner,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, history) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        assert_eq!(history["items"], json!([]));
    }

    #[tokio::test]
    async fn web_pages_show_history_watchlist_and_the_marks_on_the_title_page() {
        let (_d, _m, _state, app, owner, _profile) = fixture().await;
        let progress = json!({"file_id": 1, "position": 99.0, "duration": 100.0});
        call(&app, "PUT", "/api/v1/progress", &owner, progress).await;
        call(
            &app,
            "PUT",
            "/api/v1/titles/1/stars",
            &owner,
            json!({"stars": 4}),
        )
        .await;
        call(&app, "PUT", "/api/v1/watchlist/2", &owner, json!(null)).await;
        let unknown = json!({"provider": "netflix", "account_key": "a1", "entries": [
            {"title": "Gibt es nicht", "kind": "movie", "watched_at": 1_700_000_000}]});
        call(&app, "POST", "/api/v1/history/imports", &owner, unknown).await;

        let (status, html) = page(&app, "/history", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Urmel") && html.contains("4 ★"), "{html}");
        assert!(
            html.contains("class=\"notice\""),
            "open provider entries are pointed out: {html}"
        );
        assert!(
            !html.contains("Gibt es nicht"),
            "unmatched entries are no titles"
        );

        let (status, html) = page(&app, "/watchlist", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains("Memento") && html.contains("tone-warning"),
            "{html}"
        );
        assert!(
            html.contains("data-api=\"/api/v1/watchlist/2\" data-method=\"DELETE\"")
                && !html.contains("href=\"/titles/2\""),
            "outside the library: removable here, no dead link: {html}"
        );

        let (status, html) = page(&app, "/titles/1", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("id=\"mine\""), "{html}");
        assert!(
            html.contains("value=\"4\" data-type=\"int\" required checked"),
            "{html}"
        );
        assert!(
            html.contains("data-api=\"/api/v1/watchlist/1\" data-method=\"PUT\""),
            "{html}"
        );
        assert!(
            html.contains("data-api=\"/api/v1/history/manual\" data-method=\"POST\""),
            "{html}"
        );
    }

    #[tokio::test]
    async fn watched_transition_records_one_local_view() {
        let (_d, _m, state, app, owner, profile) = fixture().await;
        let progress = |pos: f64| json!({"file_id": 1, "position": pos, "duration": 100.0});
        let (status, _) = call(&app, "PUT", "/api/v1/progress", &owner, progress(40.0)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(views(&state, profile), 0, "half watched is no view");
        let (_, detail) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert!(detail.get("last_watched_at").is_none(), "{detail}");
        call(&app, "PUT", "/api/v1/progress", &owner, progress(97.0)).await;
        assert_eq!(views(&state, profile), 1);
        call(&app, "PUT", "/api/v1/progress", &owner, progress(99.0)).await;
        call(&app, "PUT", "/api/v1/progress", &owner, progress(10.0)).await;
        assert_eq!(views(&state, profile), 1, "staying watched adds nothing");
        call(&app, "PUT", "/api/v1/progress", &owner, progress(97.0)).await;
        assert_eq!(
            views(&state, profile),
            1,
            "back to a scene is the same viewing"
        );

        let (status, body) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        assert_eq!(status, StatusCode::OK);
        let item = &body["items"][0];
        assert_eq!(body["items"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(item["name"], "Urmel");
        assert_eq!(item["sources"], json!(["local"]));
        assert_eq!(
            (item["in_library"].as_bool(), item["views"].as_i64()),
            (Some(true), Some(1))
        );
        // The title page says when it was seen and where (TestFlight feedback
        // AO_exM8RmSwZXl3K7kuTlt0); a hand-made view joins the sources.
        let (_, detail) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(
            detail["last_watched_at"], item["last_watched_at"],
            "{detail}"
        );
        assert_eq!(detail["watched_sources"], json!(["local"]));
        call(
            &app,
            "POST",
            "/api/v1/history/manual",
            &owner,
            json!({"title_id": 1, "watched_at": 1_700_000_000}),
        )
        .await;
        let (_, detail) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(detail["watched_sources"], json!(["local", "manual"]));
        assert_eq!(
            detail["last_watched_at"], item["last_watched_at"],
            "the latest view counts"
        );

        // Seen again another day: one more view.
        state
            .with_store(|s| {
                s.conn()
                    .execute("UPDATE view_event SET watched_at = watched_at - 86400", [])
            })
            .unwrap()
            .unwrap();
        call(&app, "PUT", "/api/v1/progress", &owner, progress(30.0)).await;
        call(&app, "PUT", "/api/v1/progress", &owner, progress(98.0)).await;
        let (_, body) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        assert_eq!(
            body["items"][0]["views"], 3,
            "two here, one by hand: {body}"
        );

        // Taken out of "Continue", seen again another day by a device that only sends the end.
        state
            .with_store(|s| {
                s.conn()
                    .execute("UPDATE view_event SET watched_at = watched_at - 86400", [])
            })
            .unwrap()
            .unwrap();
        call(&app, "DELETE", "/api/v1/continue/1", &owner, json!(null)).await;
        call(&app, "PUT", "/api/v1/progress", &owner, progress(98.0)).await;
        call(&app, "PUT", "/api/v1/progress", &owner, progress(99.0)).await;
        let (_, body) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        assert_eq!(body["items"][0]["views"], 4, "{body}");
    }

    /// Without a length a place does not say that the film is over. Once somebody sends it, this is
    /// the end reached now.
    #[tokio::test]
    async fn an_end_counts_once_the_length_is_known() {
        let (_d, _m, state, app, owner, profile) = fixture().await;
        for body in [
            json!({"file_id": 1, "position": 97.0}),
            json!({"file_id": 1, "position": 97.0, "duration": 100.0}),
        ] {
            assert_eq!(views(&state, profile), 0);
            let (status, _) = call(&app, "PUT", "/api/v1/progress", &owner, body).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        assert_eq!(views(&state, profile), 1);
    }

    #[tokio::test]
    async fn stars_and_watchlist_follow_the_profile_and_its_age_limit() {
        let (_d, _m, state, app, owner, profile) = fixture().await;
        for bad in [json!(0), json!(6), json!(0.25), json!(3.7), json!(5.5)] {
            let (status, _) = call(
                &app,
                "PUT",
                "/api/v1/titles/1/stars",
                &owner,
                json!({"stars": bad}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "stars {bad}");
        }
        // Half stars (TestFlight feedback AGhj9WxFsw0i-28WPFZnaWA): the exact rating, whole
        // stars rounded for apps that decode an integer, and the step for newer apps.
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/titles/1/stars",
            &owner,
            json!({"stars": 3.5}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, detail) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(
            (
                detail["rating"].as_f64(),
                detail["stars"].as_i64(),
                detail["star_step"].as_f64()
            ),
            (Some(3.5), Some(4), Some(0.5)),
            "{detail}"
        );
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/titles/1/stars",
            &owner,
            json!({"stars": 0.5}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "half a star is the least");
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/titles/1/stars",
            &owner,
            json!({"stars": 4}),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = call(
            &app,
            "PUT",
            "/api/v1/titles/99/stars",
            &owner,
            json!({"stars": 4}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // A title outside the library can be listed (seen at a provider, wanted later).
        for _ in 0..2 {
            let (status, _) = call(&app, "PUT", "/api/v1/watchlist/2", &owner, json!(null)).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        call(&app, "PUT", "/api/v1/watchlist/1", &owner, json!(null)).await;
        let (_, list) = call(&app, "GET", "/api/v1/watchlist", &owner, json!(null)).await;
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{list}");
        let urmel = items.iter().find(|i| i["title_id"] == 1).unwrap();
        let memento = items.iter().find(|i| i["title_id"] == 2).unwrap();
        assert_eq!(
            (
                urmel["stars"].as_i64(),
                urmel["rating"].as_f64(),
                urmel["in_library"].as_bool()
            ),
            (Some(4), Some(4.0), Some(true))
        );
        assert_eq!(memento["in_library"], false);

        let (_, detail) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(
            (detail["stars"].as_i64(), detail["on_watchlist"].as_bool()),
            (Some(4), Some(true)),
            "{detail}"
        );
        call(
            &app,
            "DELETE",
            "/api/v1/titles/1/stars",
            &owner,
            json!(null),
        )
        .await;
        call(&app, "DELETE", "/api/v1/watchlist/1", &owner, json!(null)).await;
        let (_, detail) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(
            (detail["stars"].clone(), detail["on_watchlist"].as_bool()),
            (Value::Null, Some(false))
        );

        // A kids profile up to 6 neither sees Memento nor may mark it.
        let (_, kid) = call(
            &app,
            "POST",
            "/api/v1/profiles",
            &owner,
            json!({"name": "Lio", "is_child": true, "max_age": 6}),
        )
        .await;
        let kid_id = kid["id"].as_i64().unwrap();
        state
            .with_store(|s| s.record_local_view(kid_id, 1, crate::auth::now()))
            .unwrap()
            .unwrap();
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO view_event (profile_id, title_id, source, item_key, watched_at)
                     VALUES (?1, 2, 'local', 'x', 1)",
                    [kid_id],
                )
            })
            .unwrap()
            .unwrap();
        call(
            &app,
            "POST",
            &format!("/api/v1/profiles/{kid_id}/switch"),
            &owner,
            json!({}),
        )
        .await;
        let (_, history) = call(&app, "GET", "/api/v1/history", &owner, json!(null)).await;
        let names: Vec<&str> = history["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["Urmel"]);
        let (status, _) = call(&app, "PUT", "/api/v1/watchlist/2", &owner, json!(null)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, list) = call(&app, "GET", "/api/v1/watchlist", &owner, json!(null)).await;
        assert!(
            list["items"].as_array().unwrap().is_empty(),
            "lists are per profile"
        );
        assert_ne!(kid_id, profile);
    }

    #[tokio::test]
    async fn a_paired_device_uses_history_stars_and_watchlist() {
        let (_d, _m, _state, app, _owner, _profile) = fixture().await;
        let body = json!({"device_name": "iPhone", "platform": "ios", "name": "Daniel", "password": "geheim123"});
        let (status, paired) = send(&app, request("POST", "/api/v1/auth/pair", None, body)).await;
        assert_eq!(status, StatusCode::CREATED, "{paired}");
        let device = paired["token"].as_str().unwrap();
        for (method, uri, body, expected) in [
            (
                "PUT",
                "/api/v1/titles/1/stars",
                json!({"stars": 5}),
                StatusCode::NO_CONTENT,
            ),
            (
                "DELETE",
                "/api/v1/titles/1/stars",
                json!(null),
                StatusCode::NO_CONTENT,
            ),
            (
                "PUT",
                "/api/v1/watchlist/1",
                json!(null),
                StatusCode::NO_CONTENT,
            ),
            (
                "DELETE",
                "/api/v1/watchlist/1",
                json!(null),
                StatusCode::NO_CONTENT,
            ),
            ("GET", "/api/v1/watchlist", json!(null), StatusCode::OK),
            ("GET", "/api/v1/history", json!(null), StatusCode::OK),
        ] {
            let (status, answer) = call(&app, method, uri, device, body).await;
            assert_eq!(status, expected, "{method} {uri}: {answer}");
        }
    }

    #[tokio::test]
    async fn last_view_and_title_page_include_foreign_views() {
        let (_d, _m, state, app, owner, profile) = fixture().await;
        let ts = 1_750_000_000;
        state
            .with_store(|s| {
                s.upsert_foreign_view(
                    profile,
                    1,
                    None,
                    Some(1),
                    Some(100),
                    "srv-friend",
                    "Friend Server",
                    90.0,
                    Some(100.0),
                    ts,
                )
            })
            .unwrap()
            .unwrap();

        let (st, title) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(st, StatusCode::OK, "{title}");
        assert_eq!(title["last_watched_at"], ts);
        assert_eq!(title["watched_sources"], json!(["together"]));

        // Also when a local view exists alongside a foreign view, both sources and the latest timestamp show.
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO view_event (profile_id, title_id, source, item_key, watched_at)
                     VALUES (?1, 1, 'local', 'f1', ?2)",
                    rusqlite::params![profile, ts - 100],
                )
            })
            .unwrap()
            .unwrap();
        let (st, title) = call(&app, "GET", "/api/v1/titles/1", &owner, json!(null)).await;
        assert_eq!(st, StatusCode::OK, "{title}");
        assert_eq!(title["last_watched_at"], ts);
        assert_eq!(title["watched_sources"], json!(["local", "together"]));
    }
}
