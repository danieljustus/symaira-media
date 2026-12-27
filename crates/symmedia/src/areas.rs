//! Per-media area page (D95, issue #76): one response per media kind (`movies`, `series`,
//! `books`) with genre counts, filtered titles, deterministic "for you" picks from the active
//! profile's history/watchlist and "popular" picks from the server's own signals. `books` holds
//! e-books and audiobooks as formats of one work (D64, D107) and narrows with `format`;
//! `audiobooks` stays for apps before D107. No outbound calls (Wikidata, TVmaze, TMDB) ever run
//! here.

use std::collections::{HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::PermissionSet;

use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::auth;
use crate::catalog::{SUMMARY_COLUMNS_NO_ARTWORK, TitleSummary, summary_from_row};
use crate::library::library_scope;
use crate::playback::seen_title;
use crate::profiles::Profile;
use crate::ratings::age_scope;
use crate::server::AppState;
use crate::store::{Store, StoreError};
use crate::tonight::Reason;

/// Maximum age for the "kids" audience filter (D95).
pub const KIDS_MAX_AGE: u8 = 6;
/// Maximum titles returned in one area response; larger libraries set `truncated = true`.
pub const TITLE_LIMIT: usize = 2000;
/// Maximum genres in the filter bar, most frequent first.
pub const GENRE_LIMIT: usize = 40;
/// Maximum items in each suggestion shelf (`for_you`, `popular`).
pub const SUGGESTION_LIMIT: usize = 12;
/// Window for "popular" and "new" signals (30 days).
const SIGNAL_WINDOW_SECS: i64 = 30 * 24 * 3600;
/// Maximum length of a genre query parameter (characters).
const MAX_GENRE_LEN: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Movies,
    Series,
    /// Every book work, whatever formats it has (D107).
    Books,
    /// Book works with an e-book file (`books?format=ebook`).
    Ebooks,
    /// Book works with an audiobook file (`books?format=audiobook`, or the path key of apps
    /// before D107).
    Audiobooks,
}

