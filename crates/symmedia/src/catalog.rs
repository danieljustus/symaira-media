//! Catalog: titles, episodes and the match state of files (phase 5, R08, ADR 0006).
//!
//! Sure matches are assigned automatically; unsure ones stay unmatched with their candidates until a
//! person confirms. Visibility of titles follows the library filter: a title is visible when at least
//! one of its files lies in a library the caller may see (R51).

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use symmedia_domain::matching::{self, Candidate};
use symmedia_domain::permissions::{Libraries, PermissionSet};

use crate::auth;
use crate::library::{LibraryKind, library_scope};
use crate::metadata::{Catalog, EpisodeInfo, Kind, MetaError, TitleInfo};
use crate::ratings::age_scope;
use crate::search_filter::{TitleFilter, TitleSort, Years};
use crate::store::{Store, StoreError};

#[derive(Clone, Debug, Serialize)]
pub struct TitleSummary {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub original_name: Option<String>,
    pub year: Option<i32>,
    pub file_count: i64,
    /// Books (Stufe 2): authors and the formats present (`ebook`, `audiobook`), D64.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
    /// Cover art as relative URLs (`/api/v1/titles/{id}/artwork/poster?v=<version>`); absent
    /// without an image. Agents never get them (ADR 0006).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    /// Width divided by height of the poster (`1.0` for the square cover of an audiobook, about
    /// `0.667` for a book or film poster); absent when the image size is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster_aspect: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<String>,
    /// Transparent title logo (`.../artwork/logo?v=<version>`), local files only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// When the title came into the catalog (Unix seconds), for "newest first".
    pub added_at: i64,
    /// Review scores from the cached title facts, for the cover in lists (TestFlight feedback
    /// APJBQ8xoiUg4pinZ3N1G4-s); filled by the title list, empty until the facts are fetched.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scores: Vec<crate::metadata::facts::StoredScore>,
}

impl TitleSummary {
    /// The agent contract carries no images.
    pub fn for_agent(&mut self) {
        self.poster = None;
        self.poster_aspect = None;
        self.backdrop = None;
        self.logo = None;
    }
}

/// Columns read by `summary_from_row` with `NULL` artwork placeholders, paired with
/// [`Store::attach_artwork`] to avoid `4 * N` correlated subqueries on large lists.
pub(crate) const SUMMARY_COLUMNS_NO_ARTWORK: &str =
    "t.id, t.kind, t.name, t.original_name, t.year, COUNT(f.id), t.authors,
     CASE WHEN t.kind = 'book' THEN (
        SELECT GROUP_CONCAT(x, ',') FROM (SELECT DISTINCT json_extract(g.book, '$.format') AS x
           FROM media_file g WHERE g.title_id = t.id AND g.book IS NOT NULL ORDER BY x)
     ) END,
     NULL, NULL, NULL, NULL,
     t.created_at";

