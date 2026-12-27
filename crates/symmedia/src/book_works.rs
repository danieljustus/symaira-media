//! Works with formats (Stufe 2 phase 2, D64): book and audiobook files become works.
//!
//! The scan already read what each file says about itself (`books::BookMeta`). A match run of a
//! book or audiobook library groups those files into works without any network: same title and
//! same first author make the same work, across both kinds, so an e-book and an audiobook of one
//! book become one title with two formats. A multi-file audiobook in one folder is one format.
//! Afterwards the open sources are asked once per work (`Catalog::match_book`); a sure answer
//! adds the Wikidata and Open Library ids, the name in the server language and the year, and two
//! local works that turn out to be the same are merged. An unsure or missing answer changes
//! nothing.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{OptionalExtension, params};
use symmedia_domain::matching;

use crate::auth;
use crate::books::{BookMeta, Format};
use crate::catalog::MatchReport;
use crate::library::LibraryKind;
use crate::metadata::{BookInfo, Catalog};
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Works looked up per match run; the rest follows with the next run (scan, folder watch, retry).
const LOOKUPS_PER_RUN: usize = 25;

/// A work to ask the open sources about: id, name, authors and an ISBN of any of its files.
type Lookup = (i64, String, Vec<String>, Option<String>);

/// A book file waiting for its work.
#[derive(Clone, Debug)]
pub struct PendingBook {
    pub id: i64,
    pub rel_path: String,
    pub meta: BookMeta,
}

/// The files that together are one format of one work.
#[derive(Clone, Debug, PartialEq)]
struct Item {
    files: Vec<i64>,
    title: String,
    authors: Vec<String>,
    /// Folder of a multi-file audiobook, to join files added later to the same work.
    folder: Option<String>,
}

