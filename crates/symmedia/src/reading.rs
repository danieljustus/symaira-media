//! Reading and listening (Stufe 2 phase 3, R27, R28, D65).
//!
//! `POST /api/v1/files/{id}/open` hands out a token for one book file (like playback): the file
//! itself under `/api/v1/book/{token}/file` with byte ranges (PDF, audio, the EPUB archive) and,
//! for EPUB, every document of the archive under `/api/v1/book/{token}/epub/{path}`. Documents go
//! out with a `sandbox` content security policy: no script of a book ever runs, but the reader
//! page of the same origin may style and measure the frame. Progress is kept per profile, work
//! and format; between e-book and audiobook the server offers "continue from chapter n" only
//! when the chapters fit (D65).

use std::io::Read;
use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::matching;
use symmedia_domain::permissions::{Permission, PermissionSet};

use crate::access::SessionToken;
use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::book_works::{self, WorkFormat};
use crate::books::{BookMeta, Format};
use crate::library::library_scope;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Book tokens nobody used for this long are removed when the next one is made.
const SESSION_IDLE: i64 = 7 * 24 * 3600;
/// Largest single document served out of an EPUB.
const MAX_ENTRY: u64 = 64 * 1024 * 1024;
/// A format counts as finished from this share on (the last pages are notes and imprint).
pub(crate) const FINISHED_AT: f64 = 0.98;

/// A book or audiobook file the caller may open.
#[derive(Clone, Debug)]
pub struct BookFile {
    pub id: i64,
    pub title_id: Option<i64>,
    pub path: PathBuf,
    /// Library folder and path inside it, for the files beside the book (its cover).
    pub root: PathBuf,
    pub rel_path: String,
    pub size: u64,
    pub container: String,
    pub book: BookMeta,
}

#[derive(Clone, Debug, Serialize)]
pub struct BookProgress {
    pub format: Format,
    pub file_id: Option<i64>,
    pub locator: Value,
    pub chapter: Option<usize>,
    pub fraction: f64,
    pub finished: bool,
    pub updated_at: i64,
}