/// Columns read by `summary_from_row`, for queries over `title t JOIN media_file f`.
pub(crate) const SUMMARY_COLUMNS: &str =
    "t.id, t.kind, t.name, t.original_name, t.year, COUNT(f.id), t.authors,
     CASE WHEN t.kind = 'book' THEN (
        SELECT GROUP_CONCAT(x, ',') FROM (SELECT DISTINCT json_extract(g.book, '$.format') AS x
           FROM media_file g WHERE g.title_id = t.id AND g.book IS NOT NULL ORDER BY x)
     ) END,
     (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster'),
     (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'backdrop'),
     (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'logo'),
     (SELECT aspect FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster'),
     t.created_at";

#[derive(Clone, Debug, Serialize)]
pub struct TitleDetail {
    #[serde(flatten)]
    pub summary: TitleSummary,
    pub wikidata_id: Option<String>,
    pub tvmaze_id: Option<i64>,
    pub imdb_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openlibrary_id: Option<String>,
    /// Overview text (only from TMDB so far, `sources.overview` says so); absent without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    /// Field name to source (`tvmaze`, `wikidata`, `tmdb`, `manual`).
    pub sources: BTreeMap<String, String>,
}

impl TitleDetail {
    /// The agent contract carries no images and no text sourced from TMDB (ADR 0006): the
    /// field and its source entry are removed, so nothing hints at it either.
    pub fn for_agent(&mut self) {
        self.summary.for_agent();
        if self.sources.get("overview").map(String::as_str) == Some("tmdb") {
            self.overview = None;
            self.sources.remove("overview");
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Episode {
    pub id: i64,
    pub season: u32,
    pub number: u32,
    pub name: Option<String>,
    pub airdate: Option<String>,
    /// TVmaze score, 0 to 10.
    pub score: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TitleFile {
    pub id: i64,
    pub library_id: i64,
    pub episode_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel_path: Option<String>,
    pub container: Option<String>,
    pub duration: Option<f64>,
    pub streams: Vec<crate::probe::Stream>,
    /// Format, chapters and the rest of what a book file says (Stufe 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book: Option<crate::books::BookMeta>,
    /// Intro and credits for "Skip intro" and "Next episode" (D96); empty until analysed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<crate::markers::Marker>,
}

#[derive(Clone, Debug)]
pub struct FileHeading {
    pub title_id: Option<i64>,
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episode_name: Option<String>,
}

/// A file awaiting matching.
#[derive(Clone, Debug)]
pub struct Pending {
    pub id: i64,
    pub rel_path: String,
}

impl Store {
    /// Inserts or updates a title found by its Wikidata or TVmaze id; returns its id.
    pub fn upsert_title(&self, info: &TitleInfo) -> Result<i64, StoreError> {
        let now = auth::now();
        let existing: Option<i64> = self
            .conn()
            .query_row(
                "SELECT id FROM title WHERE (wikidata_id IS NOT NULL AND wikidata_id = ?1)
                    OR (tvmaze_id IS NOT NULL AND tvmaze_id = ?2)
                    OR (imdb_id IS NOT NULL AND imdb_id = ?3 AND kind = ?4)",
                params![
                    info.wikidata_id,
                    info.tvmaze_id,
                    info.imdb_id,
                    info.kind.as_str()
                ],
                |row| row.get(0),
            )
            .optional()?;
        let tx = self.conn().unchecked_transaction()?;
        let id = match existing {
            Some(id) => {
                tx.execute(
                    "UPDATE title SET kind = ?2, name = ?3, original_name = ?4, year = ?5,
                        wikidata_id = COALESCE(?6, wikidata_id), tvmaze_id = COALESCE(?7, tvmaze_id),
                        imdb_id = COALESCE(?8, imdb_id), updated_at = ?9 WHERE id = ?1",
                    params![
                        id,
                        info.kind.as_str(),
                        info.name,
                        info.original_name,
                        info.year,
                        info.wikidata_id,
                        info.tvmaze_id,
                        info.imdb_id,
                        now
                    ],
                )?;
                id
            }
            None => {
                tx.execute(
                    "INSERT INTO title (kind, name, original_name, year, wikidata_id, tvmaze_id, imdb_id, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    params![
                        info.kind.as_str(),
                        info.name,
                        info.original_name,
                        info.year,
                        info.wikidata_id,
                        info.tvmaze_id,
                        info.imdb_id,
                        now
                    ],
                )?;
                tx.last_insert_rowid()
            }
        };
        for (field, source) in &info.sources {
            tx.execute(
                "INSERT INTO field_source (title_id, field, source, fetched_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (title_id, field) DO UPDATE SET source = excluded.source, fetched_at = excluded.fetched_at",
                params![id, field, source, now],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn replace_episodes(
        &self,
        title_id: i64,
        episodes: &[EpisodeInfo],
    ) -> Result<(), StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        for e in episodes {
            tx.execute(
                "INSERT INTO episode (title_id, season, number, name, airdate, tvmaze_id, score) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (title_id, season, number) DO UPDATE SET
                    name = excluded.name, airdate = excluded.airdate, tvmaze_id = excluded.tvmaze_id,
                    score = excluded.score",
                params![title_id, e.season, e.number, e.name, e.airdate, e.tvmaze_id, e.score],
            )?;
        }
        tx.execute(
            "UPDATE title SET episodes_checked = 1 WHERE id = ?1",
            [title_id],
        )?;
        // An episode refresh is when an existing library heals (issue #84): the files were
        // matched to the title before absolute numbering was known, so they carry no episode.
        self.relink_episodes(title_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Links the title's files whose episode is still unknown, in the order the episode list
    /// gives (issue #84). Files that already have their own season and number keep it; only the
    /// rest fall back to the absolute numbering.
    pub fn relink_episodes(&self, title_id: i64) -> Result<usize, StoreError> {
        let files: Vec<(i64, String)> = {
            let mut stmt = self.conn().prepare(
                "SELECT id, rel_path FROM media_file WHERE title_id = ?1 AND episode_id IS NULL
                 ORDER BY rel_path",
            )?;
            let rows = stmt.query_map([title_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        if files.is_empty() {
            return Ok(0);
        }
        let positions: Vec<(u32, u32)> = files
            .iter()
            .filter_map(|(_, rel_path)| matching::parse_episode(rel_path))
            .collect();
        let map = EpisodeMap::new(&self.airings(title_id)?, &positions);
        let mut linked = 0;
        for (file_id, rel_path) in files {
            let Some((season, number)) = matching::parse_episode(&rel_path) else {
                continue;
            };
            if let Some(episode) = map.resolve(season, number) {
                let changed = self.conn().execute(
                    "UPDATE media_file SET episode_id = ?2 WHERE id = ?1 AND episode_id IS NULL",
                    params![file_id, episode],
                )?;
                if changed > 0 {
                    // Analysed without its episode so far (see `assign_file`).
                    self.conn()
                        .execute("DELETE FROM file_markers WHERE file_id = ?1", [file_id])?;
                }
                linked += changed;
            }
        }
        Ok(linked)
    }

    /// The episode list of a title in the shape the absolute numbering needs.
    fn airings(&self, title_id: i64) -> Result<Vec<Airing>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT id, season, number, airdate FROM episode WHERE title_id = ?1
             ORDER BY season, number",
        )?;
        let rows = stmt.query_map([title_id], |r| {
            Ok(Airing {
                id: r.get(0)?,
                season: r.get(1)?,
                number: r.get(2)?,
                airdate: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The season and number every file of the title says, as far as its name tells.
    fn file_positions(&self, title_id: i64) -> Result<Vec<(u32, u32)>, StoreError> {
        let mut stmt = self
            .conn()
            .prepare("SELECT rel_path FROM media_file WHERE title_id = ?1")?;
        let rows = stmt.query_map([title_id], |r| r.get::<_, String>(0))?;
        Ok(rows
            .filter_map(|rel_path| rel_path.ok())
            .filter_map(|rel_path| matching::parse_episode(&rel_path))
            .collect())
    }

    /// Series titles that still have a file without an episode (issue #84).
    pub fn titles_with_unplaced_files(&self) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT DISTINCT f.title_id FROM media_file f JOIN title t ON t.id = f.title_id
             WHERE f.episode_id IS NULL AND t.kind = 'series' ORDER BY f.title_id",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The name from an episode NFO; it wins over the TVmaze name whatever its script.
    pub fn set_episode_nfo_name(&self, episode_id: i64, name: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE episode SET nfo_name = ?2 WHERE id = ?1",
            params![episode_id, name],
        )?;
        Ok(())
    }

    /// Series imported before episode scores whose episode list was never fetched again.
    pub fn series_without_episode_scores(
        &self,
        limit: usize,
    ) -> Result<Vec<(i64, i64)>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT id, tvmaze_id FROM title WHERE kind = 'series' AND episodes_checked = 0
             AND tvmaze_id IS NOT NULL ORDER BY id LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn episode_id(
        &self,
        title_id: i64,
        season: u32,
        number: u32,
    ) -> Result<Option<i64>, StoreError> {
        let direct: Option<i64> = self
            .conn()
            .query_row(
                "SELECT id FROM episode WHERE title_id = ?1 AND season = ?2 AND number = ?3",
                params![title_id, season, number],
                |row| row.get(0),
            )
            .optional()?;
        if direct.is_some() {
            return Ok(direct);
        }
        // No episode under its own season and number (issue #84): the files may be numbered
        // absolutely. The file itself counts as part of the title's files, so a title whose
        // library is still empty resolves at import time too.
        let mut files = self.file_positions(title_id)?;
        files.push((season, number));
        let map = EpisodeMap::new(&self.airings(title_id)?, &files);
        Ok(map.resolve(season, number))
    }

    pub fn assign_file(
        &self,
        file_id: i64,
        title_id: i64,
        episode_id: Option<i64>,
        reason: &str,
    ) -> Result<(), StoreError> {
        // Intro and credits come from the episodes next to the file (D96): one that moves to
        // another title or episode is analysed again.
        self.conn().execute(
            "DELETE FROM file_markers WHERE file_id = ?1 AND EXISTS (SELECT 1 FROM media_file
             WHERE id = ?1 AND (title_id IS NOT ?2 OR episode_id IS NOT ?3))",
            params![file_id, title_id, episode_id],
        )?;
        self.conn().execute(
            "UPDATE media_file SET match_state = 'matched', title_id = ?2, episode_id = ?3,
                match_reason = ?4, match_candidates = '[]', match_checked_at = ?5 WHERE id = ?1",
            params![file_id, title_id, episode_id, reason, auth::now()],
        )?;
        Ok(())
    }

    pub fn mark_unmatched(
        &self,
        file_id: i64,
        reason: &str,
        candidates: &str,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE media_file SET match_state = 'unmatched', title_id = NULL, episode_id = NULL,
                match_reason = ?2, match_candidates = ?3, match_checked_at = ?4 WHERE id = ?1",
            params![file_id, reason, candidates, auth::now()],
        )?;
        Ok(())
    }

    /// Unmatched files never checked (or all unmatched with `again`), skipping failed probes.
    pub fn pending_matches(
        &self,
        library_id: i64,
        again: bool,
    ) -> Result<Vec<Pending>, StoreError> {
        let mut sql = String::from(
            "SELECT id, rel_path FROM media_file WHERE library_id = ?1 AND match_state = 'unmatched'
             AND probe_error IS NULL",
        );
        if !again {
            sql.push_str(" AND match_checked_at IS NULL");
        }
        sql.push_str(" ORDER BY rel_path");
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([library_id], |row| {
            Ok(Pending {
                id: row.get(0)?,
                rel_path: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Files of the same group as `file_id` that are still unmatched (same library, same group key).
    pub fn unmatched_group(
        &self,
        file_id: i64,
    ) -> Result<Option<(i64, LibraryKind, Vec<Pending>)>, StoreError> {
        let row: Option<(i64, String, String)> = self
            .conn()
            .query_row(
                "SELECT f.library_id, l.kind, f.rel_path FROM media_file f JOIN library l ON l.id = f.library_id
                 WHERE f.id = ?1",
                [file_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((library_id, kind, rel_path)) = row else {
            return Ok(None);
        };
        let kind = LibraryKind::parse(&kind);
        let key = group_key(kind, &rel_path);
        let members = self
            .pending_matches(library_id, true)?
            .into_iter()
            .filter(|p| p.id == file_id || group_key(kind, &p.rel_path) == key)
            .collect();
        Ok(Some((library_id, kind, members)))
    }

    pub fn file_library(&self, file_id: i64) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT library_id FROM media_file WHERE id = ?1",
                [file_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Titles in the caller's libraries and within their age limit (R51, R14).
    pub fn titles(
        &self,
        rights: &PermissionSet,
        kind: Option<&str>,
        query: Option<&str>,
    ) -> Result<Vec<TitleSummary>, StoreError> {
        let by_name = TitleFilter {
            sort: Some(TitleSort::Name),
            years: Years::default(),
        };
        self.search_titles(rights, kind, query, by_name)
    }

    /// `titles` with a year range and an order (#60).
    pub fn search_titles(
        &self,
        rights: &PermissionSet,
        kind: Option<&str>,
        query: Option<&str>,
        filter: TitleFilter,
    ) -> Result<Vec<TitleSummary>, StoreError> {
        let fts = query.and_then(fts_query);
        let relevance = fts.is_some() && filter.sort.is_none_or(|s| s == TitleSort::Relevance);
        let batch_artwork = kind.is_none() && fts.is_none();
        let columns = if batch_artwork {
            SUMMARY_COLUMNS_NO_ARTWORK
        } else {
            SUMMARY_COLUMNS
        };
        let mut sql = format!(
            "SELECT {columns}
             FROM title t JOIN media_file f ON f.title_id = t.id
             WHERE 1{}{}",
            library_scope(&rights.libraries, "f.library_id"),
            age_scope(rights.max_age, "t.id")
        );
        let mut args: Vec<String> = Vec::new();
        if let Some(kind) = kind {
            args.push(kind.to_owned());
            sql.push_str(&format!(" AND t.kind = ?{}", args.len()));
        }
        if let Some(expr) = fts {
            args.push(expr);
            sql.push_str(&format!(
                " AND t.id IN (SELECT rowid FROM title_fts WHERE title_fts MATCH ?{})",
                args.len()
            ));
        }
        if let Some(year) = filter.years.from {
            sql.push_str(&format!(" AND t.year >= {year}"));
        }
        if let Some(year) = filter.years.to {
            sql.push_str(&format!(" AND t.year <= {year}"));
        }
        sql.push_str(" GROUP BY t.id ORDER BY ");
        sql.push_str(match filter.sort {
            Some(TitleSort::Added) => "t.created_at DESC, ",
            Some(TitleSort::Newest) => "t.year IS NULL, t.year DESC, ",
            Some(TitleSort::Oldest) => "t.year IS NULL, t.year, ",
            None | Some(TitleSort::Relevance | TitleSort::Name) => "",
        });
        sql.push_str("t.name COLLATE NOCASE, t.year, t.id");
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), summary_from_row)?;
        let mut titles: Vec<TitleSummary> = rows.collect::<Result<_, _>>()?;
        if batch_artwork {
            self.attach_artwork(&mut titles)?;
        }
        if relevance {
            let query = matching::norm(query.unwrap_or_default());
            // Stable: equally good matches stay in the order of their names.
            titles.sort_by_cached_key(|t| name_rank(&query, t));
        }
        Ok(titles)
    }

    /// Fills `poster`, `backdrop`, `logo` and `poster_aspect` on `titles` in one query.
    pub(crate) fn attach_artwork(&self, titles: &mut [TitleSummary]) -> Result<(), StoreError> {
        if titles.is_empty() {
            return Ok(());
        }
        let mut by_id: std::collections::HashMap<i64, usize> =
            std::collections::HashMap::with_capacity(titles.len());
        for (idx, t) in titles.iter().enumerate() {
            by_id.insert(t.id, idx);
        }
        let sql = if titles.len() <= 64 {
            let ids = titles
                .iter()
                .map(|t| t.id.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            format!("SELECT title_id, kind, version, aspect FROM artwork WHERE title_id IN ({ids})")
        } else {
            "SELECT title_id, kind, version, aspect FROM artwork".to_owned()
        };
        let mut art_stmt = self.conn().prepare(&sql)?;
        let mut art_rows = art_stmt.query([])?;
        while let Some(row) = art_rows.next()? {
            let tid: i64 = row.get(0)?;
            let Some(&idx) = by_id.get(&tid) else {
                continue;
            };
            let art_kind: String = row.get(1)?;
            let version: Option<String> = row.get(2)?;
            let target = &mut titles[idx];
            match art_kind.as_str() {
                "poster" => {
                    target.poster =
                        crate::artwork::art_url(tid, crate::artwork::ArtKind::Poster, version);
                    target.poster_aspect = row.get(3)?;
                }
                "backdrop" => {
                    target.backdrop =
                        crate::artwork::art_url(tid, crate::artwork::ArtKind::Backdrop, version);
                }
                "logo" => {
                    target.logo =
                        crate::artwork::art_url(tid, crate::artwork::ArtKind::Logo, version);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn title(
        &self,
        id: i64,
        rights: &PermissionSet,
    ) -> Result<Option<TitleDetail>, StoreError> {
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS}, t.wikidata_id, t.tvmaze_id, t.imdb_id, t.openlibrary_id, t.overview
             FROM title t JOIN media_file f ON f.title_id = t.id
             WHERE t.id = ?1{}{} GROUP BY t.id",
            library_scope(&rights.libraries, "f.library_id"),
            age_scope(rights.max_age, "t.id")
        );
        let detail = self
            .conn()
            .query_row(&sql, [id], |row| {
                Ok(TitleDetail {
                    summary: summary_from_row(row)?,
                    wikidata_id: row.get(13)?,
                    tvmaze_id: row.get(14)?,
                    imdb_id: row.get(15)?,
                    openlibrary_id: row.get(16)?,
                    overview: row.get(17)?,
                    sources: BTreeMap::new(),
                })
            })
            .optional()?;
        let Some(mut detail) = detail else {
            return Ok(None);
        };
        let mut stmt = self
            .conn()
            .prepare("SELECT field, source FROM field_source WHERE title_id = ?1")?;
        detail.sources = stmt
            .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(Some(detail))
    }

    pub fn file_rel_path(&self, file_id: i64) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT rel_path FROM media_file WHERE id = ?1",
                [file_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Playable files of a title inside the caller's libraries; paths only for library editors.
    pub fn title_files(
        &self,
        title_id: i64,
        scope: &Libraries,
        with_paths: bool,
    ) -> Result<Vec<TitleFile>, StoreError> {
        let sql = format!(
            "SELECT id, library_id, episode_id, rel_path, container, duration, streams, book,
                    (SELECT m.markers FROM file_markers m WHERE m.file_id = media_file.id
                       AND m.size = media_file.size AND m.mtime = media_file.mtime)
             FROM media_file WHERE title_id = ?1{}
             ORDER BY json_extract(book, '$.format'), COALESCE(json_extract(book, '$.track'), 0),
                      rel_path",
            library_scope(scope, "library_id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([title_id], |row| {
            let streams: String = row.get(6)?;
            Ok(TitleFile {
                id: row.get(0)?,
                library_id: row.get(1)?,
                episode_id: row.get(2)?,
                rel_path: if with_paths { Some(row.get(3)?) } else { None },
                container: row.get(4)?,
                duration: row.get(5)?,
                streams: serde_json::from_str(&streams).unwrap_or_default(),
                book: row
                    .get::<_, Option<String>>(7)?
                    .and_then(|b| serde_json::from_str(&b).ok()),
                markers: row
                    .get::<_, Option<String>>(8)?
                    .and_then(|m| serde_json::from_str(&m).ok())
                    .unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Title and episode a file belongs to, for the player heading.
    pub fn file_heading(&self, file_id: i64) -> Result<Option<FileHeading>, StoreError> {
        let language = self.language()?;
        Ok(self
            .conn()
            .query_row(
                "SELECT t.id, COALESCE(t.name, f.rel_path), e.season, e.number, e.name, e.nfo_name
                 FROM media_file f
                 LEFT JOIN title t ON t.id = f.title_id
                 LEFT JOIN episode e ON e.id = f.episode_id
                 WHERE f.id = ?1",
                [file_id],
                |row| {
                    Ok(FileHeading {
                        title_id: row.get(0)?,
                        title: row.get(1)?,
                        season: row.get(2)?,
                        episode: row.get(3)?,
                        episode_name: shown_episode_name(row.get(5)?, row.get(4)?, &language),
                    })
                },
            )
            .optional()?)
    }

    pub fn episodes(&self, title_id: i64) -> Result<Vec<Episode>, StoreError> {
        let language = self.language()?;
        let mut stmt = self.conn().prepare(
            "SELECT id, season, number, name, airdate, nfo_name, score FROM episode WHERE title_id = ?1 ORDER BY season, number",
        )?;
        let rows = stmt.query_map([title_id], |row| {
            Ok(Episode {
                id: row.get(0)?,
                season: row.get(1)?,
                number: row.get(2)?,
                name: shown_episode_name(row.get(5)?, row.get(3)?, &language),
                airdate: row.get(4)?,
                score: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// One stored episode in the shape the absolute numbering needs: the airdate decides the order.
#[derive(Clone, Debug)]
pub(crate) struct Airing {
    pub id: i64,
    pub season: u32,
    pub number: u32,
    pub airdate: Option<String>,
}

/// How a file's season and number resolve to an episode of one title: its own season and number
/// when the list has them, else the absolute episode when the title's files are numbered
/// absolutely (issue #84, Detective Conan with `S01E001` to `S01E366`).
#[derive(Clone, Debug, Default)]
pub(crate) struct EpisodeMap {
    direct: BTreeMap<(u32, u32), i64>,
    /// Episode ids in airdate order, regular episodes only; entry `n - 1` is absolute number `n`.
    absolute: Option<Vec<i64>>,
}

impl EpisodeMap {
    /// `files` are the season and number positions of the title's files (its own group while it
    /// is still being matched). They only decide whether the numbering is absolute.
    pub(crate) fn new(episodes: &[Airing], files: &[(u32, u32)]) -> Self {
        Self {
            direct: episodes
                .iter()
                .map(|e| ((e.season, e.number), e.id))
                .collect(),
            absolute: absolute_order(episodes, files),
        }
    }

    pub(crate) fn resolve(&self, season: u32, number: u32) -> Option<i64> {
        self.direct.get(&(season, number)).copied().or_else(|| {
            let order = self.absolute.as_ref()?;
            order.get(number.checked_sub(1)? as usize).copied()
        })
    }
}

/// The episode ids in airdate order when a title's files use absolute numbering; `None` otherwise.
///
/// Absolute numbering means the files carry one season number that TVmaze does not use for this
/// series, with numbers running past what any TVmaze season holds (Detective Conan: `S01E001` to
/// `S01E366` against seasons 1996 to 2026 with at most 45 episodes each), or a season number
/// TVmaze does not have at all while it counts its seasons by year.
///
/// The order is airdate, then season and number for episodes without (or with equal) dates.
/// Specials (season 0) are left out, so they never take an absolute number; an episode without a
/// number is not stored at all.
fn absolute_order(episodes: &[Airing], files: &[(u32, u32)]) -> Option<Vec<i64>> {
    let file_season = single_season(files)?;
    let mut per_season: BTreeMap<u32, usize> = BTreeMap::new();
    for e in episodes.iter().filter(|e| e.season > 0 && e.number > 0) {
        *per_season.entry(e.season).or_default() += 1;
    }
    let largest_season = per_season.values().copied().max().unwrap_or(0);
    let max_number = files.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let year_based = !per_season.is_empty() && per_season.keys().all(|s| *s >= 1900);
    let season_known = per_season.contains_key(&file_season);
    let absolute = (!season_known && year_based)
        || (largest_season > 0
            && usize::try_from(max_number).unwrap_or(usize::MAX) > largest_season);
    absolute.then(|| airdate_order(episodes))
}

fn single_season(files: &[(u32, u32)]) -> Option<u32> {
    let mut seasons = files.iter().map(|(season, _)| *season);
    let first = seasons.next()?;
    seasons.all(|season| season == first).then_some(first)
}

/// Regular episodes only, in the order they aired.
fn airdate_order(episodes: &[Airing]) -> Vec<i64> {
    let mut regular: Vec<&Airing> = episodes
        .iter()
        .filter(|e| e.season > 0 && e.number > 0)
        .collect();
    regular.sort_by(|a, b| {
        a.airdate
            .is_none()
            .cmp(&b.airdate.is_none())
            .then_with(|| a.airdate.cmp(&b.airdate))
            .then_with(|| (a.season, a.number).cmp(&(b.season, b.number)))
    });
    regular.iter().map(|e| e.id).collect()
}

/// The name clients show for an episode (issue #48): the one from an episode NFO as it is,
/// else the TVmaze name, which comes in the show's original language. A name in a script the
/// catalog language does not use (Cyrillic in a German UI) is left out, so clients show only
/// `S1E1`.
pub(crate) fn shown_episode_name(
    nfo: Option<String>,
    tvmaze: Option<String>,
    language: &str,
) -> Option<String> {
    nfo.or_else(|| tvmaze.filter(|name| fits_script(name, language)))
}

/// Languages written in a script other than Latin; no script check is made for them.
const OTHER_SCRIPTS: &[&str] = &[
    "ar", "be", "bg", "el", "fa", "he", "hi", "ja", "ko", "mk", "ru", "sr", "th", "uk", "zh",
];

/// Whether most letters of `name` are Latin, for a catalog language written in Latin.
fn fits_script(name: &str, language: &str) -> bool {
    let primary = language.split(['-', '_']).next().unwrap_or(language);
    if OTHER_SCRIPTS.contains(&primary.to_ascii_lowercase().as_str()) {
        return true;
    }
    let is_latin = |c: char| {
        matches!(c,
            '\u{41}'..='\u{24F}' | '\u{1E00}'..='\u{1EFF}' | '\u{2C60}'..='\u{2C7F}'
            | '\u{A720}'..='\u{A7FF}' | '\u{FB00}'..='\u{FB06}')
    };
    let (latin, other) = name
        .chars()
        .filter(|c| c.is_alphabetic())
        .fold(
            (0, 0),
            |(l, o), c| if is_latin(c) { (l + 1, o) } else { (l, o + 1) },
        );
    other <= latin
}

pub(crate) fn summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TitleSummary> {
    let id: i64 = row.get(0)?;
    let authors_raw: String = row.get(6)?;
    let authors = if authors_raw == "[]" {
        Vec::new()
    } else {
        serde_json::from_str(&authors_raw).unwrap_or_default()
    };
    Ok(TitleSummary {
        id,
        kind: row.get(1)?,
        name: row.get(2)?,
        original_name: row.get(3)?,
        year: row.get(4)?,
        file_count: row.get(5)?,
        authors,
        formats: row
            .get::<_, Option<String>>(7)?
            .map(|f| f.split(',').map(str::to_owned).collect())
            .unwrap_or_default(),
        poster: crate::artwork::art_url(id, crate::artwork::ArtKind::Poster, row.get(8)?),
        backdrop: crate::artwork::art_url(id, crate::artwork::ArtKind::Backdrop, row.get(9)?),
        logo: crate::artwork::art_url(id, crate::artwork::ArtKind::Logo, row.get(10)?),
        poster_aspect: row.get(11)?,
        added_at: row.get(12)?,
        scores: Vec::new(),
    })
}

/// Files that describe the same title: a film's own folder, a series' top folder.
/// Loose series episodes in the library root group by their parsed show name.
pub fn group_key(kind: LibraryKind, rel_path: &str) -> String {
    let parts: Vec<&str> = rel_path.split('/').collect();
    match (kind, parts.len()) {
        (_, 1) if kind == LibraryKind::Series => {
            format!("~{}", matching::norm(&matching::parse(rel_path).title))
        }
        (_, 1) => rel_path.to_owned(),
        (LibraryKind::Series, _) => parts[0].to_owned(),
        (_, n) => parts[..n - 1].join("/"),
    }
}

/// The name a group is matched by: the folder, or the file for loose files.
fn group_name(kind: LibraryKind, rel_path: &str) -> String {
    let parts: Vec<&str> = rel_path.split('/').collect();
    match (kind, parts.len()) {
        (_, 1) => rel_path.to_owned(),
        (LibraryKind::Series, _) => parts[0].to_owned(),
        (_, n) => parts[n - 2].to_owned(),
    }
}

fn file_name(rel_path: &str) -> &str {
    rel_path.rsplit('/').next().unwrap_or(rel_path)
}

/// What a match run did.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct MatchReport {
    pub groups: usize,
    pub matched_files: usize,
    pub unmatched_files: usize,
    /// Set when a source failed; remaining files stay unchecked and are retried next run.
    pub error: Option<String>,
}

#[derive(Serialize)]
struct StoredCandidate<'a> {
    source: &'static str,
    id: &'a str,
    sim: f64,
    years: &'a [i32],
}

fn candidates_json(kind: LibraryKind, top: &[Candidate]) -> String {
    let source = match kind {
        LibraryKind::Movie => "wikidata",
        LibraryKind::Series => "tvmaze",
        LibraryKind::Book | LibraryKind::Audiobook => "openlibrary",
    };
    let list: Vec<StoredCandidate<'_>> = top
        .iter()
        .map(|c| StoredCandidate {
            source,
            id: &c.id,
            sim: (c.sim * 1000.0).round() / 1000.0,
            years: &c.years,
        })
        .collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
}

/// Store access from a blocking thread; the closure runs under the store lock.
pub trait StoreAccess: Sync {
    fn with(&self, f: &mut dyn FnMut(&Store) -> Result<(), StoreError>) -> Result<(), String>;
}

/// Looks up a title by id at its source and writes it (with episodes) into the catalog.
pub fn import_title(
    catalog: &Catalog<'_>,
    store: &dyn StoreAccess,
    kind: LibraryKind,
    id: &str,
) -> Result<Option<i64>, MetaError> {
    let found = match kind {
        LibraryKind::Movie => catalog.movie_details(id)?.map(|t| (t, Vec::new())),
        LibraryKind::Series => match id.parse::<i64>() {
            Ok(tvmaze) => catalog.series_details(tvmaze)?,
            Err(_) => None,
        },
        // Books are works from their own files (Stufe 2), not imported by a source id.
        LibraryKind::Book | LibraryKind::Audiobook => None,
    };
    let Some((info, episodes)) = found else {
        return Ok(None);
    };
    debug_assert!(matches!(
        (kind, info.kind),
        (LibraryKind::Movie, Kind::Movie) | (LibraryKind::Series, Kind::Series)
    ));
    let mut title_id = 0;
    store
        .with(&mut |s| {
            title_id = s.upsert_title(&info)?;
            s.replace_ratings(title_id, &info.ratings)?;
            s.replace_episodes(title_id, &episodes)
        })
        .map_err(MetaError::Invalid)?;
    Ok(Some(title_id))
}

/// Fetches ratings for titles imported before phase 6, 50 per request. A failed request
/// leaves the rest for the next run.
pub fn backfill_ratings(catalog: &Catalog<'_>, store: &dyn StoreAccess) -> Result<usize, String> {
    let mut done = 0;
    loop {
        let mut batch = Vec::new();
        store.with(&mut |s| {
            batch = s.titles_without_ratings(50)?;
            Ok(())
        })?;
        if batch.is_empty() {
            return Ok(done);
        }
        let qids: Vec<String> = batch.iter().map(|(_, q)| q.clone()).collect();
        let found = catalog.ratings_for(&qids).map_err(|e| e.to_string())?;
        store.with(&mut |s| {
            for (id, qid) in &batch {
                s.replace_ratings(*id, found.get(qid).map_or(&[][..], Vec::as_slice))?;
            }
            Ok(())
        })?;
        done += batch.len();
    }
}

/// Fetches the episode list once more for series imported before episode scores, so their
/// episodes get a score; one TVmaze request per series. A failed request leaves the rest for the
/// next run.
// ponytail: scores are fetched once per series and never refreshed; a periodic re-fetch of
// running series is the upgrade path once that matters.
pub fn backfill_episode_scores(
    catalog: &Catalog<'_>,
    store: &dyn StoreAccess,
) -> Result<usize, String> {
    let mut done = 0;
    loop {
        let mut batch = Vec::new();
        store.with(&mut |s| {
            batch = s.series_without_episode_scores(20)?;
            Ok(())
        })?;
        if batch.is_empty() {
            return Ok(done);
        }
        for (title_id, tvmaze_id) in batch {
            let episodes = catalog.episodes(tvmaze_id).map_err(|e| e.to_string())?;
            store.with(&mut |s| s.replace_episodes(title_id, &episodes))?;
            done += 1;
        }
    }
}

/// Links the files of every series title that still has one without an episode (issue #84), so a
/// library matched before absolute numbering was known heals on the next match run.
pub fn backfill_episode_links(store: &dyn StoreAccess) -> Result<usize, String> {
    let mut titles = Vec::new();
    store.with(&mut |s| {
        titles = s.titles_with_unplaced_files()?;
        Ok(())
    })?;
    let mut linked = 0;
    for title_id in titles {
        store.with(&mut |s| {
            linked += s.relink_episodes(title_id)?;
            Ok(())
        })?;
    }
    Ok(linked)
}

/// Assigns files to a title; series files to their episode when the name says which. The
/// episode takes its name from an episode NFO next to the file (`<file name>.nfo`, in the
/// library folder `root`) when there is one (issue #48).
pub fn assign(
    store: &dyn StoreAccess,
    kind: LibraryKind,
    root: &Path,
    title_id: i64,
    files: &[Pending],
    reason: &str,
) -> Result<(), String> {
    let nfo_names: Vec<Option<String>> = files
        .iter()
        .map(|f| {
            (kind == LibraryKind::Series)
                .then(|| crate::nfo::episode_title(root, &f.rel_path))
                .flatten()
        })
        .collect();
    store.with(&mut |s| {
        // The whole group decides whether its numbering is absolute (issue #84), so every file of
        // it resolves the same way, including files not attached to the title yet.
        let positions: Vec<(u32, u32)> = files
            .iter()
            .filter_map(|f| matching::parse_episode(&f.rel_path))
            .collect();
        let map = EpisodeMap::new(&s.airings(title_id)?, &positions);
        for (file, nfo_name) in files.iter().zip(&nfo_names) {
            let episode = match (kind, matching::parse_episode(&file.rel_path)) {
                (LibraryKind::Series, Some((season, number))) => map.resolve(season, number),
                _ => None,
            };
            s.assign_file(file.id, title_id, episode, reason)?;
            if let (Some(episode), Some(name)) = (episode, nfo_name) {
                s.set_episode_nfo_name(episode, name)?;
            }
        }
        Ok(())
    })
}

/// Matches pending files group by group. Blocking: runs on a blocking thread. `root` is the
/// library folder, where the NFO files are looked for.
pub fn match_files(
    catalog: &Catalog<'_>,
    store: &dyn StoreAccess,
    kind: LibraryKind,
    root: &Path,
    pending: Vec<Pending>,
) -> MatchReport {
    let mut groups: BTreeMap<String, Vec<Pending>> = BTreeMap::new();
    for file in pending {
        groups
            .entry(group_key(kind, &file.rel_path))
            .or_default()
            .push(file);
    }
    let mut report = MatchReport {
        groups: groups.len(),
        ..MatchReport::default()
    };
    for files in groups.values() {
        match match_group(catalog, store, kind, root, files) {
            Ok(true) => report.matched_files += files.len(),
            Ok(false) => report.unmatched_files += files.len(),
            Err(e) => {
                report.error = Some(e);
                break;
            }
        }
    }
    report
}

/// The ids a Kodi NFO next to the files gives are certain, so they go before any name search
/// (issue #47). A film that Wikidata has no entity for, or none we can tell from another, is
/// still created from the NFO's IMDb id with its name and year, so the file does not wait for
/// a person. A failing source ends the run (`Err`) like every other lookup; it never creates
/// a title from the NFO alone. Series without a TVmaze show fall back to the name search.
fn match_by_nfo(
    catalog: &Catalog<'_>,
    store: &dyn StoreAccess,
    kind: LibraryKind,
    root: &Path,
    files: &[Pending],
) -> Result<bool, String> {
    let meta_kind = match kind {
        LibraryKind::Movie => Kind::Movie,
        LibraryKind::Series => Kind::Series,
        LibraryKind::Book | LibraryKind::Audiobook => return Ok(false),
    };
    let rel_paths: Vec<&str> = files.iter().map(|f| f.rel_path.as_str()).collect();
    let Some(ids) = crate::nfo::group_ids(root, kind, &rel_paths) else {
        return Ok(false);
    };
    let sources = catalog
        .sources_by_ids(
            meta_kind,
            ids.wikidata.as_deref(),
            ids.imdb.as_deref(),
            ids.tmdb,
            ids.tvdb,
        )
        .map_err(|e| e.to_string())?;
    for id in sources {
        if let Some(title_id) =
            import_title(catalog, store, kind, &id).map_err(|e| e.to_string())?
        {
            assign(store, kind, root, title_id, files, "nfo_id")?;
            return Ok(true);
        }
    }
    let (LibraryKind::Movie, Some(imdb)) = (kind, ids.imdb.clone()) else {
        return Ok(false);
    };
    let parsed = matching::parse(&group_name(kind, &files[0].rel_path));
    let name = ids
        .title
        .clone()
        .or_else(|| Some(parsed.title.clone()).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| group_name(kind, &files[0].rel_path));
    let info = TitleInfo {
        kind: meta_kind,
        original_name: ids.original_title.clone().filter(|o| *o != name),
        year: ids.year.or(parsed.year),
        wikidata_id: None,
        tvmaze_id: None,
        imdb_id: Some(imdb),
        sources: vec![("name", "file"), ("year", "file"), ("imdb_id", "file")],
        ratings: Vec::new(),
        name,
    };
    let mut title_id = 0;
    store.with(&mut |s| {
        title_id = s.upsert_title(&info)?;
        Ok(())
    })?;
    assign(store, kind, root, title_id, files, "nfo_id")?;
    Ok(true)
}

fn match_group(
    catalog: &Catalog<'_>,
    store: &dyn StoreAccess,
    kind: LibraryKind,
    root: &Path,
    files: &[Pending],
) -> Result<bool, String> {
    if match_by_nfo(catalog, store, kind, root, files)? {
        return Ok(true);
    }
    let first = &files[0].rel_path;
    let mut names = vec![group_name(kind, first)];
    // S7 error class 5: when the folder says too little, a lone file's own name may say more.
    if files.len() == 1 && names[0] != file_name(first) {
        names.push(file_name(first).to_owned());
    }
    let mut last = None;
    let mut tried = Vec::new();
    for name in names {
        let parsed = matching::parse(&name);
        if tried.contains(&parsed) {
            continue;
        }
        let outcome = match kind {
            LibraryKind::Movie => catalog.match_movie(&parsed),
            LibraryKind::Series => catalog.match_series(&parsed),
            LibraryKind::Book | LibraryKind::Audiobook => return Ok(false),
        }
        .map_err(|e| e.to_string())?;
        tried.push(parsed);
        if let (true, Some(id)) = (outcome.decision.sure, outcome.decision.best.as_deref())
            && let Some(title_id) =
                import_title(catalog, store, kind, id).map_err(|e| e.to_string())?
        {
            assign(store, kind, root, title_id, files, outcome.decision.reason)?;
            return Ok(true);
        }
        last = Some(outcome);
    }
    let (reason, candidates) = match &last {
        Some(o) => (o.decision.reason, candidates_json(kind, &o.top)),
        None => ("no_title", "[]".to_owned()),
    };
    store.with(&mut |s| {
        for file in files {
            s.mark_unmatched(file.id, reason, &candidates)?;
        }
        Ok(())
    })?;
    Ok(false)
}

/// How well a title's name fits a normalised search text: the same (0), begins with it (1),
/// contains it as whole words (2), or matches in some other way (3).
fn name_rank(query: &str, title: &TitleSummary) -> u8 {
    let rank = |name: &str| {
        let name = format!(" {} ", matching::norm(name));
        match name.find(&format!(" {query} ")) {
            Some(0) if name.len() == query.len() + 2 => 0,
            Some(0) => 1,
            Some(_) => 2,
            None => 3,
        }
    };
    let original = title.original_name.as_deref().map_or(3, rank);
    rank(&title.name).min(original)
}

/// FTS5 expression for user input (D66): every word as a quoted prefix, all words required.
/// Quoting keeps operators and punctuation in the input from being read as query syntax.
fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Series imported before episode scores get their episode list fetched once; series
    /// already checked and films are left alone.
    #[test]
    fn backfill_fetches_episode_scores_once_per_old_series() {
        struct Episodes(std::sync::Mutex<Vec<String>>);
        impl crate::metadata::Http for Episodes {
            fn get_json(
                &self,
                url: &str,
                _: &[(&str, String)],
            ) -> Result<Option<serde_json::Value>, MetaError> {
                self.0.lock().unwrap().push(url.to_owned());
                Ok(Some(serde_json::json!([
                    {"id": 70, "season": 1, "number": 1, "name": "Pilot", "airdate": "2020-01-01",
                     "rating": {"average": 7.5}},
                    {"id": 71, "season": 1, "number": 2, "name": "Two", "airdate": "2020-01-08",
                     "rating": {"average": null}}
                ])))
            }
        }
        struct Locked(std::sync::Mutex<Store>);
        impl StoreAccess for Locked {
            fn with(
                &self,
                f: &mut dyn FnMut(&Store) -> Result<(), StoreError>,
            ) -> Result<(), String> {
                f(&self.0.lock().unwrap()).map_err(|e| e.to_string())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO title (id, kind, name, tvmaze_id, episodes_checked, created_at, updated_at) VALUES
                   (1, 'series', 'Old', 7, 0, 0, 0), (2, 'series', 'Checked', 8, 1, 0, 0),
                   (3, 'movie', 'Film', NULL, 0, 0, 0);
                 INSERT INTO episode (title_id, season, number, name) VALUES (1, 1, 1, 'Pilot');",
            )
            .unwrap();
        let store = Locked(std::sync::Mutex::new(store));
        let http = Episodes(std::sync::Mutex::new(Vec::new()));
        let catalog = Catalog::new(&http, "en");

        assert_eq!(backfill_episode_scores(&catalog, &store), Ok(1));
        assert_eq!(
            *http.0.lock().unwrap(),
            vec!["https://api.tvmaze.com/shows/7/episodes".to_owned()]
        );
        let scores: Vec<Option<f64>> = store
            .0
            .lock()
            .unwrap()
            .episodes(1)
            .unwrap()
            .iter()
            .map(|e| e.score)
            .collect();
        assert_eq!(scores, vec![Some(7.5), None]);
        assert_eq!(
            backfill_episode_scores(&catalog, &store),
            Ok(0),
            "only once"
        );
    }

    #[test]
    fn search_ignores_accents_and_matches_prefixes_of_both_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let conn = store.conn();
        let now = 0;
        conn.execute_batch(&format!(
            "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'L', 'movie', '/x', {now});
             INSERT INTO title (id, kind, name, original_name, year, created_at, updated_at) VALUES
               (1, 'movie', 'Die fabelhafte Welt der Amélie', 'Le Fabuleux Destin d''Amélie Poulain', 2001, 0, 0),
               (2, 'series', 'Dexter: Wiedererwachen', 'Dexter: Resurrection', 2025, 0, 0);
             INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id) VALUES
               (1, 'a.mkv', 1, 0, 0, 1), (1, 'b.mkv', 1, 0, 0, 2);"
        ))
        .unwrap();
        let all = PermissionSet {
            libraries: Libraries::All,
            ..PermissionSet::default()
        };
        let names = |q: &str| -> Vec<i64> {
            store
                .titles(&all, None, Some(q))
                .unwrap()
                .iter()
                .map(|t| t.id)
                .collect()
        };
        assert_eq!(names("amelie"), vec![1]);
        assert_eq!(names("Destin"), vec![1]);
        assert_eq!(names("dex resur"), vec![2]);
        assert_eq!(names("dexter \"OR* amelie"), Vec::<i64>::new());
        assert!(names("  ").len() == 2);
        conn.execute("UPDATE title SET name = 'Dexter' WHERE id = 2", [])
            .unwrap();
        assert_eq!(names("wiedererwachen"), Vec::<i64>::new());
        conn.execute("DELETE FROM media_file WHERE title_id = 1; ", [])
            .unwrap();
        conn.execute("DELETE FROM title WHERE id = 1", []).unwrap();
        assert_eq!(names("amelie"), Vec::<i64>::new());
    }

    /// #60: the best match first, every order with a fixed tie-breaker, years inclusive, and
    /// never a title outside the libraries or the age limit.
    #[test]
    fn the_library_search_sorts_and_narrows_by_year() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES
                    (1, 'A', 'movie', '/a', 0), (2, 'B', 'movie', '/b', 0);
                 INSERT INTO title (id, kind, name, original_name, year, created_at, updated_at) VALUES
                    (1, 'movie', 'A Harbor Tale', NULL, 2001, 50, 0),
                    (2, 'movie', 'Harbor', NULL, 2010, 10, 0),
                    (3, 'movie', 'Harbor Lights', NULL, NULL, 30, 0),
                    (4, 'movie', 'Harborough', NULL, 1990, 40, 0),
                    (5, 'movie', 'Am Kai', 'Harbor', 2001, 30, 0),
                    (6, 'movie', 'Harbor', NULL, 1980, 60, 0);
                 INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id)
                    SELECT CASE id WHEN 6 THEN 2 ELSE 1 END, id || '.mkv', 1, 0, 0, id FROM title;",
            )
            .unwrap();
        let mut rights = PermissionSet {
            libraries: Libraries::Only([1].into()),
            ..Default::default()
        };
        let ids = |rights: &PermissionSet, q: Option<&str>, [sort, from, to]: [&str; 3]| {
            let given = |v: &str| Some(v.to_owned());
            let filter = TitleFilter::parse(&given(sort), &given(from), &given(to)).unwrap();
            store
                .search_titles(rights, None, q, filter)
                .unwrap()
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        let q = Some("harbor");
        assert_eq!(ids(&rights, q, ["", "", ""]), [5, 2, 3, 1, 4], "relevance");
        assert_eq!(ids(&rights, None, ["", "", ""]), [1, 5, 2, 3, 4], "name");
        assert_eq!(ids(&rights, None, ["relevance", "", ""]), [1, 5, 2, 3, 4]);
        assert_eq!(ids(&rights, q, ["name", "", ""]), [1, 5, 2, 3, 4]);
        assert_eq!(ids(&rights, q, ["added", "", ""]), [1, 4, 5, 3, 2]);
        assert_eq!(ids(&rights, q, ["newest", "", ""]), [2, 1, 5, 4, 3]);
        assert_eq!(ids(&rights, q, ["oldest", "", ""]), [4, 1, 5, 2, 3]);
        assert_eq!(ids(&rights, q, ["name", "1990", "2001"]), [1, 5, 4]);
        rights.max_age = Some(12);
        for sort in ["relevance", "added", "newest", "oldest", "name"] {
            assert!(ids(&rights, q, [sort, "1900", ""]).is_empty(), "unrated");
        }
    }

    #[test]
    fn episode_names_must_fit_the_catalog_script_unless_an_nfo_gave_them() {
        let name = |nfo: Option<&str>, tvmaze: &str, lang: &str| {
            shown_episode_name(nfo.map(str::to_owned), Some(tvmaze.to_owned()), lang)
        };
        assert_eq!(name(None, "Дві сестри", "de"), None);
        assert_eq!(name(None, "Дві сестри", "en-US"), None);
        assert_eq!(
            name(None, "Zwei Schwestern", "de").as_deref(),
            Some("Zwei Schwestern")
        );
        assert_eq!(
            name(None, "Café Über 2: Œuvre", "de").as_deref(),
            Some("Café Über 2: Œuvre")
        );
        assert_eq!(
            name(None, "Folge 12 (東京)", "de").as_deref(),
            Some("Folge 12 (東京)")
        );
        assert_eq!(
            name(None, "Дві сестри", "uk").as_deref(),
            Some("Дві сестри")
        );
        assert_eq!(
            name(Some("Zwei"), "Дві сестри", "de").as_deref(),
            Some("Zwei")
        );
        assert_eq!(name(Some("Сестри"), "x", "de").as_deref(), Some("Сестри"));
        assert_eq!(shown_episode_name(None, None, "de"), None);
    }

    #[test]
    fn a_title_known_only_by_its_imdb_id_is_found_again_and_an_nfo_name_survives_reimport() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let info = |kind, imdb: &str, name: &str| TitleInfo {
            kind,
            name: name.into(),
            original_name: None,
            year: Some(2025),
            wikidata_id: None,
            tvmaze_id: None,
            imdb_id: Some(imdb.into()),
            sources: vec![("name", "file")],
            ratings: Vec::new(),
        };
        let first = store
            .upsert_title(&info(Kind::Movie, "tt1234567", "A"))
            .unwrap();
        assert_eq!(
            store
                .upsert_title(&info(Kind::Movie, "tt1234567", "B"))
                .unwrap(),
            first
        );
        assert_ne!(
            store
                .upsert_title(&info(Kind::Movie, "tt7654321", "C"))
                .unwrap(),
            first
        );
        // The same IMDb id on another kind is another title.
        assert_ne!(
            store
                .upsert_title(&info(Kind::Series, "tt1234567", "D"))
                .unwrap(),
            first
        );

        let show = store
            .upsert_title(&info(Kind::Series, "tt1111111", "S"))
            .unwrap();
        let episode = |name: &str| EpisodeInfo {
            season: 1,
            number: 1,
            name: Some(name.into()),
            airdate: None,
            tvmaze_id: Some(1),
            score: None,
        };
        store
            .replace_episodes(show, &[episode("Дві сестри")])
            .unwrap();
        let id = store.episode_id(show, 1, 1).unwrap().unwrap();
        assert_eq!(
            store.episodes(show).unwrap()[0].name,
            None,
            "default language en"
        );
        store.set_episode_nfo_name(id, "Two Sisters").unwrap();
        store.replace_episodes(show, &[episode("Сестри")]).unwrap();
        assert_eq!(
            store.episodes(show).unwrap()[0].name.as_deref(),
            Some("Two Sisters")
        );
    }

    #[test]
    fn groups_follow_folders() {
        use LibraryKind::*;
        assert_eq!(group_key(Movie, "Film (2020)/Film.mkv"), "Film (2020)");
        assert_eq!(group_key(Movie, "Film (2020).mkv"), "Film (2020).mkv");
        assert_eq!(
            group_key(Movie, "Action/Film (2020)/a.mkv"),
            "Action/Film (2020)"
        );
        assert_eq!(group_name(Movie, "Action/Film (2020)/a.mkv"), "Film (2020)");
        assert_eq!(group_key(Series, "Dark/Staffel 1/S01E01.mkv"), "Dark");
        assert_eq!(
            group_key(Series, "Dark.S01E01.mkv"),
            group_key(Series, "Dark.S01E02.German.mkv")
        );
    }

    /// A series whose files carry absolute episode numbers (Detective Conan) links each file to
    /// the N-th regular episode in the order the episodes aired (issue #84).
    #[test]
    fn absolute_numbering_links_files_by_airdate_and_leaves_specials_out() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Serien', 'series', '/s', 0);
                 INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                     VALUES (1, 'series', 'Detektiv Conan', 7, 0, 0);
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, match_state, title_id) VALUES
                     (1, 1, 'Detektiv Conan/Detektiv Conan - S01E001.mkv', 1, 0, 0, 'matched', 1),
                     (2, 1, 'Detektiv Conan/Detektiv Conan - S01E002.mkv', 1, 0, 0, 'matched', 1),
                     (3, 1, 'Detektiv Conan/Detektiv Conan - S01E003.mkv', 1, 0, 0, 'matched', 1);",
            )
            .unwrap();
        let episode = |season: u32, number: u32, airdate: &str| EpisodeInfo {
            season,
            number,
            name: None,
            airdate: Some(airdate.to_owned()),
            tvmaze_id: None,
            score: None,
        };
        // TVmaze counts the seasons by year. The special airs first and must not take a number;
        // the second regular episode aired before the first, so airdate order counts, not season
        // and number.
        store
            .replace_episodes(
                1,
                &[
                    EpisodeInfo {
                        season: 0,
                        number: 1,
                        name: Some("Special".into()),
                        airdate: Some("1995-12-01".into()),
                        tvmaze_id: None,
                        score: None,
                    },
                    episode(1996, 1, "1996-01-15"),
                    episode(1996, 2, "1996-01-08"),
                    episode(1996, 3, "1996-01-22"),
                    episode(1997, 1, "1997-01-06"),
                ],
            )
            .unwrap();
        let linked = |file: i64| -> Option<(u32, u32)> {
            store
                .conn()
                .query_row(
                    "SELECT e.season, e.number FROM media_file f JOIN episode e ON e.id = f.episode_id
                     WHERE f.id = ?1",
                    [file],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .unwrap()
        };
        assert_eq!(linked(1), Some((1996, 2)));
        assert_eq!(linked(2), Some((1996, 1)));
        assert_eq!(linked(3), Some((1996, 3)));
        assert_eq!(store.relink_episodes(1).unwrap(), 0, "nothing left to link");
        // A number no regular episode reaches stays unlinked.
        assert_eq!(
            store.episode_id(1, 1, 4).unwrap(),
            store.episode_id(1, 1997, 1).unwrap()
        );
        assert_eq!(store.episode_id(1, 1, 5).unwrap(), None);
    }

    /// Files whose season and number TVmaze knows keep them, so ordinary series are not remapped;
    /// a season TVmaze does not have and that is not a year stays without an episode.
    #[test]
    fn absolute_numbering_leaves_normal_and_unknown_seasons_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Serien', 'series', '/s', 0);
                 INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at) VALUES
                     (1, 'series', 'Serie', 7, 0, 0), (2, 'series', 'Andere', 8, 0, 0);
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, match_state, title_id) VALUES
                     (1, 1, 'Serie/Serie - S02E02.mkv', 1, 0, 0, 'matched', 1),
                     (2, 1, 'Serie/Serie - S03E01.mkv', 1, 0, 0, 'matched', 1),
                     (3, 1, 'Andere/Andere - S01E02.mkv', 1, 0, 0, 'matched', 2);",
            )
            .unwrap();
        let episode = |season: u32, number: u32, airdate: &str| EpisodeInfo {
            season,
            number,
            name: None,
            airdate: Some(airdate.to_owned()),
            tvmaze_id: None,
            score: None,
        };
        store
            .replace_episodes(
                1,
                &[
                    episode(1, 1, "2020-01-01"),
                    episode(1, 2, "2020-01-08"),
                    episode(2, 1, "2021-01-01"),
                    episode(2, 2, "2021-01-08"),
                ],
            )
            .unwrap();
        // A single file season that stays inside its TVmaze season is a normal series too.
        store
            .replace_episodes(
                2,
                &[
                    episode(1, 1, "2020-02-01"),
                    episode(1, 2, "2020-02-08"),
                    episode(1, 3, "2020-02-15"),
                    episode(2, 1, "2021-02-01"),
                ],
            )
            .unwrap();
        let linked = |file: i64| -> Option<(u32, u32)> {
            store
                .conn()
                .query_row(
                    "SELECT e.season, e.number FROM media_file f JOIN episode e ON e.id = f.episode_id
                     WHERE f.id = ?1",
                    [file],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .unwrap()
        };
        assert_eq!(
            linked(1),
            Some((2, 2)),
            "its own episode, not the 6th aired"
        );
        assert_eq!(linked(2), None, "season 3 is neither TVmaze's nor a year");
        assert_eq!(linked(3), Some((1, 2)));
        assert_eq!(
            store.episode_id(1, 2, 5).unwrap(),
            None,
            "no such episode and no absolute numbering"
        );
    }

    /// A single file resolves at import time, before the title holds any file: the group's own
    /// season and number are enough to recognise absolute numbering.
    #[test]
    fn absolute_numbering_resolves_before_the_first_file_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                     VALUES (1, 'series', 'Detektiv Conan', 7, 0, 0);",
            )
            .unwrap();
        let episode = |season: u32, number: u32, airdate: &str| EpisodeInfo {
            season,
            number,
            name: None,
            airdate: Some(airdate.to_owned()),
            tvmaze_id: None,
            score: None,
        };
        store
            .replace_episodes(
                1,
                &[
                    episode(1996, 1, "1996-01-08"),
                    episode(1996, 2, "1996-01-15"),
                    episode(1997, 1, "1997-01-06"),
                ],
            )
            .unwrap();
        let third = store.episode_id(1, 1997, 1).unwrap();
        assert!(third.is_some());
        assert_eq!(store.episode_id(1, 1, 3).unwrap(), third);
        assert_eq!(store.episode_id(1, 1, 4).unwrap(), None);
    }

    /// After the files of an absolute-numbered series are linked, the subscription sees what the
    /// library holds and wants only the episodes still missing (issue #84).
    #[test]
    fn a_healed_absolute_library_wants_only_the_episodes_it_misses() {
        use symmedia_domain::release;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Serien', 'series', '/s', 0);
                 INSERT INTO title (id, kind, name, tvmaze_id, episodes_checked, created_at, updated_at)
                     VALUES (1, 'series', 'Detektiv Conan', 7, 1, 0, 0);
                 INSERT INTO episode (id, title_id, season, number, airdate) VALUES
                     (1, 1, 1, 1, '2024-01-08'), (2, 1, 1, 2, '2024-01-15'),
                     (3, 1, 2, 1, '2025-01-06'), (4, 1, 2, 2, '2025-01-13'),
                     (5, 1, 2, 3, '2025-01-20');
                 INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, match_state, title_id) VALUES
                     (1, 1, 'Conan/Conan - S01E001.mkv', 1, 0, 0, 'matched', 1),
                     (2, 1, 'Conan/Conan - S01E002.mkv', 1, 0, 0, 'matched', 1),
                     (3, 1, 'Conan/Conan - S01E003.mkv', 1, 0, 0, 'matched', 1),
                     (4, 1, 'Conan/Conan - S01E004.mkv', 1, 0, 0, 'matched', 1);",
            )
            .unwrap();
        let before = store.series_episodes_held(7).unwrap();
        assert!(
            !before.lacks_aired() && !before.fills_gap(&release::parse("Conan.S02E03.720p")),
            "unplaced files keep a subscription from taking anything"
        );
        let episode = |season: u32, number: u32, airdate: &str| EpisodeInfo {
            season,
            number,
            name: None,
            airdate: Some(airdate.to_owned()),
            tvmaze_id: None,
            score: None,
        };
        store
            .replace_episodes(
                1,
                &[
                    episode(1, 1, "2024-01-08"),
                    episode(1, 2, "2024-01-15"),
                    episode(2, 1, "2025-01-06"),
                    episode(2, 2, "2025-01-13"),
                    episode(2, 3, "2025-01-20"),
                ],
            )
            .unwrap();
        let held = store.series_episodes_held(7).unwrap();
        assert!(held.lacks_aired(), "an aired episode is still missing");
        assert!(
            !held.fills_gap(&release::parse("Conan.S01E02.720p")),
            "a held episode is not fetched again"
        );
        assert!(
            !held.fills_gap(&release::parse("Conan.S01.720p")),
            "a held season is not fetched again"
        );
        assert!(held.fills_gap(&release::parse("Conan.S02E03.720p")));
    }

    #[test]
    fn titles_summary_matches_single_title_across_kinds_and_artwork() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES
                   (1, 'M', 'movie', '/m', 0),
                   (2, 'S', 'series', '/s', 0),
                   (3, 'B', 'book', '/b', 0),
                   (4, 'A', 'audiobook', '/a', 0);
                 INSERT INTO title (id, kind, name, year, authors, created_at, updated_at) VALUES
                   (1, 'movie', 'Film', 2020, '[]', 10, 10),
                   (2, 'series', 'Serie', 2021, '[]', 20, 20),
                   (3, 'book', 'Buch', 2022, '[\"Autorin\"]', 30, 30);
                 INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, match_state, title_id, book) VALUES
                   (1, 'film.mkv', 1, 0, 0, 'matched', 1, NULL),
                   (2, 's01e01.mkv', 1, 0, 0, 'matched', 2, NULL),
                   (2, 's01e02.mkv', 1, 0, 0, 'matched', 2, NULL),
                   (3, 'buch.epub', 1, 0, 0, 'matched', 3, '{\"format\":\"epub\"}'),
                   (4, 'buch.m4b', 1, 0, 0, 'matched', 3, '{\"format\":\"audiobook\"}');
                 INSERT INTO artwork (title_id, kind, source, path, mime, version, aspect, fetched_at) VALUES
                   (1, 'poster', 'tmdb', '/p1.jpg', 'image/jpeg', 'v1', 0.67, 0),
                   (1, 'backdrop', 'tmdb', '/b1.jpg', 'image/jpeg', 'vb1', NULL, 0),
                   (1, 'logo', 'local', '/l1.png', 'image/png', 'vl1', NULL, 0),
                   (2, 'poster', 'tvmaze', '/p2.jpg', 'image/jpeg', 'v2', 0.70, 0),
                   (3, 'poster', 'embedded', '/p3.jpg', 'image/jpeg', 'v3', 1.0, 0);",
            )
            .unwrap();
        let all = PermissionSet {
            libraries: Libraries::All,
            ..PermissionSet::default()
        };
        let list = store.titles(&all, None, None).unwrap();
        assert_eq!(list.len(), 3);
        for item in &list {
            let detail = store.title(item.id, &all).unwrap().unwrap();
            assert_eq!(item.file_count, detail.summary.file_count);
            assert_eq!(item.authors, detail.summary.authors);
            assert_eq!(item.formats, detail.summary.formats);
            assert_eq!(item.poster, detail.summary.poster);
            assert_eq!(item.poster_aspect, detail.summary.poster_aspect);
            assert_eq!(item.backdrop, detail.summary.backdrop);
            assert_eq!(item.logo, detail.summary.logo);
        }
        assert_eq!(list.iter().find(|t| t.id == 2).unwrap().file_count, 2);
        assert_eq!(
            list.iter().find(|t| t.id == 3).unwrap().formats,
            vec!["audiobook".to_owned(), "epub".to_owned()]
        );
        // Restricted scope hides other libraries while matching filtered lookup cleanly.
        let one = PermissionSet {
            libraries: Libraries::Only([1].into()),
            ..PermissionSet::default()
        };
        let sub = store.titles(&one, None, None).unwrap();
        assert_eq!(sub.len(), 1);
        assert_eq!(
            sub[0].poster.as_deref(),
            Some("/api/v1/titles/1/artwork/poster?v=v1")
        );
    }
}