impl Area {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "movies" => Some(Self::Movies),
            "series" => Some(Self::Series),
            "books" => Some(Self::Books),
            "audiobooks" => Some(Self::Audiobooks),
            _ => None,
        }
    }

    /// Narrows the books area to one format; other areas take no format.
    pub fn with_format(self, format: Option<&str>) -> Option<Self> {
        match (self, format) {
            (area, None) => Some(area),
            (Self::Books, Some("ebook")) => Some(Self::Ebooks),
            (Self::Books | Self::Audiobooks, Some("audiobook")) => Some(Self::Audiobooks),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Series => "series",
            Self::Books | Self::Ebooks => "books",
            Self::Audiobooks => "audiobooks",
        }
    }

    pub const fn kind(self) -> &'static str {
        match self {
            Self::Movies => "movie",
            Self::Series => "series",
            Self::Books | Self::Ebooks | Self::Audiobooks => "book",
        }
    }

    pub const fn format(self) -> Option<&'static str> {
        match self {
            Self::Movies | Self::Series | Self::Books => None,
            Self::Ebooks => Some("ebook"),
            Self::Audiobooks => Some("audiobook"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    Kids,
    Family,
}

impl Audience {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "kids" => Some(Self::Kids),
            "family" => Some(Self::Family),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GenreCount {
    pub name: String,
    pub count: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Suggestion {
    pub title_id: i64,
    pub name: String,
    pub kind: String,
    pub year: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster_aspect: Option<f64>,
    pub reason: Reason,
}

impl Suggestion {
    /// The agent contract carries no images (ADR 0006).
    pub fn for_agent(&mut self) {
        self.poster = None;
        self.poster_aspect = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AudienceInfo {
    pub kids_max_age: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family_max_age: Option<u8>,
}

/// Tightens `caller_limit` with an optional `audience_limit`; never loosens an account/profile cap.
fn effective_age(caller_limit: Option<u8>, audience_limit: Option<u8>) -> Option<u8> {
    match (caller_limit, audience_limit) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Capitalizes the first Unicode scalar of a Wikidata genre label, leaving the rest unchanged.
pub(crate) fn capitalize_first(input: &str) -> String {
    let trimmed = input.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn area_sql_filter(area: Area, rights: &PermissionSet) -> String {
    let kind = area.kind();
    let lib = library_scope(&rights.libraries, "gf.library_id");
    match area.format() {
        Some(fmt) => format!(
            " AND t.kind = '{kind}' AND EXISTS (SELECT 1 FROM media_file gf \
             WHERE gf.title_id = t.id AND json_extract(gf.book, '$.format') = '{fmt}'{lib})"
        ),
        None => format!(" AND t.kind = '{kind}'"),
    }
}

/// Prefer a mixed-case genre label over an all-caps duplicate (e.g. `"Komödie"` over `"KOMÖDIE"`).
fn is_all_caps(s: &str) -> bool {
    let mut has_alpha = false;
    for ch in s.chars() {
        if ch.is_alphabetic() {
            has_alpha = true;
            if ch.is_lowercase() {
                return false;
            }
        }
    }
    has_alpha
}

fn validate_genre(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.chars().count() > MAX_GENRE_LEN || raw.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "genre must be at most 40 printable characters",
        ));
    }
    Ok(Some(raw.to_owned()))
}

fn validate_audience(raw: Option<&str>) -> Result<Option<Audience>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(v) => Audience::parse(v)
            .map(Some)
            .ok_or_else(|| ApiError::invalid("audience must be kids or family")),
    }
}

impl Store {
    /// Unicode-aware, trimmed genre filter clause (`AND t.id IN (...)` or `AND 0`), because
    /// SQLite's built-in `LOWER()` and `COLLATE NOCASE` fold ASCII only.
    fn genre_clause(&self, genre: Option<&str>) -> Result<String, StoreError> {
        let Some(wanted) = genre.map(|g| g.trim().to_lowercase()) else {
            return Ok(String::new());
        };
        let mut stmt = self.conn().prepare(
            "SELECT title_id, json_extract(facts, '$.genres')
             FROM title_facts
             WHERE facts IS NOT NULL AND json_type(facts, '$.genres') = 'array'",
        )?;
        let mut ids: Vec<String> = Vec::new();
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (title_id, genres_json) = row?;
            let genres: Vec<String> = serde_json::from_str(&genres_json).unwrap_or_default();
            if genres.iter().any(|g| g.trim().to_lowercase() == wanted) {
                ids.push(title_id.to_string());
            }
        }
        if ids.is_empty() {
            Ok(" AND 0".to_owned())
        } else {
            Ok(format!(" AND t.id IN ({})", ids.join(", ")))
        }
    }

    /// Visible titles of one media area, filtered by optional genre and audience age cap.
    /// Returns `(titles, truncated)` where `truncated` is true when more than `TITLE_LIMIT` exist.
    pub fn area_titles(
        &self,
        rights: &PermissionSet,
        area: Area,
        genre: Option<&str>,
        audience_age: Option<u8>,
    ) -> Result<(Vec<TitleSummary>, bool), StoreError> {
        let genre_sql = self.genre_clause(genre)?;
        self.area_titles_with_clause(rights, area, &genre_sql, audience_age)
    }

    fn area_titles_with_clause(
        &self,
        rights: &PermissionSet,
        area: Area,
        genre_sql: &str,
        audience_age: Option<u8>,
    ) -> Result<(Vec<TitleSummary>, bool), StoreError> {
        let age = effective_age(rights.max_age, audience_age);
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS_NO_ARTWORK}
             FROM title t JOIN media_file f ON f.title_id = t.id
             WHERE 1{}{}{}{}
             GROUP BY t.id ORDER BY t.created_at DESC, t.name COLLATE NOCASE, t.id LIMIT {}",
            library_scope(&rights.libraries, "f.library_id"),
            age_scope(age, "t.id"),
            area_sql_filter(area, rights),
            genre_sql,
            TITLE_LIMIT + 1
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], summary_from_row)?;
        let mut titles: Vec<TitleSummary> = rows.collect::<Result<_, _>>()?;
        let truncated = titles.len() > TITLE_LIMIT;
        if truncated {
            titles.truncate(TITLE_LIMIT);
        }
        if !titles.is_empty() {
            self.attach_artwork(&mut titles)?;
            let mut scores = self.title_scores()?;
            for title in &mut titles {
                title.scores = scores.remove(&title.id).unwrap_or_default();
            }
        }
        Ok((titles, truncated))
    }

    /// Genres present among the visible titles of `area` (respecting `audience_age`),
    /// sorted by count descending then alphabetically, capped at `GENRE_LIMIT`.
    pub fn area_genres(
        &self,
        rights: &PermissionSet,
        area: Area,
        audience_age: Option<u8>,
    ) -> Result<Vec<GenreCount>, StoreError> {
        let age = effective_age(rights.max_age, audience_age);
        let sql = format!(
            "SELECT t.id, json_extract(tf.facts, '$.genres')
             FROM title t
             JOIN title_facts tf ON tf.title_id = t.id
             WHERE tf.facts IS NOT NULL
               AND json_type(tf.facts, '$.genres') = 'array'
               AND EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id{libraries})
               {age}{area_filter}
             ORDER BY t.id",
            libraries = library_scope(&rights.libraries, "f.library_id"),
            age = age_scope(age, "t.id"),
            area_filter = area_sql_filter(area, rights),
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut counts: HashMap<String, (String, i64)> = HashMap::new();
        for row in rows {
            let (_title_id, genres_json) = row?;
            let genres: Vec<String> = serde_json::from_str(&genres_json).unwrap_or_default();
            let mut seen_for_title = HashSet::new();
            for raw in genres {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let key = trimmed.to_lowercase();
                if !seen_for_title.insert(key.clone()) {
                    continue;
                }
                let label = capitalize_first(trimmed);
                counts
                    .entry(key)
                    .and_modify(|(existing, cnt)| {
                        *cnt += 1;
                        if is_all_caps(existing) && !is_all_caps(&label) {
                            *existing = label.clone();
                        }
                    })
                    .or_insert((label, 1));
            }
        }
        let mut list: Vec<(String, GenreCount)> = counts
            .into_iter()
            .map(|(key, (name, count))| (key, GenreCount { name, count }))
            .collect();
        list.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
        list.truncate(GENRE_LIMIT);
        Ok(list.into_iter().map(|(_, g)| g).collect())
    }

    #[allow(clippy::too_many_arguments)]
    fn area_suggestions_with_clause(
        &self,
        rights: &PermissionSet,
        active_profile: Option<i64>,
        account_profiles: &[Profile],
        area: Area,
        genre_sql: &str,
        audience_age: Option<u8>,
    ) -> Result<(Vec<Suggestion>, Vec<Suggestion>), StoreError> {
        let age = effective_age(rights.max_age, audience_age);
        let now = auth::now();
        let cutoff = now - SIGNAL_WINDOW_SECS;

        let for_you = match active_profile {
            Some(pid) => self.area_for_you(rights, pid, area, genre_sql, age)?,
            None => Vec::new(),
        };
        let popular = self.area_popular(
            rights,
            active_profile,
            account_profiles,
            area,
            genre_sql,
            age,
            cutoff,
        )?;
        Ok((for_you, popular))
    }

    /// Fills `poster` and `poster_aspect` on a small shelf (at most `SUGGESTION_LIMIT` items)
    /// in one indexed `IN (...)` query instead of running correlated subqueries over every title.
    fn attach_suggestion_posters(&self, items: &mut [Suggestion]) -> Result<(), StoreError> {
        if items.is_empty() {
            return Ok(());
        }
        let ids = items
            .iter()
            .map(|s| s.title_id.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT title_id, version, aspect FROM artwork WHERE kind = 'poster' AND title_id IN ({ids})"
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let mut by_id: HashMap<i64, (Option<String>, Option<f64>)> =
            HashMap::with_capacity(items.len());
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<f64>>(2)?,
            ))
        })?;
        for row in rows {
            let (tid, ver, aspect) = row?;
            by_id.insert(tid, (ver, aspect));
        }
        for item in items {
            if let Some((ver, aspect)) = by_id.get(&item.title_id) {
                item.poster = crate::artwork::art_url(
                    item.title_id,
                    crate::artwork::ArtKind::Poster,
                    ver.clone(),
                );
                item.poster_aspect = *aspect;
            }
        }
        Ok(())
    }

    /// Genres of what the profiles (a comma list of ids) watched, keep on the watchlist or rated,
    /// by lower-case name, with the name to show and the number of titles. What one of them rated
    /// below three stars says nothing for its genres.
    pub(crate) fn genre_affinity(
        &self,
        profiles: &str,
    ) -> Result<HashMap<String, (String, i64)>, StoreError> {
        let mut affinity: HashMap<String, (String, i64)> = HashMap::new();
        let mut stmt = self.conn().prepare(&format!(
            "SELECT g.value, COUNT(DISTINCT t.id) AS cnt
             FROM title t
             JOIN title_facts tf ON tf.title_id = t.id,
                  json_each(json_extract(tf.facts, '$.genres')) g
             WHERE tf.facts IS NOT NULL
               AND json_type(tf.facts, '$.genres') = 'array'
               AND typeof(g.value) = 'text'
               AND TRIM(g.value) <> ''
               AND (
                   EXISTS (SELECT 1 FROM view_event v
                           WHERE v.title_id = t.id AND v.profile_id IN ({profiles}) AND v.match_state = 'matched')
                   OR {}
                   OR EXISTS (SELECT 1 FROM watchlist w
                              WHERE w.title_id = t.id AND w.profile_id IN ({profiles}))
                   OR EXISTS (SELECT 1 FROM title_stars s
                              WHERE s.title_id = t.id AND s.profile_id IN ({profiles}))
               )
               AND NOT EXISTS (SELECT 1 FROM title_stars s
                               WHERE s.title_id = t.id AND s.profile_id IN ({profiles}) AND s.stars < 3)
             GROUP BY LOWER(TRIM(g.value))",
            seen_title(profiles)
        ))?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (raw, count) = row?;
            let key = raw.trim().to_lowercase();
            let label = capitalize_first(&raw);
            affinity
                .entry(key)
                .and_modify(|(existing, total)| {
                    *total += count;
                    if is_all_caps(existing) && !is_all_caps(&label) {
                        *existing = label.clone();
                    }
                })
                .or_insert((label, count));
        }
        Ok(affinity)
    }

    fn area_for_you(
        &self,
        rights: &PermissionSet,
        profile_id: i64,
        area: Area,
        genre_sql: &str,
        age: Option<u8>,
    ) -> Result<Vec<Suggestion>, StoreError> {
        let affinity = self.genre_affinity(&profile_id.to_string())?;
        if affinity.is_empty() {
            return Ok(Vec::new());
        }

        // Unseen visible titles in this area that carry facts with genres.
        let sql = format!(
            "SELECT t.id, t.name, t.kind, t.year, t.created_at,
                    json_extract(tf.facts, '$.genres')
             FROM title t
             JOIN title_facts tf ON tf.title_id = t.id
             WHERE tf.facts IS NOT NULL
               AND json_type(tf.facts, '$.genres') = 'array'
               AND EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id{libraries})
               AND NOT EXISTS (SELECT 1 FROM view_event v
                               WHERE v.title_id = t.id AND v.profile_id = {profile_id} AND v.match_state = 'matched')
               AND NOT {seen}
               {age}{area_filter}{genre_sql}",
            seen = seen_title(&profile_id.to_string()),
            libraries = library_scope(&rights.libraries, "f.library_id"),
            age = age_scope(age, "t.id"),
            area_filter = area_sql_filter(area, rights),
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;

        let mut scored: Vec<(i64, i64, Suggestion)> = Vec::new();
        for row in rows {
            let (title_id, name, kind, year, created_at, genres_json) = row?;
            let genres: Vec<String> = serde_json::from_str(&genres_json).unwrap_or_default();
            let mut seen_keys = HashSet::new();
            let mut total: i64 = 0;
            let mut best: Option<(i64, String)> = None;
            for g in genres {
                let key = g.trim().to_lowercase();
                if !seen_keys.insert(key.clone()) {
                    continue;
                }
                if let Some((label, count)) = affinity.get(&key) {
                    total += *count;
                    let replace = match &best {
                        None => true,
                        Some((bc, bl)) => (*count, bl.as_str()) > (*bc, label.as_str()),
                    };
                    if replace {
                        best = Some((*count, label.clone()));
                    }
                }
            }
            if let Some((best_count, best_genre)) = best {
                scored.push((
                    total,
                    created_at,
                    Suggestion {
                        title_id,
                        name,
                        kind,
                        year,
                        poster: None,
                        poster_aspect: None,
                        reason: Reason {
                            code: "history",
                            profiles: Vec::new(),
                            value: Some(best_count as f64),
                            genre: Some(best_genre),
                        },
                    },
                ));
            }
        }
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.title_id.cmp(&b.2.title_id))
        });
        scored.truncate(SUGGESTION_LIMIT);
        let mut out: Vec<Suggestion> = scored.into_iter().map(|(_, _, s)| s).collect();
        self.attach_suggestion_posters(&mut out)?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn area_popular(
        &self,
        rights: &PermissionSet,
        active_profile: Option<i64>,
        account_profiles: &[Profile],
        area: Area,
        genre_sql: &str,
        age: Option<u8>,
        cutoff: i64,
    ) -> Result<Vec<Suggestion>, StoreError> {
        let views_cte = if account_profiles.is_empty() {
            "SELECT NULL AS title_id, 0 AS cnt WHERE 0".to_owned()
        } else {
            let list = account_profiles
                .iter()
                .map(|p| p.id.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "SELECT title_id, COUNT(*) AS cnt FROM view_event \
                 WHERE profile_id IN ({list}) AND match_state = 'matched' AND watched_at >= {cutoff} \
                 GROUP BY title_id"
            )
        };
        let wishes_cte = format!(
            "SELECT title_id, COUNT(*) AS cnt FROM wanted \
             WHERE title_id IS NOT NULL AND state <> 'cancelled' AND quality_rule = 0 \
             AND created_at >= {cutoff} \
             GROUP BY title_id"
        );
        let unseen_clause = match active_profile {
            Some(pid) => format!(
                " AND NOT EXISTS (SELECT 1 FROM view_event v \
                                  WHERE v.title_id = t.id AND v.profile_id = {pid} AND v.match_state = 'matched') \
                  AND NOT {}",
                seen_title(&pid.to_string())
            ),
            None => String::new(),
        };
        let sql = format!(
            "WITH views AS ({views_cte}),
                  wishes AS ({wishes_cte})
             SELECT t.id, t.name, t.kind, t.year,
                    COALESCE(v.cnt, 0) AS views_30d,
                    COALESCE(w.cnt, 0) AS wishes_30d
             FROM title t
             LEFT JOIN views v ON v.title_id = t.id
             LEFT JOIN wishes w ON w.title_id = t.id
             WHERE EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id{libraries})
               {unseen_clause}{age}{area_filter}{genre_sql}
               AND (COALESCE(v.cnt, 0) + COALESCE(w.cnt, 0) + CASE WHEN t.created_at >= {cutoff} THEN 1 ELSE 0 END) > 0
             ORDER BY (COALESCE(v.cnt, 0) + COALESCE(w.cnt, 0) + CASE WHEN t.created_at >= {cutoff} THEN 1 ELSE 0 END) DESC,
                      (COALESCE(v.cnt, 0) + COALESCE(w.cnt, 0)) DESC, t.created_at DESC, t.id ASC
             LIMIT {SUGGESTION_LIMIT}",
            libraries = library_scope(&rights.libraries, "f.library_id"),
            age = age_scope(age, "t.id"),
            area_filter = area_sql_filter(area, rights),
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            let title_id: i64 = row.get(0)?;
            let views: i64 = row.get(4)?;
            let wishes: i64 = row.get(5)?;
            let activity = views + wishes;
            let reason = if activity > 0 {
                Reason {
                    code: "popular",
                    profiles: Vec::new(),
                    value: Some(activity as f64),
                    genre: None,
                }
            } else {
                Reason {
                    code: "new",
                    profiles: Vec::new(),
                    value: None,
                    genre: None,
                }
            };
            Ok(Suggestion {
                title_id,
                name: row.get(1)?,
                kind: row.get(2)?,
                year: row.get(3)?,
                poster: None,
                poster_aspect: None,
                reason,
            })
        })?;
        let mut out: Vec<Suggestion> = rows.collect::<Result<_, _>>()?;
        self.attach_suggestion_posters(&mut out)?;
        Ok(out)
    }
}