/// "Weiterlesen" and "Weiterhören" on Start.
#[derive(Clone, Debug, Serialize)]
pub struct ContinueBook {
    pub title_id: i64,
    pub title: String,
    pub authors: Vec<String>,
    #[serde(flatten)]
    pub progress: BookProgress,
    /// Cover art of the work, as in `TitleSummary`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

fn format_of(s: &str) -> Format {
    if s == "audiobook" {
        Format::Audiobook
    } else {
        Format::Ebook
    }
}

fn progress_from_row(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<BookProgress> {
    Ok(BookProgress {
        format: format_of(&r.get::<_, String>(at)?),
        file_id: r.get(at + 1)?,
        locator: serde_json::from_str(&r.get::<_, String>(at + 2)?).unwrap_or(Value::Null),
        chapter: r.get::<_, Option<i64>>(at + 3)?.map(|c| c as usize),
        fraction: r.get(at + 4)?,
        finished: r.get::<_, i64>(at + 5)? == 1,
        updated_at: r.get(at + 6)?,
    })
}

impl Store {
    /// A file of a book or audiobook library inside the caller's libraries and age limit.
    pub fn book_file(
        &self,
        file_id: i64,
        rights: &PermissionSet,
    ) -> Result<Option<BookFile>, StoreError> {
        let sql = format!(
            "SELECT f.id, f.title_id, l.path, f.rel_path, f.size, f.container, f.book
             FROM media_file f JOIN library l ON l.id = f.library_id
             WHERE f.id = ?1 AND f.probe_error IS NULL AND f.book IS NOT NULL
               AND l.kind IN ('book', 'audiobook'){}{}",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "f.title_id")
        );
        let row = self
            .conn()
            .query_row(&sql, [file_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .optional()?;
        Ok(
            row.and_then(|(id, title_id, root, rel, size, container, book)| {
                Some(BookFile {
                    id,
                    title_id,
                    path: PathBuf::from(&root).join(&rel),
                    root: PathBuf::from(root),
                    rel_path: rel,
                    size: u64::try_from(size).unwrap_or(0),
                    container: container.unwrap_or_default(),
                    book: serde_json::from_str(&book).ok()?,
                })
            }),
        )
    }

    fn create_book_session(
        &self,
        token: &str,
        session_hash: &str,
        account_id: i64,
        file_id: i64,
    ) -> Result<(), StoreError> {
        let now = auth::now();
        self.conn().execute(
            "DELETE FROM book_session WHERE last_seen_at < ?1",
            [now - SESSION_IDLE],
        )?;
        self.conn().execute(
            "INSERT INTO book_session (token_hash, session_hash, account_id, file_id, created_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![auth::token_hash(token), session_hash, account_id, file_id, now],
        )?;
        Ok(())
    }

    /// `(id, login session hash, file id)` of a book token.
    fn book_session(&self, token: &str) -> Result<Option<(i64, String, i64)>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, session_hash, file_id FROM book_session WHERE token_hash = ?1",
                [auth::token_hash(token)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
    }

    fn touch_book_session(&self, id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE book_session SET last_seen_at = ?2 WHERE id = ?1",
            params![id, auth::now()],
        )?;
        Ok(())
    }

    pub fn book_progress(
        &self,
        profile_id: i64,
        title_id: i64,
    ) -> Result<Vec<BookProgress>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT format, file_id, locator, chapter, fraction, finished, updated_at
             FROM book_progress WHERE profile_id = ?1 AND title_id = ?2 ORDER BY format",
        )?;
        let rows = stmt.query_map(params![profile_id, title_id], |r| progress_from_row(r, 0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Saves progress; returns true when the format just became finished.
    #[allow(clippy::too_many_arguments)]
    pub fn save_book_progress(
        &self,
        profile_id: i64,
        title_id: i64,
        format: Format,
        file_id: i64,
        locator: &Value,
        chapter: Option<usize>,
        fraction: f64,
        finished: bool,
    ) -> Result<bool, StoreError> {
        Ok(self
            .save_book_progress_at(
                profile_id,
                title_id,
                format,
                file_id,
                locator,
                chapter,
                fraction,
                finished,
                (auth::now(), false),
            )?
            .unwrap_or(false))
    }

    /// Saves progress as of `at`; with `keep_newer` a row at least as new stays (takeover from
    /// another server never overwrites what was done here, phase 7). `None`: kept; `Some`: whether
    /// the format just became finished.
    #[allow(clippy::too_many_arguments)]
    pub fn save_book_progress_at(
        &self,
        profile_id: i64,
        title_id: i64,
        format: Format,
        file_id: i64,
        locator: &Value,
        chapter: Option<usize>,
        fraction: f64,
        finished: bool,
        (at, keep_newer): (i64, bool),
    ) -> Result<Option<bool>, StoreError> {
        let was: Option<(i64, i64)> = self
            .conn()
            .query_row(
                "SELECT finished, updated_at FROM book_progress WHERE profile_id = ?1 AND title_id = ?2 AND format = ?3",
                params![profile_id, title_id, format.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if keep_newer && was.is_some_and(|(_, updated)| updated >= at) {
            return Ok(None);
        }
        let tx = self.conn().unchecked_transaction()?;
        tx.execute(
            "INSERT INTO book_progress (profile_id, title_id, format, file_id, locator, chapter, fraction, finished, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (profile_id, title_id, format) DO UPDATE SET file_id = excluded.file_id,
                locator = excluded.locator, chapter = excluded.chapter, fraction = excluded.fraction,
                finished = excluded.finished, updated_at = excluded.updated_at",
            params![
                profile_id,
                title_id,
                format.as_str(),
                file_id,
                serde_json::to_string(locator)?,
                chapter.map(|c| c as i64),
                fraction,
                i64::from(finished),
                at
            ],
        )?;
        let just_finished = finished && was.map(|w| w.0) != Some(1);
        if just_finished {
            // Reading or listening to the end counts as seen (R16), once per finish.
            tx.execute(
                "INSERT OR IGNORE INTO view_event (profile_id, title_id, source, item_key, watched_at)
                 VALUES (?1, ?2, 'local', ?3, ?4)",
                params![profile_id, title_id, format!("book:{}", format.as_str()), at],
            )?;
        }
        tx.commit()?;
        Ok(Some(just_finished))
    }

    /// Unfinished books of a profile, newest first, inside its libraries and age limit.
    pub fn continue_books(
        &self,
        profile_id: i64,
        rights: &PermissionSet,
    ) -> Result<Vec<ContinueBook>, StoreError> {
        let sql = format!(
            "SELECT t.id, t.name, t.authors, p.format, p.file_id, p.locator, p.chapter, p.fraction,
                    p.finished, p.updated_at,
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster'),
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'backdrop'),
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'logo')
             FROM book_progress p JOIN title t ON t.id = p.title_id
             WHERE p.profile_id = ?1 AND p.finished = 0 AND p.fraction > 0
               AND EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id{}){}
             ORDER BY p.updated_at DESC LIMIT 20",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "t.id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([profile_id], |r| {
            Ok(ContinueBook {
                title_id: r.get(0)?,
                title: r.get(1)?,
                authors: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                progress: progress_from_row(r, 3)?,
                poster: crate::artwork::art_url(
                    r.get(0)?,
                    crate::artwork::ArtKind::Poster,
                    r.get(10)?,
                ),
                backdrop: crate::artwork::art_url(
                    r.get(0)?,
                    crate::artwork::ArtKind::Backdrop,
                    r.get(11)?,
                ),
                logo: crate::artwork::art_url(r.get(0)?, crate::artwork::ArtKind::Logo, r.get(12)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// The chapter of `to` that matches chapter `index` of `from` (D65): same title, else the same
/// position when both have the same number of chapters; otherwise none.
pub fn map_chapter(from: &[String], to: &[String], index: usize) -> Option<usize> {
    let key = matching::norm(from.get(index)?);
    if !key.is_empty()
        && let Some(i) = to.iter().position(|t| matching::norm(t) == key)
    {
        return Some(i);
    }
    (from.len() == to.len()).then_some(index)
}

/// "Continue from chapter n" in another format.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Offer {
    pub format: Format,
    pub file_id: i64,
    pub chapter: usize,
    pub title: String,
    pub from: Format,
}

/// Offers for every format where the most recent progress in another format is newer and its
/// chapter has a fitting chapter here. Formats in different languages never offer each other.
pub fn offers(
    formats: &[WorkFormat],
    progress: &[BookProgress],
    languages: &[(i64, Option<String>)],
) -> Vec<Offer> {
    let format_of_file = |file: Option<i64>| -> Option<&WorkFormat> {
        let file = file?;
        formats.iter().find(|f| f.files.contains(&file))
    };
    let language = |f: &WorkFormat| -> Option<&str> {
        f.files
            .iter()
            .find_map(|id| languages.iter().find(|(i, _)| i == id)?.1.as_deref())
    };
    let titles =
        |f: &WorkFormat| -> Vec<String> { f.chapters.iter().map(|c| c.title.clone()).collect() };
    let mut out = Vec::new();
    let Some(latest) = progress.iter().max_by_key(|p| p.updated_at) else {
        return out;
    };
    let (Some(source), Some(chapter)) = (format_of_file(latest.file_id), latest.chapter) else {
        return out;
    };
    for target in formats.iter().filter(|f| f.format != latest.format) {
        if let (Some(a), Some(b)) = (language(source), language(target))
            && a != b
        {
            continue;
        }
        let own = progress.iter().find(|p| p.format == target.format);
        if own.is_some_and(|o| o.updated_at >= latest.updated_at) {
            continue;
        }
        let Some(mapped) = map_chapter(&titles(source), &titles(target), chapter) else {
            continue;
        };
        if own.is_some_and(|o| o.chapter == Some(mapped)) {
            continue;
        }
        if let Some(c) = target.chapters.get(mapped) {
            out.push(Offer {
                format: target.format,
                file_id: c.file_id,
                chapter: mapped,
                title: c.title.clone(),
                from: latest.format,
            });
        }
    }
    out
}

fn mime(container: &str, rel: &str) -> &'static str {
    let ext = rel
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match (container, ext.as_str()) {
        ("epub", _) => "application/epub+zip",
        ("pdf", _) => "application/pdf",
        (_, "m4b" | "m4a") => "audio/mp4",
        (_, "mp3") => "audio/mpeg",
        (_, "aac") => "audio/aac",
        (_, "ogg" | "oga" | "opus") => "audio/ogg",
        (_, "flac") => "audio/flac",
        _ => "application/octet-stream",
    }
}

fn entry_mime(path: &str) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "xhtml" | "xht" => "application/xhtml+xml; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ncx" | "opf" | "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

/// No script of a book runs; the reader page of the same origin may still read the frame.
pub const EPUB_CSP: &str = "sandbox allow-same-origin; default-src 'self' data:; script-src 'none'; object-src 'none'; style-src 'self' 'unsafe-inline' data:";

#[derive(Serialize)]
struct SpineItem {
    path: String,
    url: String,
    /// Uncompressed size of the document (D91: progress by text amount, not chapter count).
    size: u64,
}

#[derive(Serialize)]
struct TocItem {
    title: String,
    spine: Option<usize>,
    fragment: Option<String>,
    /// Depth in the contents, 0 at the top (left out when 0).
    #[serde(skip_serializing_if = "crate::books::is_top")]
    level: u8,
}

/// `POST /api/v1/files/{key}/open`: a token for one book file, and for EPUB its reading order
/// and table of contents.
pub(crate) async fn open(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(SessionToken(login)): Extension<SessionToken>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let file_id = api::parse_id(&key)?;
    let file = state
        .with_store(|s| s.book_file(file_id, &caller.effective))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    if file.book.drm {
        return Err(ApiError::conflict(
            "drm_protected",
            "this book is copy protected and cannot be opened",
        ));
    }
    let token = auth::new_token().map_err(ApiError::internal)?;
    let session_hash = auth::token_hash(&login);
    state
        .with_store(|s| s.create_book_session(&token, &session_hash, caller.account.id, file.id))?
        .map_err(ApiError::internal)?;
    let base = format!("/api/v1/book/{token}");
    let epub = if file.container == "epub" {
        let path = file.path.clone();
        let epub = tokio::task::spawn_blocking(move || crate::books::open_epub(&path))
            .await
            .map_err(ApiError::internal)?
            .map_err(|e| ApiError::new(StatusCode::CONFLICT, "file_unreadable", e))?;
        let spine: Vec<SpineItem> = epub
            .spine
            .iter()
            .map(|p| SpineItem {
                path: p.path.clone(),
                url: format!("{base}/epub/{}", encode_path(&p.path)),
                size: p.size,
            })
            .collect();
        // Every entry stays, also one outside the reading order (`spine` null): devices keep
        // contents positions in progress and notes, so the indices must not shift.
        let toc: Vec<TocItem> = epub
            .toc
            .iter()
            .map(|c| {
                let href = c.href.clone().unwrap_or_default();
                let (doc, fragment) = match href.split_once('#') {
                    Some((d, f)) => (d.to_owned(), Some(f.to_owned())),
                    None => (href, None),
                };
                TocItem {
                    title: c.title.clone(),
                    spine: epub.spine.iter().position(|p| p.path == doc),
                    fragment,
                    level: c.level,
                }
            })
            .collect();
        Some(json!({ "spine": spine, "toc": toc, "language": epub.package.language }))
    } else {
        None
    };
    Ok((
        StatusCode::CREATED,
        api::ok(json!({
            "token": token,
            "file_id": file.id,
            "title_id": file.title_id,
            "format": file.book.format,
            "container": file.container,
            "url": format!("{base}/file"),
            "epub": epub,
        })),
    )
        .into_response())
}

/// Percent-encodes the parts of an archive path that cannot stand in a URL path.
fn encode_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for b in p.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The file of a book token, checked on every request (R53).
fn session_file(state: &AppState, token: &str) -> Result<BookFile, ApiError> {
    let now = auth::now();
    state.with_store(|s| -> Result<_, ApiError> {
        let (id, session_hash, file_id) = s
            .book_session(token)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        let caller = s
            .caller_for_hash(&session_hash, now)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::unauthenticated)?;
        if !caller.effective.has(Permission::Play) {
            return Err(ApiError::forbidden());
        }
        let file = s
            .book_file(file_id, &caller.effective)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::forbidden)?;
        s.touch_book_session(id).map_err(ApiError::internal)?;
        Ok(file)
    })?
}

/// `GET /api/v1/book/{key}/file`: the whole file with byte ranges.
pub(crate) async fn file(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = session_file(&state, &token)?;
    let rel = file.path.to_string_lossy().into_owned();
    crate::playback::serve_file(
        file.path.clone(),
        file.size,
        mime(&file.container, &rel),
        &headers,
    )
    .await
}

/// `GET /api/v1/book/{key}/epub/{*path}`: one document of the EPUB, sandboxed.
pub(crate) async fn epub_entry(
    State(state): State<AppState>,
    Path((token, path)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let file = session_file(&state, &token)?;
    if file.container != "epub" || path.split('/').any(|p| p == ".." || p.is_empty()) {
        return Err(ApiError::not_found());
    }
    let archive_path = file.path.clone();
    let name = path.clone();
    let bytes = tokio::task::spawn_blocking(move || -> Result<Option<Vec<u8>>, String> {
        let f = std::fs::File::open(&archive_path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
        let mut entry = match zip.by_name(&name) {
            Ok(e) => e,
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        if entry.size() > MAX_ENTRY {
            return Err("entry too large".into());
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        Ok(Some(buf))
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(|e| ApiError::new(StatusCode::CONFLICT, "file_unreadable", e))?
    .ok_or_else(ApiError::not_found)?;
    let mut response = bytes.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(entry_mime(&path)),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(EPUB_CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    Ok(response)
}

/// Language per file id, for offers between formats.
pub(crate) type FileLanguages = Vec<(i64, Option<String>)>;

pub(crate) fn file_languages(files: &[crate::catalog::TitleFile]) -> FileLanguages {
    files
        .iter()
        .map(|f| (f.id, f.book.as_ref().and_then(|b| b.language.clone())))
        .collect()
}

/// The work, its formats and the file languages of a title the caller may see. Shared with the
/// annotation routes (D91), which need the same library filter.
pub(crate) fn work(
    s: &Store,
    title_id: i64,
    rights: &PermissionSet,
) -> Result<(Vec<WorkFormat>, FileLanguages), ApiError> {
    s.title(title_id, rights)
        .map_err(ApiError::internal)?
        .filter(|t| t.summary.kind == "book")
        .ok_or_else(ApiError::not_found)?;
    let files = s
        .title_files(title_id, &rights.libraries, false)
        .map_err(ApiError::internal)?;
    Ok((book_works::formats(&files), file_languages(&files)))
}

/// `GET /api/v1/titles/{key}/reading`: progress per format and offers between them.
pub(crate) async fn get_reading(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let title_id = api::parse_id(&key)?;
    let (formats, languages, progress) = state.with_store(|s| -> Result<_, ApiError> {
        let (formats, languages) = work(s, title_id, &caller.effective)?;
        let progress = match caller.profile {
            Some(p) => s.book_progress(p, title_id).map_err(ApiError::internal)?,
            None => Vec::new(),
        };
        Ok((formats, languages, progress))
    })??;
    let offers = offers(&formats, &progress, &languages);
    Ok(api::ok(json!({ "progress": progress, "offers": offers })))
}

#[derive(Deserialize)]
pub(crate) struct SaveReading {
    file_id: i64,
    locator: Value,
    #[serde(default)]
    chapter: Option<usize>,
    fraction: f64,
    #[serde(default)]
    finished: bool,
}

/// `PUT /api/v1/titles/{key}/reading`: where the profile stands in one format.
pub(crate) async fn put_reading(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(body): JsonBody<SaveReading>,
) -> Result<StatusCode, ApiError> {
    let title_id = api::parse_id(&key)?;
    if !body.fraction.is_finite() || !(0.0..=1.0).contains(&body.fraction) {
        return Err(ApiError::invalid("fraction must be between 0 and 1"));
    }
    if !body.locator.is_object() || body.locator.to_string().len() > 1024 {
        return Err(ApiError::invalid("locator must be a small JSON object"));
    }
    let profile = caller
        .profile
        .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))?;
    state.with_store(|s| -> Result<(), ApiError> {
        let (formats, _) = work(s, title_id, &caller.effective)?;
        let format = formats
            .iter()
            .find(|f| f.files.contains(&body.file_id))
            .ok_or_else(|| ApiError::invalid("file_id is not a file of this title"))?;
        if body
            .chapter
            .is_some_and(|c| c >= format.chapters.len().max(1))
        {
            return Err(ApiError::invalid("chapter is out of range"));
        }
        let finished = body.finished || body.fraction >= FINISHED_AT;
        s.save_book_progress(
            profile,
            title_id,
            format.format,
            body.file_id,
            &body.locator,
            body.chapter,
            body.fraction,
            finished,
        )
        .map_err(ApiError::internal)?;
        Ok(())
    })??;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book_works::FormatChapter;

    fn format(format: Format, file: i64, titles: &[&str]) -> WorkFormat {
        WorkFormat {
            format,
            files: vec![file],
            duration: None,
            chapters: titles
                .iter()
                .map(|t| FormatChapter {
                    title: (*t).to_owned(),
                    file_id: file,
                    href: None,
                    start: None,
                    offset: None,
                    level: 0,
                })
                .collect(),
            drm: false,
        }
    }

    fn at(format: Format, file: i64, chapter: usize, updated_at: i64) -> BookProgress {
        BookProgress {
            format,
            file_id: Some(file),
            locator: json!({}),
            chapter: Some(chapter),
            fraction: 0.3,
            finished: false,
            updated_at,
        }
    }

    /// Phase 3 acceptance on real files: tokens, byte ranges, sandboxed EPUB documents, progress
    /// per format with the chapter offer, finishing counts as seen, and signing out ends access.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn read_and_listen_end_to_end() {
        use crate::server::router;
        use crate::server::testing::*;
        use axum::http::StatusCode;
        use http_body_util::BodyExt;
        let write = |root: &std::path::Path, rel: &str, bytes: &[u8]| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let http = std::sync::Arc::new(crate::metadata::recorded::Recorded::from_fixture(
            include_str!("../tests/fixtures/books_recorded.json"),
        ));
        let (_dir, state) = state();
        let state = state.with_ffprobe("ffprobe".into()).with_metadata(http);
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
        let media = tempfile::tempdir().unwrap();
        let books = media.path().join("Bücher");
        let audio = media.path().join("Hörbücher");
        write(
            &books,
            "Franz Kafka/Die Verwandlung/Die Verwandlung.epub",
            include_bytes!("../tests/fixtures/verwandlung.epub"),
        );
        write(
            &audio,
            "Franz Kafka/Die Verwandlung/Die Verwandlung.m4b",
            include_bytes!("../tests/fixtures/verwandlung.m4b"),
        );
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
            scan(&app, &state, &owner, created["id"].as_i64().unwrap()).await;
        }
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null),
        )
        .await;
        let title = list["titles"][0]["id"].as_i64().unwrap();
        // Areas in the apps (D61): kinds of the visible libraries, without paths.
        let (_, me) = send(
            &app,
            request("GET", "/api/v1/me", Some(&owner), Value::Null),
        )
        .await;
        assert_eq!(me["media_kinds"], json!(["book", "audiobook"]));
        let (_, detail) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/titles/{title}"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        let ebook = detail["formats"][0]["files"][0].as_i64().unwrap();
        let m4b = detail["formats"][1]["files"][0].as_i64().unwrap();

        // Video playback refuses book files; books open with a token.
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/playback",
                Some(&owner),
                json!({"file_id": ebook, "capabilities": {}}),
            ),
        )
        .await;
        assert_ne!(status, StatusCode::CREATED);
        let (status, opened) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/files/{ebook}/open"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        assert_eq!(opened["container"], "epub");
        assert_eq!(opened["epub"]["toc"][1]["title"], "I.");
        assert!(opened["epub"]["toc"][1]["spine"].is_u64());
        // The progress share needs the text amount of each chapter (D91).
        assert!(
            opened["epub"]["spine"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["size"].as_u64().is_some_and(|n| n > 0)),
            "{}",
            opened["epub"]["spine"]
        );
        let doc = opened["epub"]["spine"][1]["url"]
            .as_str()
            .unwrap()
            .to_owned();
        let response = send_raw(&app, get_req(&doc)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(csp.starts_with("sandbox allow-same-origin") && csp.contains("script-src 'none'"));
        // This Gutenberg EPUB names its documents `.html`.
        assert_eq!(
            response.headers()["content-type"],
            "text/html; charset=utf-8"
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&body).contains("Gregor"));
        let base = doc.split("/epub/").next().unwrap().to_owned();
        for bad in ["/epub/../x", "/epub/OEBPS/fehlt.xhtml"] {
            let response = send_raw(&app, get_req(&format!("{base}{bad}"))).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{bad}");
        }
        let mut ranged = get_req(&format!("{base}/file"));
        ranged
            .headers_mut()
            .insert("range", "bytes=0-9".parse().unwrap());
        let response = send_raw(&app, ranged).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()["content-type"], "application/epub+zip");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..2], b"PK");

        let (_, opened_audio) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/files/{m4b}/open"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        let audio_url = opened_audio["url"].as_str().unwrap().to_owned();
        let response = send_raw(&app, get_req(&audio_url)).await;
        assert_eq!(response.headers()["content-type"], "audio/mp4");

        // Without a profile choice the owner's first profile reads.
        let reading = format!("/api/v1/titles/{title}/reading");
        let (status, _) = send(
            &app,
            request(
                "PUT",
                &reading,
                Some(&owner),
                json!({"file_id": ebook, "locator": {"spine": 1, "fraction": 0.4}, "chapter": 2, "fraction": 0.35}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = send(
            &app,
            request(
                "PUT",
                &reading,
                Some(&owner),
                json!({"file_id": ebook, "locator": {}, "chapter": 99, "fraction": 0.35}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (_, state_now) = send(&app, request("GET", &reading, Some(&owner), Value::Null)).await;
        assert_eq!(state_now["progress"][0]["format"], "ebook");
        assert_eq!(
            state_now["offers"],
            json!([{"format": "audiobook", "file_id": m4b, "chapter": 1, "title": "II.", "from": "ebook"}])
        );
        let (_, cont) = send(
            &app,
            request("GET", "/api/v1/continue", Some(&owner), Value::Null),
        )
        .await;
        assert_eq!(cont["books"][0]["title_id"], title);
        assert_eq!(cont["books"][0]["format"], "ebook");

        // Web (phase 4): areas for visible kinds, continue card, formats with the offer, reader
        // and player pages. Video files never open in the reader.
        let (status, html) = page(&app, "/", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        // One books area for both formats (D107); the format choice shows inside it.
        assert!(html.contains("/?kind=book") && !html.contains("/?kind=audiobook"));
        assert!(html.contains("Weiterlesen") && html.contains(&format!("/read/{ebook}")));
        let (_, html) = page(&app, "/?kind=book", Some(&owner)).await;
        assert!(html.contains("/?kind=ebook") && html.contains("/?kind=audiobook"));
        assert!(html.contains(&format!("/titles/{title}")));
        let (_, html) = page(&app, "/?kind=audiobook", Some(&owner)).await;
        assert!(html.contains(&format!("/titles/{title}")) && html.contains("Franz Kafka"));
        let (_, html) = page(&app, &format!("/titles/{title}"), Some(&owner)).await;
        assert!(html.contains("E-Book · EPUB") && html.contains("Hörbuch · "));
        assert!(html.contains(&format!("/listen/{title}?chapter=1")) && html.contains("„II.“"));
        assert!(html.contains(&format!("/read/{ebook}?chapter=1")));
        assert!(
            !html.contains("Woanders gesehen"),
            "seen elsewhere is watch history (R16)"
        );
        let (status, html) = page(&app, &format!("/read/{ebook}"), Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("reader-frame") && html.contains("/assets/reader.js"));
        let (status, html) = page(&app, &format!("/listen/{title}"), Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("listen-audio") && html.contains("/assets/listen.js"));
        assert_eq!(
            page(&app, &format!("/read/{m4b}"), Some(&owner)).await.0,
            StatusCode::NOT_FOUND
        );

        // Listening to the end: finished, counted as seen, gone from "continue".
        let (status, _) = send(
            &app,
            request(
                "PUT",
                &reading,
                Some(&owner),
                json!({"file_id": m4b, "locator": {"position": 12.0}, "chapter": 2, "fraction": 1.0}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, history) = send(
            &app,
            request("GET", "/api/v1/history", Some(&owner), Value::Null),
        )
        .await;
        assert!(
            history["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["title_id"] == title),
            "{history}"
        );

        // Signing out ends the token with the next request (R53).
        send(
            &app,
            request("POST", "/api/v1/auth/logout", Some(&owner), Value::Null),
        )
        .await;
        let response = send_raw(&app, get_req(&audio_url)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn chapters_map_by_title_then_by_position() {
        let ebook: Vec<String> = ["DIE VERWANDLUNG", "I.", "II.", "III.", "LICENSE"]
            .map(String::from)
            .to_vec();
        let audio: Vec<String> = ["I.", "II.", "III."].map(String::from).to_vec();
        assert_eq!(map_chapter(&ebook, &audio, 2), Some(1));
        assert_eq!(map_chapter(&audio, &ebook, 2), Some(3));
        assert_eq!(
            map_chapter(&ebook, &audio, 0),
            None,
            "no title fits, counts differ"
        );
        let a: Vec<String> = ["Erstes", "Zweites"].map(String::from).to_vec();
        let b: Vec<String> = ["1", "2"].map(String::from).to_vec();
        assert_eq!(map_chapter(&a, &b, 1), Some(1));
    }

    #[test]
    fn offers_go_from_the_newer_format_to_the_other_one() {
        let formats = vec![
            format(Format::Ebook, 1, &["Titel", "I.", "II.", "III."]),
            format(Format::Audiobook, 2, &["I.", "II.", "III."]),
        ];
        let langs = vec![(1, Some("de".to_owned())), (2, None)];
        // Read up to chapter II in the e-book: the audiobook offers II.
        let read = vec![at(Format::Ebook, 1, 2, 100)];
        assert_eq!(
            offers(&formats, &read, &langs),
            vec![Offer {
                format: Format::Audiobook,
                file_id: 2,
                chapter: 1,
                title: "II.".into(),
                from: Format::Ebook
            }]
        );
        // The audiobook is newer and already there: nothing to offer.
        let both = vec![
            at(Format::Ebook, 1, 2, 100),
            at(Format::Audiobook, 2, 1, 200),
        ];
        assert!(offers(&formats, &both, &langs).is_empty());
        // Listened further than read: the e-book offers III.
        let listened = vec![
            at(Format::Ebook, 1, 2, 100),
            at(Format::Audiobook, 2, 2, 200),
        ];
        assert_eq!(offers(&formats, &listened, &langs)[0].chapter, 3);
        // Different languages never offer each other.
        let english = vec![(1, Some("de".to_owned())), (2, Some("en".to_owned()))];
        assert!(offers(&formats, &read, &english).is_empty());
    }
}