/// Identity of a work from local data: normalized title plus the first author's name tokens
/// in any order (`Kafka, Franz` and `Franz Kafka` meet).
pub fn work_key(title: &str, authors: &[String]) -> String {
    let author: BTreeSet<String> = authors
        .first()
        .map(|a| {
            matching::norm(a)
                .split_whitespace()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    format!(
        "{}|{}",
        matching::norm(title),
        author.into_iter().collect::<Vec<_>>().join(" ")
    )
}

fn parent(rel_path: &str) -> Option<&str> {
    rel_path.rsplit_once('/').map(|(dir, _)| dir)
}

/// Groups pending files into items. Audiobook files that share a folder are one item; when
/// their own titles differ (one per part), the folder names the book.
fn items(kind: LibraryKind, pending: Vec<PendingBook>) -> Vec<Item> {
    let mut out = Vec::new();
    let mut folders: BTreeMap<String, Vec<PendingBook>> = BTreeMap::new();
    for file in pending {
        match (kind, parent(&file.rel_path)) {
            (LibraryKind::Audiobook, Some(dir)) => {
                folders.entry(dir.to_owned()).or_default().push(file)
            }
            _ => out.push(Item {
                files: vec![file.id],
                title: file.meta.title.clone().unwrap_or_default(),
                authors: file.meta.authors.clone(),
                folder: None,
            }),
        }
    }
    for (dir, files) in folders {
        let titles: BTreeSet<&str> = files
            .iter()
            .filter_map(|f| f.meta.title.as_deref())
            .collect();
        let title = match titles.iter().next() {
            Some(t) if titles.len() == 1 => (*t).to_owned(),
            _ => crate::books::folder_title(&files[0].rel_path).unwrap_or_default(),
        };
        let authors = files
            .iter()
            .find(|f| !f.meta.authors.is_empty())
            .map(|f| f.meta.authors.clone())
            .unwrap_or_default();
        out.push(Item {
            files: files.iter().map(|f| f.id).collect(),
            title,
            authors,
            folder: Some(dir),
        });
    }
    out.retain(|i| !i.title.trim().is_empty());
    out
}

impl Store {
    /// Unmatched book files of a library with what they say about themselves.
    pub fn pending_books(
        &self,
        library_id: i64,
        again: bool,
    ) -> Result<Vec<PendingBook>, StoreError> {
        let mut sql = String::from(
            "SELECT id, rel_path, book FROM media_file WHERE library_id = ?1
             AND match_state = 'unmatched' AND probe_error IS NULL AND book IS NOT NULL",
        );
        if !again {
            sql.push_str(" AND match_checked_at IS NULL");
        }
        sql.push_str(" ORDER BY rel_path");
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([library_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, rel_path, book) = row?;
            if let Ok(meta) = serde_json::from_str(&book) {
                out.push(PendingBook { id, rel_path, meta });
            }
        }
        Ok(out)
    }

    /// Book works by their local identity (name and original name both count).
    fn book_work_keys(&self) -> Result<BTreeMap<String, i64>, StoreError> {
        let mut stmt = self
            .conn()
            .prepare("SELECT id, name, original_name, authors FROM title WHERE kind = 'book'")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut keys = BTreeMap::new();
        for row in rows {
            let (id, name, original, authors) = row?;
            let authors: Vec<String> = serde_json::from_str(&authors).unwrap_or_default();
            for n in std::iter::once(name).chain(original) {
                keys.entry(work_key(&n, &authors)).or_insert(id);
            }
        }
        Ok(keys)
    }

    /// The work of an already matched file in the same audiobook folder.
    fn folder_work(&self, library_id: i64, folder: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT title_id FROM media_file WHERE library_id = ?1 AND title_id IS NOT NULL
                 AND rel_path LIKE ?2 ESCAPE '\\' AND instr(substr(rel_path, length(?3) + 2), '/') = 0
                 LIMIT 1",
                params![library_id, format!("{}/%", like_escape(folder)), folder],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Works named after a folder the server made up (`Importiert`, `Unbekannt`) before the
    /// files were read better: they take the name and authors their file says now. The work
    /// stays the same title, so reading progress, notes and marks stay with it; a name or
    /// authors from the open sources or a person are never touched.
    fn rename_placeholder_works(&self, library_id: i64) -> Result<usize, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT t.id, t.name, t.authors, f.book FROM title t
             JOIN media_file f ON f.title_id = t.id AND f.library_id = ?1 AND f.book IS NOT NULL
             WHERE t.kind = 'book' AND t.wikidata_id IS NULL
             AND NOT EXISTS (SELECT 1 FROM field_source s WHERE s.title_id = t.id
                             AND s.field IN ('name', 'authors') AND s.source <> 'file')
             ORDER BY t.id, f.rel_path",
        )?;
        let rows = stmt.query_map([library_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut renames: BTreeMap<i64, (String, Vec<String>)> = BTreeMap::new();
        for row in rows {
            let (id, name, authors, book) = row?;
            let authors: Vec<String> = serde_json::from_str(&authors).unwrap_or_default();
            let bad_name = crate::books::is_placeholder_folder(&name);
            let bad_authors = authors
                .iter()
                .any(|a| crate::books::is_placeholder_folder(a));
            if !(bad_name || bad_authors) || renames.contains_key(&id) {
                continue;
            }
            let Ok(meta) = serde_json::from_str::<BookMeta>(&book) else {
                continue;
            };
            let Some(title) = meta
                .title
                .filter(|t| !t.trim().is_empty() && !crate::books::is_placeholder_folder(t))
            else {
                continue;
            };
            let name = if bad_name { title } else { name };
            let authors = if bad_authors { meta.authors } else { authors };
            renames.insert(id, (name, authors));
        }
        let now = auth::now();
        for (id, (name, authors)) in &renames {
            // Asked again at the open sources under the real name.
            self.conn().execute(
                "UPDATE title SET name = ?2, authors = ?3, looked_up_at = NULL, updated_at = ?4
                 WHERE id = ?1",
                params![id, name, serde_json::to_string(authors)?, now],
            )?;
        }
        Ok(renames.len())
    }

    pub(crate) fn create_book_work(
        &self,
        name: &str,
        authors: &[String],
    ) -> Result<i64, StoreError> {
        let now = auth::now();
        let tx = self.conn().unchecked_transaction()?;
        tx.execute(
            "INSERT INTO title (kind, name, authors, created_at, updated_at)
             VALUES ('book', ?1, ?2, ?3, ?3)",
            params![name, serde_json::to_string(authors)?, now],
        )?;
        let id = tx.last_insert_rowid();
        for field in ["name", "authors"] {
            tx.execute(
                "INSERT INTO field_source (title_id, field, source, fetched_at) VALUES (?1, ?2, 'file', ?3)",
                params![id, field, now],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Works of a library not yet asked about at the open sources, with title, authors and an
    /// ISBN from any of their files.
    fn works_to_look_up(&self, library_id: i64, limit: usize) -> Result<Vec<Lookup>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT t.id, t.name, t.authors,
                    (SELECT json_extract(g.book, '$.isbn') FROM media_file g
                     WHERE g.title_id = t.id AND json_extract(g.book, '$.isbn') IS NOT NULL LIMIT 1)
             FROM title t WHERE t.kind = 'book' AND t.looked_up_at IS NULL
             AND EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id AND f.library_id = ?1)
             ORDER BY t.id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![library_id, limit as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Writes what the open sources said. A work that already has these ids is the same work:
    /// this one is merged into it. Returns the surviving title.
    pub fn apply_book_info(
        &self,
        title_id: i64,
        info: Option<&BookInfo>,
    ) -> Result<i64, StoreError> {
        let now = auth::now();
        let Some(info) = info else {
            self.conn().execute(
                "UPDATE title SET looked_up_at = ?2 WHERE id = ?1",
                params![title_id, now],
            )?;
            return Ok(title_id);
        };
        let other: Option<i64> = self
            .conn()
            .query_row(
                "SELECT id FROM title WHERE id <> ?1 AND kind = 'book'
                 AND ((?2 IS NOT NULL AND wikidata_id = ?2) OR (?3 IS NOT NULL AND openlibrary_id = ?3))",
                params![title_id, info.wikidata_id, info.openlibrary_id],
                |r| r.get(0),
            )
            .optional()?;
        let target = match other {
            Some(into) => {
                self.merge_titles(title_id, into)?;
                into
            }
            None => title_id,
        };
        let tx = self.conn().unchecked_transaction()?;
        tx.execute(
            "UPDATE title SET wikidata_id = COALESCE(wikidata_id, ?2),
                openlibrary_id = COALESCE(openlibrary_id, ?3), name = COALESCE(?4, name),
                original_name = CASE WHEN ?4 IS NOT NULL AND ?4 <> name THEN COALESCE(?5, name)
                                     ELSE COALESCE(?5, original_name) END,
                year = COALESCE(?6, year), looked_up_at = ?7, updated_at = ?7
             WHERE id = ?1",
            params![
                target,
                info.wikidata_id,
                info.openlibrary_id,
                info.name,
                info.original_name,
                info.year,
                now
            ],
        )?;
        let fields: &[(&str, bool, &str)] = &[
            ("name", info.name.is_some(), "wikidata"),
            ("year", info.year.is_some(), "wikidata"),
            ("wikidata_id", info.wikidata_id.is_some(), "wikidata"),
            (
                "openlibrary_id",
                info.openlibrary_id.is_some(),
                "openlibrary",
            ),
        ];
        for (field, set, source) in fields {
            if *set {
                tx.execute(
                    "INSERT INTO field_source (title_id, field, source, fetched_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (title_id, field) DO UPDATE SET source = excluded.source, fetched_at = excluded.fetched_at",
                    params![target, field, source, now],
                )?;
            }
        }
        tx.commit()?;
        Ok(target)
    }

    /// Moves everything of title `from` to title `into` and removes `from`. Marks a profile set
    /// on both stay once (the target's win).
    pub fn merge_titles(&self, from: i64, into: i64) -> Result<(), StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        for sql in [
            "UPDATE media_file SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE view_event SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE OR IGNORE title_stars SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE OR IGNORE title_review SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE OR IGNORE watchlist SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE OR IGNORE book_progress SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE book_annotation SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE OR IGNORE title_rating SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE wanted SET title_id = ?2 WHERE title_id = ?1",
            "UPDATE trash_item SET title_id = ?2 WHERE title_id = ?1",
        ] {
            tx.execute(sql, params![from, into])?;
        }
        tx.execute("DELETE FROM title WHERE id = ?1", [from])?;
        tx.commit()?;
        Ok(())
    }
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Match run of a book or audiobook library: local grouping, then the open sources.
pub fn run(state: &AppState, library_id: i64, kind: LibraryKind, again: bool) -> MatchReport {
    let mut report = MatchReport::default();
    let grouped = state.with_store(|s| -> Result<(usize, usize, usize), StoreError> {
        s.rename_placeholder_works(library_id)?;
        let pending = s.pending_books(library_id, again)?;
        let total = pending.len();
        let items = items(kind, pending);
        let mut keys = s.book_work_keys()?;
        let mut matched = 0;
        for item in &items {
            let key = work_key(&item.title, &item.authors);
            let existing = match &item.folder {
                Some(dir) => s.folder_work(library_id, dir)?,
                None => None,
            }
            .or_else(|| keys.get(&key).copied());
            let title_id = match existing {
                Some(id) => id,
                None => {
                    let id = s.create_book_work(&item.title, &item.authors)?;
                    keys.insert(key, id);
                    id
                }
            };
            for file in &item.files {
                s.assign_file(*file, title_id, None, "book_metadata")?;
            }
            matched += item.files.len();
        }
        Ok((items.len(), matched, total.saturating_sub(matched)))
    });
    match grouped {
        Ok(Ok((groups, matched, unmatched))) => {
            report.groups = groups;
            report.matched_files = matched;
            report.unmatched_files = unmatched;
        }
        _ => {
            report.error = Some("store unavailable".into());
            return report;
        }
    }
    if let Err(e) = look_up(state, library_id) {
        report.error = Some(e);
    }
    report
}

/// Asks the open sources about works of the library not asked yet. A failing source stops
/// the run; the works stay unasked and the job retries.
fn look_up(state: &AppState, library_id: i64) -> Result<(), String> {
    let language = state
        .with_store(|s| s.language())
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| "en".into());
    let catalog = Catalog::new(state.metadata(), &language);
    let works = state
        .with_store(|s| s.works_to_look_up(library_id, LOOKUPS_PER_RUN))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    for (id, name, authors, isbn) in works {
        let info = catalog
            .match_book(&name, &authors, isbn.as_deref())
            .map_err(|e| e.to_string())?;
        state
            .with_store(|s| s.apply_book_info(id, info.as_ref()))
            .map_err(|e| e.message().to_owned())?
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Formats of a work for the title page: one entry per format with its files in order.
#[derive(Clone, Debug, serde::Serialize)]
pub struct WorkFormat {
    pub format: Format,
    pub files: Vec<i64>,
    /// Sum over the files; audiobooks only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    pub chapters: Vec<FormatChapter>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub drm: bool,
}

/// A chapter of a format: which file, and where inside it.
#[derive(Clone, Debug, serde::Serialize)]
pub struct FormatChapter {
    pub title: String,
    pub file_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    /// Audiobooks: start within the file and within the whole format.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
    /// E-books: depth in the contents (0 at the top, left out); the book page lists the top.
    #[serde(skip_serializing_if = "crate::books::is_top")]
    pub level: u8,
}

/// Formats from the title's files (already in format, track and path order). An e-book in two
/// files (EPUB and PDF) is listed once per file, since each reads on its own; a multi-file
/// audiobook is one format whose chapters are its files when they have no chapter marks.
pub fn formats(files: &[crate::catalog::TitleFile]) -> Vec<WorkFormat> {
    let mut out: Vec<WorkFormat> = Vec::new();
    let mut audio: Option<WorkFormat> = None;
    for file in files {
        let Some(book) = &file.book else { continue };
        match book.format {
            Format::Ebook => out.push(WorkFormat {
                format: Format::Ebook,
                files: vec![file.id],
                duration: None,
                chapters: book
                    .chapters
                    .iter()
                    .map(|c| FormatChapter {
                        title: c.title.clone(),
                        file_id: file.id,
                        href: c.href.clone(),
                        start: None,
                        offset: None,
                        level: c.level,
                    })
                    .collect(),
                drm: book.drm,
            }),
            Format::Audiobook => {
                let f = audio.get_or_insert_with(|| WorkFormat {
                    format: Format::Audiobook,
                    files: Vec::new(),
                    duration: Some(0.0),
                    chapters: Vec::new(),
                    drm: false,
                });
                let offset = f.duration.unwrap_or(0.0);
                f.files.push(file.id);
                if book.chapters.is_empty() {
                    f.chapters.push(FormatChapter {
                        title: book
                            .track
                            .map(|t| (t % 1000).to_string())
                            .unwrap_or_else(|| (f.files.len()).to_string()),
                        file_id: file.id,
                        href: None,
                        start: Some(0.0),
                        offset: Some(offset),
                        level: 0,
                    });
                } else {
                    for c in &book.chapters {
                        let start = c.start.unwrap_or(0.0);
                        f.chapters.push(FormatChapter {
                            title: c.title.clone(),
                            file_id: file.id,
                            href: None,
                            start: Some(start),
                            offset: Some(offset + start),
                            level: 0,
                        });
                    }
                }
                f.duration = Some(offset + file.duration.unwrap_or(0.0));
            }
        }
    }
    out.extend(audio);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(id: i64, rel: &str, title: Option<&str>, authors: &[&str]) -> PendingBook {
        PendingBook {
            id,
            rel_path: rel.into(),
            meta: BookMeta {
                format: Format::Audiobook,
                title: title.map(str::to_owned),
                authors: authors.iter().map(|a| (*a).to_owned()).collect(),
                language: None,
                isbn: None,
                chapters: Vec::new(),
                drm: false,
                track: None,
                source: "embedded".into(),
            },
        }
    }

    /// Phase 2 acceptance with real recorded Wikidata and Open Library answers: an e-book and an
    /// audiobook of the same book become one work with two formats and the Wikidata name, year
    /// and ids; a PDF named differently but with an ISBN of the same work is merged into it;
    /// an unknown book stays a local work; kids profiles see no book without an age.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn works_with_formats_from_real_files_and_sources() {
        run_works_scenario(std::sync::Arc::new(
            crate::metadata::recorded::Recorded::from_fixture(include_str!(
                "../tests/fixtures/books_recorded.json"
            )),
        ))
        .await;
    }

    /// Records `tests/fixtures/books_recorded.json` live (needs network):
    /// `cargo test -p symmedia --lib record_books_fixture -- --ignored`.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn record_books_fixture() {
        let http = std::sync::Arc::new(crate::metadata::recorded::Recording::default());
        run_works_scenario(http.clone()).await;
        http.write(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/books_recorded.json"),
            "live Wikidata and Open Library answers for book_works::tests, recorded by record_books_fixture",
        );
    }

    async fn run_works_scenario(http: std::sync::Arc<dyn crate::metadata::Http>) {
        use crate::server::router;
        use crate::server::testing::*;
        use serde_json::{Value, json};
        let write = |root: &std::path::Path, rel: &str, bytes: &[u8]| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let (_dir, state) = state();
        let state = state.with_ffprobe("ffprobe".into()).with_metadata(http);
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (status, _) = send(
            &app,
            request(
                "PATCH",
                "/api/v1/settings",
                Some(&owner),
                json!({"language": "de"}),
            ),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
        let media = tempfile::tempdir().unwrap();
        let books = media.path().join("Bücher");
        let audio = media.path().join("Hörbücher");
        write(
            &books,
            "Franz Kafka/Die Verwandlung/Die Verwandlung.epub",
            include_bytes!("../tests/fixtures/verwandlung.epub"),
        );
        // Calibre layout: the sidecar names the book and its ISBN (Reclam, Der Proceß).
        write(
            &books,
            "Franz Kafka/Der Process (7)/Der Process.pdf",
            b"%PDF-1.4\n",
        );
        write(
            &books,
            "Franz Kafka/Der Process (7)/metadata.opf",
            r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Der Process</dc:title><dc:creator>Franz Kafka</dc:creator><dc:identifier scheme="ISBN">9783150096765</dc:identifier></metadata></package>"#
                .as_bytes(),
        );
        write(
            &books,
            "Franz Kafka/Der Proceß/Der Proceß.pdf",
            b"%PDF-1.4\n",
        );
        write(
            &books,
            "Niemand Bekanntes/Ein Buch das es nicht gibt/buch.pdf",
            b"%PDF-1.4\n",
        );
        write(
            &audio,
            "Franz Kafka/Die Verwandlung/Die Verwandlung.m4b",
            include_bytes!("../tests/fixtures/verwandlung.m4b"),
        );
        let mut ids = Vec::new();
        for (name, kind, path) in [
            ("Bücher", "book", &books),
            ("Hörbücher", "audiobook", &audio),
        ] {
            let (_, created) = send(
                &app,
                request(
                    "POST",
                    "/api/v1/libraries",
                    Some(&owner),
                    json!({"name": name, "kind": kind, "path": path}),
                ),
            )
            .await;
            ids.push(created["id"].as_i64().unwrap());
        }
        for id in &ids {
            scan(&app, &state, &owner, *id).await;
        }
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null),
        )
        .await;
        let titles = list["titles"].as_array().unwrap();
        let summary: Vec<(String, Value, Value)> = titles
            .iter()
            .map(|t| {
                (
                    t["name"].as_str().unwrap().to_owned(),
                    t["formats"].clone(),
                    t["file_count"].clone(),
                )
            })
            .collect();
        assert_eq!(summary.len(), 3, "{summary:?}");
        let verwandlung = titles
            .iter()
            .find(|t| t["name"] == "Die Verwandlung")
            .unwrap();
        assert_eq!(verwandlung["formats"], json!(["audiobook", "ebook"]));
        assert_eq!(verwandlung["year"], 1915);
        assert_eq!(verwandlung["authors"], json!(["Franz Kafka"]));
        let process = titles
            .iter()
            .find(|t| t["name"].as_str().unwrap().starts_with("Der Proce"))
            .unwrap();
        assert_eq!(
            process["file_count"], 2,
            "ISBN and name lead to the same work: {summary:?}"
        );
        let unknown = titles
            .iter()
            .find(|t| t["name"] == "Ein Buch das es nicht gibt")
            .unwrap();
        assert_eq!(unknown["year"], Value::Null);

        let id = verwandlung["id"].as_i64().unwrap();
        let (_, detail) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/titles/{id}"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(detail["title"]["wikidata_id"], "Q184222");
        assert_eq!(detail["title"]["openlibrary_id"], "OL498556W");
        let formats = detail["formats"].as_array().unwrap();
        assert_eq!(formats[0]["format"], "ebook");
        assert_eq!(formats[0]["chapters"][1]["title"], "I.");
        assert_eq!(formats[1]["format"], "audiobook");
        assert_eq!(formats[1]["chapters"][2]["offset"], 8.0);
        assert!((formats[1]["duration"].as_f64().unwrap() - 12.0).abs() < 0.2);

        // A rescan finds nothing new and asks the sources nothing again.
        let kids = symmedia_domain::permissions::PermissionSet {
            libraries: symmedia_domain::permissions::Libraries::All,
            max_age: Some(12),
            ..Default::default()
        };
        let seen = state
            .with_store(|s| s.titles(&kids, Some("book"), None))
            .unwrap()
            .unwrap();
        assert!(
            seen.is_empty(),
            "books without an age stay hidden in kids profiles"
        );
    }

    /// Calibre library (`Author/Title (id)/book.epub` + `metadata.opf` + `cover.jpg`) added as a
    /// book library: the sidecar names the work, authors and ISBN (it wins over the EPUB's own
    /// title); a book without sidecar falls back to the folder name without Calibre's ` (id)`.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn calibre_library_folder_scans_to_works() {
        use crate::server::router;
        use crate::server::testing::*;
        use serde_json::{Value, json};
        let calibre = tempfile::tempdir().unwrap();
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let book = "Franz Kafka/Die Verwandlung (123)";
        let target = calibre.path().join(book);
        std::fs::create_dir_all(&target).unwrap();
        for name in ["metadata.opf", "cover.jpg"] {
            std::fs::copy(
                fixtures.join("calibre").join(book).join(name),
                target.join(name),
            )
            .unwrap();
        }
        std::fs::copy(
            fixtures.join("verwandlung.epub"),
            target.join("Die Verwandlung - Franz Kafka.epub"),
        )
        .unwrap();
        let bare = calibre.path().join("Thomas Mann/Buddenbrooks (12)");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(bare.join("Buddenbrooks - Thomas Mann.pdf"), b"%PDF-1.4\n").unwrap();

        let (_dir, state) = state();
        let state = state.with_ffprobe("ffprobe".into());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (_, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Calibre", "kind": "book", "path": calibre.path()}),
            ),
        )
        .await;
        scan(&app, &state, &owner, created["id"].as_i64().unwrap()).await;
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null),
        )
        .await;
        let mut got: Vec<(String, Value)> = list["titles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["name"].as_str().unwrap().to_owned(), t["authors"].clone()))
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            got,
            vec![
                ("Buddenbrooks".to_owned(), json!(["Thomas Mann"])),
                (
                    "Die Verwandlung (Reclam)".to_owned(),
                    json!(["Franz Kafka"])
                ),
            ]
        );
        let isbn: String = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT json_extract(book, '$.isbn') FROM media_file WHERE rel_path LIKE '%.epub'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(isbn, "9783150096765");
    }

    /// A PDF added before its info dictionary was read became a work called "Importiert"
    /// (TestFlight feedback ACK0jS2CnHCWhk10kPX4XhA). The next scan reads it again and the same
    /// work takes the file's name, so its reading progress stays.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_named_after_a_placeholder_folder_takes_the_files_name() {
        use crate::server::router;
        use crate::server::testing::*;
        use serde_json::{Value, json};
        let books = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(books.path().join("Importiert")).unwrap();
        std::fs::write(
            books.path().join("Importiert/handbuch.pdf"),
            b"%PDF-1.4\n1 0 obj\n<< /Title (CPRE Foundation Level) /Author (Stan) >>\nendobj\ntrailer\n<< /Info 1 0 R >>\n%%EOF\n",
        )
        .unwrap();
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let (_, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Bücher", "kind": "book", "path": books.path()}),
            ),
        )
        .await;
        let library = created["id"].as_i64().unwrap();
        scan(&app, &state, &owner, library).await;
        // The state an older server left: file and work named after the folder, progress kept.
        let title: i64 = state
            .with_store(|s| {
                s.conn().execute_batch(
                    "UPDATE title SET name = 'Importiert', authors = '[]', looked_up_at = 1;
                     UPDATE media_file SET book = json_set(book, '$.title', 'Importiert', '$.source', 'folder');
                     INSERT INTO book_progress (profile_id, title_id, format, file_id, locator, chapter, fraction, finished, updated_at)
                         SELECT 1, title_id, 'ebook', id, '{}', 0, 0.4, 0, 0 FROM media_file;",
                )?;
                s.conn()
                    .query_row("SELECT title_id FROM media_file", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        scan(&app, &state, &owner, library).await;
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null),
        )
        .await;
        let titles = list["titles"].as_array().unwrap();
        assert_eq!(titles.len(), 1, "{list}");
        assert_eq!(titles[0]["id"], title, "the same work");
        assert_eq!(titles[0]["name"], "CPRE Foundation Level");
        let progress: f64 = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT fraction FROM book_progress WHERE title_id = ?1",
                    [title],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(progress, 0.4);
    }

    /// Two local works the sources call the same are merged; marks move, files move, and a
    /// mark both had stays once.
    #[test]
    fn same_ids_merge_works() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .execute_batch(
                "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                     VALUES (1, 'A', 'owner', 'x', 'active', '{}', 0);
                 INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'A');
                 INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'B', 'book', '/b', 0);",
            )
            .unwrap();
        let a = store
            .create_book_work("Der Proceß", &["Franz Kafka".into()])
            .unwrap();
        let b = store
            .create_book_work("Der Prozess", &["Kafka".into()])
            .unwrap();
        store
            .conn()
            .execute_batch(&format!(
                "INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id)
                     VALUES (1, 'a.epub', 1, 0, 0, {a}), (1, 'b.pdf', 1, 0, 0, {b});
                 INSERT INTO watchlist (profile_id, title_id, added_at) VALUES (1, {a}, 0), (1, {b}, 0);
                 INSERT INTO title_stars (profile_id, title_id, stars, updated_at) VALUES (1, {b}, 4, 0);"
            ))
            .unwrap();
        let info = BookInfo {
            wikidata_id: Some("Q36097".into()),
            openlibrary_id: Some("OL498463W".into()),
            name: Some("Der Process".into()),
            original_name: None,
            year: Some(1925),
        };
        assert_eq!(store.apply_book_info(a, Some(&info)).unwrap(), a);
        assert_eq!(store.apply_book_info(b, Some(&info)).unwrap(), a);
        let count = |sql: &str| -> i64 { store.conn().query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM title"), 1);
        assert_eq!(
            count(&format!(
                "SELECT COUNT(*) FROM media_file WHERE title_id = {a}"
            )),
            2
        );
        assert_eq!(count("SELECT COUNT(*) FROM watchlist"), 1);
        assert_eq!(
            count(&format!(
                "SELECT CAST(stars AS INTEGER) FROM title_stars WHERE title_id = {a}"
            )),
            4
        );
        let (name, original, year): (String, Option<String>, i64) = store
            .conn()
            .query_row("SELECT name, original_name, year FROM title", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(
            (name.as_str(), original.as_deref(), year),
            ("Der Process", Some("Der Proceß"), 1925)
        );
    }

    #[test]
    fn keys_ignore_author_order_and_accents() {
        assert_eq!(
            work_key("Die Verwandlung", &["Franz Kafka".into()]),
            work_key("die verwandlung", &["Kafka, Franz".into()])
        );
        assert_ne!(
            work_key("Die Verwandlung", &["Franz Kafka".into()]),
            work_key("Die Verwandlung", &["Johann Gottfried Herder".into()])
        );
    }

    #[test]
    fn audiobook_folders_are_one_item_named_by_the_folder_when_parts_differ() {
        let list = items(
            LibraryKind::Audiobook,
            vec![
                pending(
                    1,
                    "Fontane/Effi Briest/01.mp3",
                    Some("Kapitel 1"),
                    &["Fontane"],
                ),
                pending(2, "Fontane/Effi Briest/02.mp3", Some("Kapitel 2"), &[]),
                pending(
                    3,
                    "Kafka/Die Verwandlung/1.mp3",
                    Some("Die Verwandlung"),
                    &["Kafka"],
                ),
                pending(
                    4,
                    "Kafka/Die Verwandlung/2.mp3",
                    Some("Die Verwandlung"),
                    &["Kafka"],
                ),
                pending(5, "Einzeln.m4b", Some("Einzeln"), &["X"]),
            ],
        );
        let summary: Vec<(Vec<i64>, &str, Vec<String>)> = list
            .iter()
            .map(|i| (i.files.clone(), i.title.as_str(), i.authors.clone()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (vec![5], "Einzeln", vec!["X".to_owned()]),
                (vec![1, 2], "Effi Briest", vec!["Fontane".to_owned()]),
                (vec![3, 4], "Die Verwandlung", vec!["Kafka".to_owned()]),
            ]
        );
    }

    #[test]
    fn people_match_by_name_tokens() {
        use crate::metadata::same_person;
        assert!(same_person("Kafka, Franz", "Franz Kafka"));
        assert!(same_person("Kafka", "Franz Kafka"));
        assert!(!same_person("Thomas Mann", "Heinrich Mann"));
        assert!(!same_person("Li", "Li Bai"), "too short to say");
    }

    #[test]
    fn merge_titles_preserves_book_annotations() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let account = store
            .create_account(
                "Daniel",
                crate::accounts::AccountKind::Owner,
                "hash",
                &symmedia_domain::permissions::PermissionSet::default(),
            )
            .unwrap();
        let profile = store.list_profiles(account).unwrap()[0].id;
        let from = store.create_book_work("Work A", &["Kafka".into()]).unwrap();
        let into = store.create_book_work("Work B", &["Kafka".into()]).unwrap();
        let note = crate::annotations::Annotation {
            id: "11111111-2222-3333-4444-555555555555".into(),
            file_id: None,
            kind: "highlight".into(),
            locator: serde_json::json!({"spine": 0}),
            quote: Some("Als Gregor Samsa".into()),
            note: Some("Important passage".into()),
            color: Some("yellow".into()),
            chapter: Some(0),
            created_at: 100,
            updated_at: 100,
            deleted: false,
        };
        store.save_book_annotation(profile, from, &note).unwrap();
        store.merge_titles(from, into).unwrap();
        let preserved = store.book_annotations(profile, into).unwrap();
        assert_eq!(preserved.len(), 1);
        assert_eq!(preserved[0].id, note.id);
        assert_eq!(preserved[0].note.as_deref(), Some("Important passage"));
    }
}