#[derive(Deserialize)]
pub(crate) struct AreaQuery {
    genre: Option<String>,
    audience: Option<String>,
    format: Option<String>,
}

pub(crate) async fn get_area(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    Query(query): Query<AreaQuery>,
) -> Result<Json<Value>, ApiError> {
    let area = Area::parse(&key)
        .ok_or_else(|| ApiError::invalid("area must be movies, series, books or audiobooks"))?;
    let format = query
        .format
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty());
    let scope = area.with_format(format).ok_or_else(|| {
        ApiError::invalid("format must be ebook or audiobook and only applies to books")
    })?;
    let genre = validate_genre(query.genre.as_deref())?;
    let audience = validate_audience(query.audience.as_deref())?;

    let (audience_info, genres, mut titles, truncated, mut for_you, mut popular) = state
        .with_store(|s| -> Result<_, ApiError> {
            let profiles = s
                .list_profiles(caller.account.id)
                .map_err(ApiError::internal)?;
            let family_max_age = profiles.iter().filter_map(|p| p.max_age).min();
            let audience_age = match audience {
                None => None,
                Some(Audience::Kids) => Some(KIDS_MAX_AGE),
                Some(Audience::Family) => family_max_age,
            };
            let genres = s
                .area_genres(&caller.effective, scope, audience_age)
                .map_err(ApiError::internal)?;
            let genre_sql = s
                .genre_clause(genre.as_deref())
                .map_err(ApiError::internal)?;
            let (titles, truncated) = s
                .area_titles_with_clause(&caller.effective, scope, &genre_sql, audience_age)
                .map_err(ApiError::internal)?;
            let (for_you, popular) = s
                .area_suggestions_with_clause(
                    &caller.effective,
                    caller.profile,
                    &profiles,
                    scope,
                    &genre_sql,
                    audience_age,
                )
                .map_err(ApiError::internal)?;
            let audience_info = AudienceInfo {
                kids_max_age: KIDS_MAX_AGE,
                family_max_age,
            };
            Ok((audience_info, genres, titles, truncated, for_you, popular))
        })??;

    if caller.agent_key.is_some() {
        titles.iter_mut().for_each(TitleSummary::for_agent);
        for_you.iter_mut().for_each(Suggestion::for_agent);
        popular.iter_mut().for_each(Suggestion::for_agent);
    }

    Ok(api::ok(json!({
        "area": area.as_str(),
        "audience": audience_info,
        "genres": genres,
        "titles": titles,
        "for_you": for_you,
        "popular": popular,
        "truncated": truncated,
    })))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use symmedia_domain::permissions::{Libraries, Template};

    use super::*;
    use crate::server::testing::*;
    use crate::server::{AppState, router};

    #[test]
    fn parse_recognizes_the_areas_and_book_formats_only() {
        assert_eq!(Area::parse("movies"), Some(Area::Movies));
        assert_eq!(Area::parse("series"), Some(Area::Series));
        assert_eq!(Area::parse("books"), Some(Area::Books));
        assert_eq!(Area::parse("audiobooks"), Some(Area::Audiobooks));
        assert_eq!(Area::parse("ebooks"), None);
        assert_eq!(Area::parse("filme"), None);
        assert_eq!(Area::parse("all"), None);
        assert_eq!(Area::Books.format(), None);
        assert_eq!(Area::Books.with_format(Some("ebook")), Some(Area::Ebooks));
        assert_eq!(Area::Ebooks.format(), Some("ebook"));
        assert_eq!(
            Area::Books.with_format(Some("audiobook")),
            Some(Area::Audiobooks)
        );
        assert_eq!(Area::Audiobooks.format(), Some("audiobook"));
        assert_eq!(Area::Audiobooks.with_format(Some("ebook")), None);
        assert_eq!(Area::Movies.with_format(Some("ebook")), None);
        assert_eq!(Area::Movies.with_format(None), Some(Area::Movies));
        assert_eq!(Area::Movies.format(), None);
    }

    async fn call(app: &Router, uri: &str, token: &str) -> (StatusCode, Value) {
        send(app, request("GET", uri, Some(token), json!(null))).await
    }

    /// Two films (Drama FSK 0, Drama FSK 16, Comedy FSK 6), one series (FSK 12), one book with
    /// both e-book and audiobook files (FSK 0) and one with an audiobook only.
    async fn fixture() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        AppState,
        Router,
        String,
    ) {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let now = crate::auth::now();
        let old = now - 60 * 24 * 3600;
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES
                       (1, 'Filme', 'movie', '{p}/m', 0),
                       (2, 'Serien', 'series', '{p}/s', 0),
                       (3, 'Bücher', 'book', '{p}/b', 0);
                     INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES
                       (1, 'movie', 'Drama Klein', 2020, {old}, 0),
                       (2, 'movie', 'Drama Erwachsen', 2021, {old}, 0),
                       (3, 'movie', 'Komödie Jung', 2022, {now}, 0),
                       (4, 'series', 'Serie Mittel', 2023, {old}, 0),
                       (5, 'book', 'Buch Werk', 1915, {old}, 0),
                       (6, 'book', 'Hörbuch Werk', 2001, {old}, 0);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state, book) VALUES
                       (1, 1, 'd1.mkv', 1, 0, 0, 1, 'matched', NULL),
                       (2, 1, 'd2.mkv', 1, 0, 0, 2, 'matched', NULL),
                       (3, 1, 'k.mkv', 1, 0, 0, 3, 'matched', NULL),
                       (4, 2, 's.mkv', 1, 0, 0, 4, 'matched', NULL),
                       (5, 3, 'b.epub', 1, 0, 0, 5, 'matched', '{{\"format\":\"ebook\"}}'),
                       (6, 3, 'b.m4b', 1, 0, 0, 5, 'matched', '{{\"format\":\"audiobook\"}}'),
                       (7, 3, 'h.m4b', 1, 0, 0, 6, 'matched', '{{\"format\":\"audiobook\"}}');
                     INSERT INTO title_facts (title_id, facts, fetched_at, refresh_at) VALUES
                       (1, '{{\"genres\":[\"drama\"]}}', {now}, {now}),
                       (2, '{{\"genres\":[\"Drama\"]}}', {now}, {now}),
                       (3, '{{\"genres\":[\"komödie\"]}}', {now}, {now});",
                    p = media.path().display()
                ))?;
                let rating = |age: u8| crate::ratings::Rating {
                    system: "fsk".into(),
                    country: Some("DE".into()),
                    value: Some("x".into()),
                    label: None,
                    min_age: age,
                };
                for (title, age) in [(1, 0), (2, 16), (3, 6), (4, 12), (5, 0)] {
                    s.replace_ratings(title, &[rating(age)])?;
                }
                Ok::<_, StoreError>(())
            })
            .unwrap()
            .unwrap();
        (dir, media, state, app, owner)
    }

    fn title_names(body: &Value) -> Vec<String> {
        body["titles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn filters_by_area_genre_and_audience_and_counts_genres() {
        let (_d, _m, _state, app, owner) = fixture().await;
        // Add a child profile (max_age 12) so "family" resolves to 12.
        let (st, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Kind", "is_child": true, "max_age": 12}),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let (st, body) = call(&app, "/api/v1/areas/movies", &owner).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(body["area"], "movies");
        assert_eq!(body["audience"]["kids_max_age"], 6);
        assert_eq!(body["audience"]["family_max_age"], 12);
        assert_eq!(body["truncated"], false);
        assert_eq!(
            title_names(&body),
            vec!["Komödie Jung", "Drama Erwachsen", "Drama Klein"]
        );
        assert_eq!(
            body["genres"],
            json!([{"name": "Drama", "count": 2}, {"name": "Komödie", "count": 1}])
        );

        let (_, drama) = call(&app, "/api/v1/areas/movies?genre=Drama", &owner).await;
        assert_eq!(title_names(&drama), vec!["Drama Erwachsen", "Drama Klein"]);

        let (_, unknown_genre) = call(&app, "/api/v1/areas/movies?genre=Western", &owner).await;
        assert!(unknown_genre["titles"].as_array().unwrap().is_empty());

        let (_, kids) = call(&app, "/api/v1/areas/movies?audience=kids", &owner).await;
        assert_eq!(title_names(&kids), vec!["Komödie Jung", "Drama Klein"]);

        let (_, family) = call(&app, "/api/v1/areas/movies?audience=family", &owner).await;
        assert_eq!(title_names(&family), vec!["Komödie Jung", "Drama Klein"]);

        let (_, series) = call(&app, "/api/v1/areas/series", &owner).await;
        assert_eq!(title_names(&series), vec!["Serie Mittel"]);
        assert!(series["genres"].as_array().unwrap().is_empty());

        // One books area for every format of a work (D107), each work once.
        let (_, books) = call(&app, "/api/v1/areas/books", &owner).await;
        assert_eq!(books["area"], "books");
        assert_eq!(title_names(&books), vec!["Buch Werk", "Hörbuch Werk"]);

        let (_, read) = call(&app, "/api/v1/areas/books?format=ebook", &owner).await;
        assert_eq!(title_names(&read), vec!["Buch Werk"]);

        let (_, listen) = call(&app, "/api/v1/areas/books?format=audiobook", &owner).await;
        assert_eq!(title_names(&listen), vec!["Buch Werk", "Hörbuch Werk"]);

        // The audiobooks key of apps before D107 keeps its answer.
        let (_, audio) = call(&app, "/api/v1/areas/audiobooks", &owner).await;
        assert_eq!(audio["area"], "audiobooks");
        assert_eq!(title_names(&audio), title_names(&listen));

        // Invalid parameters return 400.
        for uri in [
            "/api/v1/areas/filme",
            "/api/v1/areas/movies?audience=adults",
            &format!("/api/v1/areas/movies?genre={}", "a".repeat(41)),
            "/api/v1/areas/movies?format=ebook",
            "/api/v1/areas/books?format=pdf",
            "/api/v1/areas/audiobooks?format=ebook",
        ] {
            assert_eq!(
                call(&app, uri, &owner).await.0,
                StatusCode::BAD_REQUEST,
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn suggestions_pick_history_genres_and_recent_popularity_and_skip_seen() {
        let (_d, _m, state, app, owner) = fixture().await;
        let (_, me) = call(&app, "/api/v1/me", &owner).await;
        let owner_profile = me["profile_id"].as_i64().unwrap();
        let (_, other) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Partner", "is_child": false}),
            ),
        )
        .await;
        let partner = other["id"].as_i64().unwrap();

        // Owner saw Drama Klein (id 1); Partner watched Drama Erwachsen (id 2) 5 times recently.
        state
            .with_store(|s| -> Result<(), StoreError> {
                s.record_local_view(owner_profile, 1, crate::auth::now())?;
                let now = crate::auth::now();
                for i in 0..5 {
                    s.conn().execute(
                        "INSERT INTO view_event (profile_id, title_id, source, item_key, watched_at, match_state)
                         VALUES (?1, 2, 'local', 'file:2', ?2, 'matched')",
                        rusqlite::params![partner, now - i * 10],
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .unwrap();

        let (st, body) = call(&app, "/api/v1/areas/movies", &owner).await;
        assert_eq!(st, StatusCode::OK, "{body}");

        // For you: Drama Erwachsen (id 2) because owner watched a Drama film.
        let for_you = body["for_you"].as_array().unwrap();
        assert_eq!(for_you.len(), 1, "{body}");
        assert_eq!(for_you[0]["title_id"], 2);
        assert_eq!(for_you[0]["reason"]["code"], "history");
        assert_eq!(for_you[0]["reason"]["genre"], "Drama");

        // Popular: Drama Erwachsen (5 views -> popular) before Komödie Jung (newly added -> new);
        // Drama Klein (seen by owner) must NOT appear in popular.
        let popular = body["popular"].as_array().unwrap();
        assert_eq!(popular.len(), 2, "{body}");
        assert_eq!(popular[0]["title_id"], 2);
        assert_eq!(popular[0]["reason"]["code"], "popular");
        assert_eq!(popular[0]["reason"]["value"], 5.0);
        assert_eq!(popular[1]["title_id"], 3);
        assert_eq!(popular[1]["reason"]["code"], "new");
    }

    #[tokio::test]
    async fn guest_library_scope_and_agent_image_stripping_are_enforced() {
        let (_d, _m, state, app, _owner) = fixture().await;
        let mut guest_set = Template::WatchOnly.permission_set();
        guest_set.libraries = Libraries::Only(std::collections::BTreeSet::from([1])); // movies only, no books!
        let (guest_token, agent_token) = state
            .with_store(|s| -> Result<_, StoreError> {
                let id = s.create_account(
                    "Gast",
                    crate::accounts::AccountKind::Guest,
                    "unused",
                    &guest_set,
                )?;
                let tok = crate::auth::new_token().unwrap();
                s.create_session(id, &tok)?;
                let (_, key) = s.create_agent_key(id, "reader")?.unwrap();
                // Attach a poster to title 1 so we verify agents never see it.
                s.conn().execute(
                    "INSERT INTO artwork (title_id, kind, source, path, mime, version, fetched_at)
                     VALUES (1, 'poster', 'local', '/tmp/p.jpg', 'image/jpeg', 'v1', 0)",
                    [],
                )?;
                Ok((tok, key))
            })
            .unwrap()
            .unwrap();

        let (st, books) = call(&app, "/api/v1/areas/books", &guest_token).await;
        assert_eq!(st, StatusCode::OK, "{books}");
        assert!(books["titles"].as_array().unwrap().is_empty());

        let (st, agent_movies) = call(&app, "/api/v1/areas/movies", &agent_token).await;
        assert_eq!(st, StatusCode::OK, "{agent_movies}");
        for t in agent_movies["titles"].as_array().unwrap() {
            assert!(
                t.get("poster").is_none(),
                "agent must not receive artwork: {t}"
            );
        }
    }

    #[tokio::test]
    async fn truncates_at_two_thousand_titles() {
        let (_d, state) = state();
        let media = tempfile::tempdir().unwrap();
        let rights = Template::Owner.permission_set();
        state
            .with_store(|s| -> Result<(), StoreError> {
                s.conn().execute(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'M', 'movie', ?1, 0)",
                    [media.path().display().to_string()],
                )?;
                let mut t_stmt = s.conn().prepare(
                    "INSERT INTO title (id, kind, name, created_at, updated_at) VALUES (?1, 'movie', ?2, ?1, 0)",
                )?;
                let mut f_stmt = s.conn().prepare(
                    "INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state)
                     VALUES (?1, 1, ?2, 1, 0, 0, ?1, 'matched')",
                )?;
                for i in 1..=(TITLE_LIMIT as i64 + 5) {
                    t_stmt.execute(rusqlite::params![i, format!("Film {i:04}")])?;
                    f_stmt.execute(rusqlite::params![i, format!("f{i}.mkv")])?;
                }
                Ok(())
            })
            .unwrap()
            .unwrap();

        let (titles, truncated) = state
            .with_store(|s| s.area_titles(&rights, Area::Movies, None, None))
            .unwrap()
            .unwrap();
        assert_eq!(titles.len(), TITLE_LIMIT);
        assert!(truncated);
    }

    #[tokio::test]
    async fn unicode_and_whitespace_genres_deduplicate_and_filter_matching_titles() {
        let (_d, _m, state, app, owner) = fixture().await;
        let now = crate::auth::now();
        state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE title_facts SET facts = ?1 WHERE title_id = 1",
                    [json!({"genres": ["österreichischer film", "  komödie  "]}).to_string()],
                )?;
                s.conn().execute(
                    "UPDATE title_facts SET facts = ?1 WHERE title_id = 2",
                    [json!({"genres": ["Österreichischer film"]}).to_string()],
                )?;
                s.conn().execute(
                    "UPDATE title_facts SET facts = ?1 WHERE title_id = 3",
                    [json!({"genres": ["KOMÖDIE"]}).to_string()],
                )?;
                Ok::<_, StoreError>(())
            })
            .unwrap()
            .unwrap();
        let _ = now;

        let (st, movies) = call(&app, "/api/v1/areas/movies", &owner).await;
        assert_eq!(st, StatusCode::OK, "{movies}");
        assert_eq!(
            movies["genres"],
            json!([
                {"name": "Komödie", "count": 2},
                {"name": "Österreichischer film", "count": 2}
            ])
        );

        let (st, oe) = call(
            &app,
            "/api/v1/areas/movies?genre=%C3%96sterreichischer%20film",
            &owner,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{oe}");
        assert_eq!(title_names(&oe), vec!["Drama Erwachsen", "Drama Klein"]);

        let (st, kom) = call(&app, "/api/v1/areas/movies?genre=Kom%C3%B6die", &owner).await;
        assert_eq!(st, StatusCode::OK, "{kom}");
        assert_eq!(title_names(&kom), vec!["Komödie Jung", "Drama Klein"]);
    }
}
