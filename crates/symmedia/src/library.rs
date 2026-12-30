//! Libraries and their file inventory (phase 4). Scanning reads files only; it never moves or deletes media.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use symmedia_domain::permissions::Libraries;

use crate::auth;
use crate::probe::{self, Probe, Stream};
use crate::store::{Store, StoreError};

pub const VIDEO_EXTENSIONS: &[&str] = &["mkv", "mp4", "m4v", "mov", "avi", "ts", "m2ts", "webm"];

/// The extension of a file name in lower case. Files named like their release end in
/// `.H264-GROUP`, `.x265` or a year instead: that is none, so what they are shows only inside.
pub fn extension(name: &str) -> Option<String> {
    let end = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let codec = ["x264", "x265", "h264", "h265", "hevc"].contains(&end.as_str());
    let number = end.bytes().all(|b| b.is_ascii_digit());
    let short = (2..=4).contains(&end.len()) && end.bytes().all(|b| b.is_ascii_alphanumeric());
    // `.001` is the first part of a file cut into parts.
    (short && !codec && (!number || end.len() == 3)).then_some(end)
}

/// Declaration order is the order of the library filter (movies, series, books, audiobooks).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryKind {
    Movie,
    Series,
    /// E-books (Stufe 2, R28).
    Book,
    /// Audiobooks (Stufe 2, R27).
    Audiobook,
}

impl LibraryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
            Self::Book => "book",
            Self::Audiobook => "audiobook",
        }
    }

    /// The stored kind; unknown text cannot occur because of the CHECK.
    pub fn parse(kind: &str) -> Self {
        match kind {
            "series" => Self::Series,
            "book" => Self::Book,
            "audiobook" => Self::Audiobook,
            _ => Self::Movie,
        }
    }

    /// Movies and series: files that play as video and go through matching (R08).
    pub fn is_video(self) -> bool {
        matches!(self, Self::Movie | Self::Series)
    }

    /// File endings a scan of this kind lists.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Movie | Self::Series => VIDEO_EXTENSIONS,
            Self::Book => crate::books::EBOOK_EXTENSIONS,
            Self::Audiobook => crate::books::AUDIO_EXTENSIONS,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Library {
    pub id: i64,
    pub name: String,
    pub kind: LibraryKind,
    pub path: String,
    pub required_languages: Vec<String>,
    pub preferred_languages: Vec<String>,
    pub last_scan_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MediaFile {
    pub id: i64,
    pub library_id: i64,
    pub rel_path: String,
    pub size: i64,
    pub container: Option<String>,
    pub duration: Option<f64>,
    pub streams: Vec<Stream>,
    pub probe_error: Option<String>,
    pub match_state: String,
    pub title_id: Option<i64>,
    pub episode_id: Option<i64>,
    pub match_reason: Option<String>,
    /// Strongest candidates of an unsure match, for review (R08).
    pub match_candidates: serde_json::Value,
    /// What a book or audiobook file says about itself (Stufe 2); `None` for video.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book: Option<crate::books::BookMeta>,
}

/// SQL fragment restricting `library_id` to what the caller may see; ids are integers, so formatting is safe.
pub fn library_scope(libraries: &Libraries, column: &str) -> String {
    match libraries {
        Libraries::All => String::new(),
        Libraries::Only(ids) if ids.is_empty() => " AND 0".into(),
        Libraries::Only(ids) => {
            let list: Vec<String> = ids.iter().map(i64::to_string).collect();
            format!(" AND {column} IN ({})", list.join(", "))
        }
    }
}

const LIBRARY_COLUMNS: &str =
    "id, name, kind, path, required_languages, preferred_languages, last_scan_at";

fn library_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Library> {
    let kind: String = row.get(2)?;
    let langs = |i: usize| -> rusqlite::Result<Vec<String>> {
        let json: String = row.get(i)?;
        Ok(serde_json::from_str(&json).unwrap_or_default())
    };
    Ok(Library {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: LibraryKind::parse(&kind),
        path: row.get(3)?,
        required_languages: langs(4)?,
        preferred_languages: langs(5)?,
        last_scan_at: row.get(6)?,
    })
}

impl Store {
    pub fn create_library(
        &self,
        name: &str,
        kind: LibraryKind,
        path: &str,
        required_languages: &[String],
        preferred_languages: &[String],
    ) -> Result<Result<i64, ()>, StoreError> {
        match self.conn().execute(
            "INSERT INTO library (name, kind, path, required_languages, preferred_languages, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                name,
                kind.as_str(),
                path,
                serde_json::to_string(required_languages)?,
                serde_json::to_string(preferred_languages)?,
                auth::now()
            ],
        ) {
            Ok(_) => Ok(Ok(self.conn().last_insert_rowid())),
            Err(e) if crate::invitations::is_unique_violation(&e) => Ok(Err(())),
            Err(e) => Err(e.into()),
        }
    }

    pub fn list_libraries(&self, scope: &Libraries) -> Result<Vec<Library>, StoreError> {
        let sql = format!(
            "SELECT {LIBRARY_COLUMNS} FROM library WHERE 1{} ORDER BY name",
            library_scope(scope, "id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], library_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn library(&self, id: i64, scope: &Libraries) -> Result<Option<Library>, StoreError> {
        let sql = format!(
            "SELECT {LIBRARY_COLUMNS} FROM library WHERE id = ?1{}",
            library_scope(scope, "id")
        );
        Ok(self
            .conn()
            .query_row(&sql, [id], library_from_row)
            .optional()?)
    }

    /// The first library of a kind the caller may see (adding a book goes there, D91).
    pub fn library_of_kind(
        &self,
        kind: LibraryKind,
        scope: &Libraries,
    ) -> Result<Option<Library>, StoreError> {
        let sql = format!(
            "SELECT {LIBRARY_COLUMNS} FROM library WHERE kind = ?1{} ORDER BY id LIMIT 1",
            library_scope(scope, "id")
        );
        Ok(self
            .conn()
            .query_row(&sql, [kind.as_str()], library_from_row)
            .optional()?)
    }

    /// Files of exactly `size` bytes in the libraries of `kind` the caller may see, with their
    /// work and full path: the candidates an upload may already be (D91).
    pub fn book_files_of_size(
        &self,
        size: u64,
        kind: LibraryKind,
        scope: &Libraries,
    ) -> Result<Vec<(i64, i64, PathBuf)>, StoreError> {
        let sql = format!(
            "SELECT f.id, f.title_id, l.path, f.rel_path FROM media_file f JOIN library l ON l.id = f.library_id
             WHERE l.kind = ?2 AND f.size = ?1 AND f.title_id IS NOT NULL{} ORDER BY f.id",
            library_scope(scope, "l.id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(params![size as i64, kind.as_str()], |r| {
            let (id, title, root, rel): (i64, i64, String, String) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            Ok((id, title, Path::new(&root).join(rel)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Removes the library and its inventory rows; files on disk stay untouched.
    pub fn delete_library(&self, id: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .execute("DELETE FROM library WHERE id = ?1", [id])?
            == 1)
    }

    pub fn files(
        &self,
        scope: &Libraries,
        library_id: Option<i64>,
        unmatched_only: bool,
    ) -> Result<Vec<MediaFile>, StoreError> {
        let mut sql = format!(
            "SELECT id, library_id, rel_path, size, container, duration, streams, probe_error, match_state,
                    title_id, episode_id, match_reason, match_candidates, book
             FROM media_file WHERE 1{}",
            library_scope(scope, "library_id")
        );
        if let Some(id) = library_id {
            sql.push_str(&format!(" AND library_id = {id}"));
        }
        if unmatched_only {
            sql.push_str(" AND match_state = 'unmatched'");
        }
        sql.push_str(" ORDER BY library_id, rel_path");
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            let streams: String = row.get(6)?;
            Ok(MediaFile {
                id: row.get(0)?,
                library_id: row.get(1)?,
                rel_path: row.get(2)?,
                size: row.get(3)?,
                container: row.get(4)?,
                duration: row.get(5)?,
                streams: serde_json::from_str(&streams).unwrap_or_default(),
                probe_error: row.get(7)?,
                match_state: row.get(8)?,
                title_id: row.get(9)?,
                episode_id: row.get(10)?,
                match_reason: row.get(11)?,
                match_candidates: serde_json::from_str(&row.get::<_, String>(12)?)
                    .unwrap_or_default(),
                book: row
                    .get::<_, Option<String>>(13)?
                    .and_then(|b| serde_json::from_str(&b).ok()),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Number of unmatched media files visible under `scope` without deserializing row payloads.
    pub fn unmatched_file_count(&self, scope: &Libraries) -> Result<usize, StoreError> {
        let sql = format!(
            "SELECT COUNT(*) FROM media_file WHERE match_state = 'unmatched'{}",
            library_scope(scope, "library_id")
        );
        let count: i64 = self.conn().query_row(&sql, [], |r| r.get(0))?;
        Ok(usize::try_from(count).unwrap_or_default())
    }

    fn file_index(&self, library_id: i64) -> Result<Index, StoreError> {
        let mut stmt = self.conn().prepare(
            // Probe older rows again when playback metadata is missing, and books that were
            // named after a folder the server made up for unknown data (`books::complete`).
            "SELECT rel_path, size, mtime, probe_error IS NULL AND NOT EXISTS (
                 SELECT 1 FROM json_each(streams)
                 WHERE (json_extract(value, '$.kind') = 'video'
                        AND (json_extract(value, '$.frame_rate') IS NULL
                             OR json_extract(value, '$.stereo') IS NULL
                             OR json_extract(value, '$.closed_captions') IS NULL
                             OR (json_extract(value, '$.pix_fmt') LIKE '%10%'
                                 AND json_extract(value, '$.dynamic_hdr') IS NULL)))
                    OR (json_extract(value, '$.codec') = 'ac3'
                        AND json_extract(value, '$.sample_rate') IS NULL)
                    OR (json_extract(value, '$.kind') = 'audio'
                        AND json_extract(value, '$.codec') NOT IN ('aac', 'ac3', 'eac3', 'mp3')
                        AND json_extract(value, '$.start') IS NULL))
                 AND (book IS NULL OR (json_extract(book, '$.title') NOT IN ('Importiert', 'Unbekannt')
                      AND COALESCE(json_extract(book, '$.authors[0]'), '') NOT IN ('Importiert', 'Unbekannt')))
             FROM media_file WHERE library_id = ?1 AND stream_download_id IS NULL",
        )?;
        let rows = stmt.query_map([library_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (row.get(1)?, row.get(2)?, row.get(3)?),
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Records one probed file (import, M2a phase 6) and returns its id.
    pub fn record_file(
        &self,
        library_id: i64,
        rel_path: &str,
        size: i64,
        mtime: i64,
        probe: &Probe,
    ) -> Result<i64, StoreError> {
        Ok(self.conn().query_row(
            &format!("{UPSERT_FILE} RETURNING id"),
            params![
                library_id,
                rel_path,
                size,
                mtime,
                probe.container,
                probe.duration,
                serde_json::to_string(&probe.streams)?,
                None::<String>,
                auth::now(),
                None::<String>,
                auth::now()
            ],
            |r| r.get(0),
        )?)
    }

    /// Where people are in a file and who finished it, for the file that takes its place.
    pub fn places(&self, library_id: i64, rel_path: &str) -> Result<Vec<Place>, StoreError> {
        let mut st = self.conn().prepare(
            "SELECT p.profile_id, p.position, p.duration, p.watched, p.updated_at
             FROM progress p JOIN media_file f ON f.id = p.file_id
             WHERE f.library_id = ?1 AND f.rel_path = ?2",
        )?;
        let rows = st.query_map(params![library_id, rel_path], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Hands them on; of two places of one profile the later one stays.
    pub fn take_over_places(&self, file_id: i64, places: &[Place]) -> Result<(), StoreError> {
        for (profile, position, duration, watched, at) in places {
            self.conn().execute(
                "INSERT INTO progress (profile_id, file_id, position, duration, watched, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (profile_id, file_id) DO UPDATE SET position = excluded.position,
                    duration = excluded.duration, watched = MAX(watched, excluded.watched),
                    updated_at = excluded.updated_at
                 WHERE excluded.updated_at > updated_at",
                params![profile, file_id, position, duration, watched, at],
            )?;
        }
        Ok(())
    }

    pub fn remove_file_row(&self, library_id: i64, rel_path: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM media_file WHERE library_id = ?1 AND rel_path = ?2",
            params![library_id, rel_path],
        )?;
        Ok(())
    }

    fn apply_scan(
        &self,
        library_id: i64,
        results: &[Probed],
        plan: &ScanPlan,
    ) -> Result<(), StoreError> {
        let now = auth::now();
        let tx = self.conn().unchecked_transaction()?;
        for (from, to) in &plan.moved {
            // The name says which title it is: the match run looks at it again. A film that
            // still streams can hold the path (D99); then the next scan settles it.
            tx.execute(
                "UPDATE OR IGNORE media_file SET rel_path = ?3, match_state = 'unmatched', title_id = NULL,
                    episode_id = NULL, match_reason = NULL, match_candidates = '[]',
                    match_checked_at = NULL
                 WHERE library_id = ?1 AND rel_path = ?2",
                params![library_id, from, to],
            )?;
        }
        // What the first scan finds was there before, also when somebody saw it elsewhere.
        let first: bool = tx.query_row(
            "SELECT last_scan_at IS NULL FROM library WHERE id = ?1",
            [library_id],
            |r| r.get(0),
        )?;
        let added = if first { 0 } else { now };
        for item in results {
            let (container, duration, streams, error) = match &item.probe {
                Ok(p) => (
                    p.container.clone(),
                    p.duration,
                    serde_json::to_string(&p.streams)?,
                    None,
                ),
                Err(e) => (None, None, "[]".to_owned(), Some(e.clone())),
            };
            tx.execute(
                UPSERT_FILE,
                params![
                    library_id,
                    item.rel_path,
                    item.size,
                    item.mtime,
                    container,
                    duration,
                    streams,
                    error,
                    now,
                    item.book,
                    added
                ],
            )?;
        }
        for rel in &plan.removed {
            tx.execute(
                "DELETE FROM media_file WHERE library_id = ?1 AND rel_path = ?2",
                params![library_id, rel],
            )?;
        }
        tx.execute(
            "UPDATE library SET last_scan_at = ?2 WHERE id = ?1",
            params![library_id, now],
        )?;
        tx.commit()?;
        Ok(())
    }
}

const UPSERT_FILE: &str = "INSERT INTO media_file (library_id, rel_path, size, mtime, container, duration, streams, probe_error, scanned_at, book, added_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
     ON CONFLICT (library_id, rel_path) DO UPDATE SET
        added_at = iif(size = excluded.size AND mtime = excluded.mtime, added_at, excluded.added_at),
        size = excluded.size, mtime = excluded.mtime, container = excluded.container,
        duration = excluded.duration, streams = excluded.streams,
        probe_error = excluded.probe_error, scanned_at = excluded.scanned_at, book = excluded.book,
        stream_download_id = NULL";

/// What a profile did with a file: profile, position, duration, watched, when.
pub type Place = (i64, f64, Option<f64>, bool, i64);

/// A file found on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub rel_path: String,
    pub size: i64,
    pub mtime: i64,
}

struct Probed {
    rel_path: String,
    size: i64,
    mtime: i64,
    probe: Result<Probe, String>,
    /// `BookMeta` as JSON for book and audiobook libraries.
    book: Option<String>,
}

/// Probes one file of a library of `kind`: ffprobe for video and audio, the archive for e-books.
fn probe_file(
    kind: LibraryKind,
    ffprobe: &Path,
    root: &Path,
    rel_path: &str,
) -> (Result<Probe, String>, Option<String>) {
    let to_json = |m: &crate::books::BookMeta| serde_json::to_string(m).ok();
    match kind {
        LibraryKind::Movie | LibraryKind::Series => (
            probe::run(ffprobe, &root.join(rel_path)).map_err(|e| e.to_string()),
            None,
        ),
        LibraryKind::Book => match crate::books::read_ebook(root, rel_path) {
            Ok((container, meta)) => (
                Ok(Probe {
                    container: Some(container),
                    duration: None,
                    streams: Vec::new(),
                    tags: Default::default(),
                    chapters: Vec::new(),
                }),
                to_json(&meta),
            ),
            Err(e) => (Err(e), None),
        },
        LibraryKind::Audiobook => match probe::run(ffprobe, &root.join(rel_path)) {
            Ok(p) => {
                let meta = crate::books::from_audio(&p, root, rel_path);
                (Ok(p), to_json(&meta))
            }
            Err(e) => (Err(e.to_string()), None),
        },
    }
}

/// How the catalog tells whether a file is still the same.
fn size_and_mtime(meta: &std::fs::Metadata) -> (i64, i64) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    (i64::try_from(meta.len()).unwrap_or(i64::MAX), mtime)
}

/// Whether another file is at `path` than the one the catalog knows: it was replaced and no scan
/// has seen that yet. A missing file is not another one.
pub(crate) fn replaced_on_disk(path: &Path, size: i64, mtime: i64) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| size_and_mtime(&meta) != (size, mtime))
}

/// Recursively lists files with one of `extensions`. Hidden entries (including
/// `.symmedia-trash`) and symlinked directories are skipped, so loops cannot occur.
pub fn walk(root: &Path, extensions: &[&str]) -> std::io::Result<Vec<Found>> {
    let (found, unreadable) = walk_readable(root, extensions)?;
    match unreadable.into_iter().next() {
        Some((dir, e)) => Err(std::io::Error::new(e.kind(), format!("{dir}: {e}"))),
        None => Ok(found),
    }
}

/// A folder below the root, relative to it, and why it could not be read.
type Unreadable = (String, std::io::Error);

/// [`walk`] that goes on past folders below `root` it cannot read and names them.
fn walk_readable(
    root: &Path,
    extensions: &[&str],
) -> std::io::Result<(Vec<Found>, Vec<Unreadable>)> {
    let mut found = Vec::new();
    let mut unreadable = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).and_then(|d| d.collect::<Result<Vec<_>, _>>());
        let entries = match entries {
            Ok(entries) => entries,
            Err(e) if dir == root => return Err(e),
            Err(e) => {
                let rel = dir.strip_prefix(root).unwrap_or(&dir);
                unreadable.push((rel.to_string_lossy().into_owned(), e));
                continue;
            }
        };
        for entry in entries {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let file_type = entry.file_type()?;
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            if !crate::books::has_extension(name, extensions) {
                continue;
            }
            // Follows file symlinks; a dangling link is skipped.
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let Some(rel) = rel.to_str() else { continue };
            let (size, mtime) = size_and_mtime(&meta);
            found.push(Found {
                rel_path: rel.to_owned(),
                size,
                mtime,
            });
        }
    }
    found.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok((found, unreadable))
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct ScanReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub failed: Vec<ScanFailure>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ScanFailure {
    pub path: String,
    pub error: String,
}

/// What a scan must do, given the disk listing and the stored index.
pub struct ScanPlan {
    pub to_probe: Vec<(Found, bool)>,
    /// Files that only have another name now: the path they had, and where they are.
    pub moved: Vec<(String, String)>,
    pub removed: Vec<String>,
    pub unchanged: usize,
}

/// Stored rows: path to (size, mtime, probed successfully).
pub type Index = HashMap<String, (i64, i64, bool)>;

/// Failed probes are retried on every scan. A file that is gone from its path and one with the
/// same size and time that is new at another are the same file, as long as nothing else has them:
/// a place given to the wrong film is worse than one that is lost.
pub fn plan(found: Vec<Found>, index: &Index) -> ScanPlan {
    let on_disk: HashSet<&str> = found.iter().map(|f| f.rel_path.as_str()).collect();
    let mut removed: Vec<String> = index
        .keys()
        .filter(|rel| !on_disk.contains(rel.as_str()))
        .cloned()
        .collect();
    removed.sort();
    let mut same: HashMap<(i64, i64), usize> = HashMap::new();
    for file in &found {
        *same.entry((file.size, file.mtime)).or_default() += 1;
    }
    let mut unchanged = 0;
    let mut to_probe = Vec::new();
    for file in found {
        match index.get(&file.rel_path) {
            Some((size, mtime, true)) if *size == file.size && *mtime == file.mtime => {
                unchanged += 1
            }
            Some(_) => to_probe.push((file, false)),
            None => to_probe.push((file, true)),
        }
    }
    let mut gone: HashMap<(i64, i64), Vec<String>> = HashMap::new();
    for rel in &removed {
        if let (size, mtime, true) = index[rel] {
            gone.entry((size, mtime)).or_default().push(rel.clone());
        }
    }
    let mut moved = Vec::new();
    to_probe.retain(|(file, new)| {
        let key = (file.size, file.mtime);
        match gone.get(&key).map(Vec::as_slice) {
            Some([from]) if *new && same[&key] == 1 => {
                moved.push((from.clone(), file.rel_path.clone()));
                false
            }
            _ => true,
        }
    });
    let left: HashSet<&str> = moved.iter().map(|(from, _)| from.as_str()).collect();
    removed.retain(|rel| !left.contains(rel.as_str()));
    ScanPlan {
        to_probe,
        moved,
        removed,
        unchanged,
    }
}

/// Lists, probes and stores. Probing runs without holding the store lock.
pub async fn scan(
    state: &crate::server::AppState,
    library: &Library,
    ffprobe: PathBuf,
) -> Result<ScanReport, crate::api::ApiError> {
    use crate::api::ApiError;
    let root = PathBuf::from(&library.path);
    let index = state
        .with_store(|s| s.file_index(library.id))?
        .map_err(ApiError::internal)?;
    let kind = library.kind;
    let (plan, probed, unreadable) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        let (found, unreadable) = walk_readable(&root, kind.extensions())?;
        // A disk that is not mounted leaves its empty mount point: nothing in there says that
        // the files are gone.
        if found.is_empty() && !index.is_empty() && std::fs::read_dir(&root)?.next().is_none() {
            return Err(std::io::Error::other(format!(
                "it is empty, but {} files are known; is its disk connected?",
                index.len()
            )));
        }
        let mut plan = plan(found, &index);
        // The same for a folder that cannot be read.
        plan.removed.retain(|rel| {
            !unreadable
                .iter()
                .any(|(dir, _)| Path::new(rel).starts_with(dir))
        });
        let probed: Vec<(Probed, bool)> = plan
            .to_probe
            .iter()
            .map(|(file, new)| {
                let (probe, book) = probe_file(kind, &ffprobe, &root, &file.rel_path);
                (
                    Probed {
                        rel_path: file.rel_path.clone(),
                        size: file.size,
                        mtime: file.mtime,
                        probe,
                        book,
                    },
                    *new,
                )
            })
            .collect();
        Ok((plan, probed, unreadable))
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(|e| {
        ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "library_unreadable",
            format!("library folder cannot be read: {e}"),
        )
    })?;
    let mut report = ScanReport {
        unchanged: plan.unchanged,
        updated: plan.moved.len(),
        removed: plan.removed.len(),
        failed: unreadable
            .into_iter()
            .map(|(path, e)| ScanFailure {
                path,
                error: e.to_string(),
            })
            .collect(),
        ..ScanReport::default()
    };
    for (item, new) in &probed {
        if let Err(error) = &item.probe {
            report.failed.push(ScanFailure {
                path: item.rel_path.clone(),
                error: error.clone(),
            });
        }
        if *new {
            report.added += 1;
        } else {
            report.updated += 1;
        }
    }
    let items: Vec<Probed> = probed.into_iter().map(|(p, _)| p).collect();
    state
        .with_store(|s| s.apply_scan(library.id, &items, &plan))?
        .map_err(ApiError::internal)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_name_has_no_extension() {
        let told = |name: &str| extension(name).unwrap_or_default();
        assert_eq!(told("Film.2020.MKV"), "mkv");
        assert_eq!(
            (told("x.7z").as_str(), told("x.7z.001").as_str()),
            ("7z", "001")
        );
        for name in [
            "a1b2c3",
            "Film.2020",
            "F.1080p.H264-GRP",
            "F.WEB.x265",
            "Dr. No",
            "f.",
        ] {
            assert_eq!(extension(name), None, "{name}");
        }
    }

    #[test]
    fn walk_finds_videos_and_skips_hidden_and_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Serie/Staffel 1")).unwrap();
        std::fs::create_dir_all(root.join(".symmedia-trash")).unwrap();
        std::fs::write(root.join("Film (2020).MKV"), b"x").unwrap();
        std::fs::write(root.join("Serie/Staffel 1/S01E01.mp4"), b"xx").unwrap();
        std::fs::write(root.join("Serie/poster.jpg"), b"x").unwrap();
        std::fs::write(root.join(".symmedia-trash/alt.mkv"), b"x").unwrap();
        std::fs::write(root.join(".hidden.mkv"), b"x").unwrap();
        let found: Vec<_> = walk(root, VIDEO_EXTENSIONS)
            .unwrap()
            .into_iter()
            .map(|f| (f.rel_path, f.size))
            .collect();
        assert_eq!(
            found,
            vec![
                ("Film (2020).MKV".to_owned(), 1),
                ("Serie/Staffel 1/S01E01.mp4".to_owned(), 2)
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn walk_does_not_follow_directory_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("a")).unwrap();
        std::fs::write(root.join("a/x.mkv"), b"x").unwrap();
        std::os::unix::fs::symlink(root, root.join("a/loop")).unwrap();
        assert_eq!(walk(root, VIDEO_EXTENSIONS).unwrap().len(), 1);
    }

    #[test]
    fn plan_detects_new_changed_unchanged_removed() {
        let found = vec![
            Found {
                rel_path: "new.mkv".into(),
                size: 1,
                mtime: 1,
            },
            Found {
                rel_path: "same.mkv".into(),
                size: 2,
                mtime: 2,
            },
            Found {
                rel_path: "changed.mkv".into(),
                size: 3,
                mtime: 9,
            },
            Found {
                rel_path: "failed.mkv".into(),
                size: 5,
                mtime: 5,
            },
        ];
        let index: Index = [
            ("same.mkv".to_owned(), (2, 2, true)),
            ("changed.mkv".to_owned(), (3, 3, true)),
            ("gone.mkv".to_owned(), (4, 4, true)),
            ("failed.mkv".to_owned(), (5, 5, false)),
        ]
        .into();
        let plan = plan(found, &index);
        assert_eq!(plan.unchanged, 1);
        assert_eq!(plan.removed, vec!["gone.mkv"]);
        let probe: Vec<_> = plan
            .to_probe
            .iter()
            .map(|(f, new)| (f.rel_path.as_str(), *new))
            .collect();
        assert_eq!(
            probe,
            vec![
                ("new.mkv", true),
                ("changed.mkv", false),
                ("failed.mkv", false)
            ]
        );
    }

    /// B is gone and C looks like it, but so does the film that stays: C may be the one that was
    /// there before. Alone it is B under another name.
    #[test]
    fn a_twin_that_stays_leaves_a_move_open() {
        let file = |rel_path: &str| Found {
            rel_path: rel_path.into(),
            size: 7,
            mtime: 7,
        };
        let row = |rel_path: &str| (rel_path.to_owned(), (7, 7, true));
        let twins = plan(
            vec![file("A.mkv"), file("C.mkv")],
            &[row("A.mkv"), row("B.mkv")].into(),
        );
        assert_eq!(
            (twins.moved.len(), twins.removed),
            (0, vec!["B.mkv".into()])
        );
        let alone = plan(vec![file("C.mkv")], &[row("B.mkv")].into());
        assert_eq!(alone.moved, [("B.mkv".into(), "C.mkv".into())]);
    }

    #[test]
    fn scope_sql() {
        assert_eq!(library_scope(&Libraries::All, "id"), "");
        assert_eq!(library_scope(&Libraries::Only([].into()), "id"), " AND 0");
        assert_eq!(
            library_scope(&Libraries::Only([3, 1].into()), "x"),
            " AND x IN (1, 3)"
        );
    }

    #[test]
    fn unmatched_file_count_matches_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let l1 = store
            .create_library("Movies", LibraryKind::Movie, "/movies", &[], &[])
            .unwrap()
            .unwrap();
        let l2 = store
            .create_library("Series", LibraryKind::Series, "/series", &[], &[])
            .unwrap()
            .unwrap();
        store
            .conn()
            .execute_batch(&format!(
                "INSERT INTO title (id, kind, name, created_at, updated_at) VALUES (1, 'movie', 'Matched', 0, 0);
                 INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, match_state, title_id) VALUES
                   ({l1}, 'a.mkv', 1, 0, 0, 'unmatched', NULL),
                   ({l1}, 'b.mkv', 1, 0, 0, 'unmatched', NULL),
                   ({l1}, 'c.mkv', 1, 0, 0, 'matched', 1),
                   ({l2}, 's.mkv', 1, 0, 0, 'unmatched', NULL);"
            ))
            .unwrap();
        for scope in [
            Libraries::All,
            Libraries::Only([l1].into()),
            Libraries::Only([l2].into()),
            Libraries::Only([].into()),
        ] {
            assert_eq!(
                store.unmatched_file_count(&scope).unwrap(),
                store.files(&scope, None, true).unwrap().len()
            );
        }
    }

    /// Places and "watched" marks hang on the row of a file: it only goes with the file itself.
    #[cfg(unix)]
    mod rows {
        use std::os::unix::fs::PermissionsExt;

        use super::*;
        use crate::api::ApiError;
        use crate::server::AppState;
        use crate::server::testing::{fake_ffprobe, state};

        struct Fixture {
            dir: tempfile::TempDir,
            state: AppState,
            library: Library,
            root: PathBuf,
        }

        const A: &str = "A (2020).mkv";
        const B: &str = "Alt/B (2021).mkv";

        /// Two scanned films, both watched to the first minute.
        async fn fixture() -> Fixture {
            let (dir, state) = state();
            let state = state.with_ffprobe(fake_ffprobe(dir.path()));
            let root = dir.path().join("Filme");
            std::fs::create_dir_all(root.join("Alt")).unwrap();
            for name in [A, B] {
                std::fs::write(root.join(name), name).unwrap();
            }
            let library = state
                .with_store(|s| {
                    let path = root.to_str().unwrap();
                    let id = s
                        .create_library("Filme", LibraryKind::Movie, path, &[], &[])
                        .unwrap()
                        .unwrap();
                    s.library(id, &Libraries::All).unwrap().unwrap()
                })
                .unwrap();
            let f = Fixture {
                dir,
                state,
                library,
                root,
            };
            assert_eq!(f.scan().await.unwrap().added, 2);
            f.sql(
                "INSERT INTO account (id, name, kind, password_hash, status, permissions, created_at)
                     VALUES (1, 'Daniel', 'owner', 'x', 'active', '{}', 0);
                 INSERT INTO profile (id, account_id, name) VALUES (1, 1, 'Daniel');
                 INSERT INTO title (id, kind, name, created_at, updated_at)
                     VALUES (1, 'movie', 'A', 0, 0);
                 UPDATE media_file SET match_state = 'matched', title_id = 1, match_checked_at = 1;
                 INSERT INTO progress (profile_id, file_id, position, duration, updated_at)
                     SELECT 1, id, 60, 600, 1 FROM media_file;",
            );
            f
        }

        impl Fixture {
            async fn scan(&self) -> Result<ScanReport, ApiError> {
                scan(
                    &self.state,
                    &self.library,
                    self.state.ffprobe().to_path_buf(),
                )
                .await
            }

            fn sql(&self, sql: &str) {
                self.state
                    .with_store(|s| s.conn().execute_batch(sql))
                    .unwrap()
                    .unwrap();
            }

            /// The files somebody has a place in.
            fn places(&self) -> Vec<String> {
                self.state
                    .with_store(|s| {
                        let mut st = s
                            .conn()
                            .prepare(
                                "SELECT f.rel_path FROM progress p JOIN media_file f ON f.id = p.file_id
                                 WHERE p.position = 60 ORDER BY f.rel_path",
                            )
                            .unwrap();
                        let rows = st.query_map([], |r| r.get(0)).unwrap();
                        rows.collect::<Result<_, _>>().unwrap()
                    })
                    .unwrap()
            }
        }

        /// A disk that is not mounted leaves its empty mount point behind.
        #[tokio::test]
        async fn an_empty_mount_point_takes_nothing_away() {
            let f = fixture().await;
            let disk = f.dir.path().join("disk");
            std::fs::rename(&f.root, &disk).unwrap();
            std::fs::create_dir(&f.root).unwrap();
            let err = f.scan().await.unwrap_err();
            assert!(err.message().contains("empty"), "{}", err.message());
            assert_eq!(f.places(), [A, B]);

            std::fs::remove_dir(&f.root).unwrap();
            std::fs::rename(&disk, &f.root).unwrap();
            let report = f.scan().await.unwrap();
            assert_eq!((report.unchanged, report.removed), (2, 0));
            // A film deleted from a folder that is there leaves as before, the last one too.
            for (name, left) in [(B, vec![A]), (A, vec![])] {
                std::fs::remove_file(f.root.join(name)).unwrap();
                assert_eq!(f.scan().await.unwrap().removed, 1);
                assert_eq!(f.places(), left);
            }
        }

        #[tokio::test]
        async fn a_moved_file_keeps_its_row_and_is_matched_again() {
            let f = fixture().await;
            let (sorted, renamed) = ("A (2020)/A (2020).mkv", "Alt/Besser (2021).mkv");
            std::fs::create_dir(f.root.join("A (2020)")).unwrap();
            for (from, to) in [(A, sorted), (B, renamed)] {
                std::fs::rename(f.root.join(from), f.root.join(to)).unwrap();
            }
            let report = f.scan().await.unwrap();
            assert_eq!((report.added, report.updated, report.removed), (0, 2, 0));
            assert_eq!(f.places(), [sorted, renamed]);
            // The name says which film it is, so the match run looks at it again.
            let waiting = f
                .state
                .with_store(|s| s.pending_matches(f.library.id, false))
                .unwrap()
                .unwrap();
            assert_eq!(waiting.len(), 2);
        }

        /// Two files that look the same: nobody can say which one went where.
        #[tokio::test]
        async fn a_move_that_is_not_clear_is_a_new_file() {
            let f = fixture().await;
            f.sql("UPDATE media_file SET size = 12, mtime = 1");
            let time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
            for (from, to) in [(A, "C.mkv"), (B, "D.mkv")] {
                std::fs::remove_file(f.root.join(from)).unwrap();
                std::fs::write(f.root.join(to), b"twelve bytes").unwrap();
                let file = std::fs::File::options()
                    .write(true)
                    .open(f.root.join(to))
                    .unwrap();
                file.set_modified(time).unwrap();
            }
            let report = f.scan().await.unwrap();
            assert_eq!((report.added, report.removed), (2, 2));
            assert!(f.places().is_empty());
        }

        /// #81: rows from before captions were looked for are probed again, once.
        #[tokio::test]
        async fn rows_without_a_word_on_captions_are_probed_again() {
            let f = fixture().await;
            let report = f.scan().await.unwrap();
            assert_eq!((report.updated, report.unchanged), (0, 2));
            f.sql("UPDATE media_file SET streams = json_remove(streams, '$[0].closed_captions')");
            let report = f.scan().await.unwrap();
            assert_eq!((report.updated, report.unchanged), (2, 0));
            let report = f.scan().await.unwrap();
            assert_eq!((report.updated, report.unchanged), (0, 2));
        }

        /// One folder without rights (`lost+found`) must not hide what is new elsewhere.
        #[tokio::test]
        async fn a_folder_that_cannot_be_read_keeps_its_files() {
            let f = fixture().await;
            let mode = |m| {
                let rights = std::fs::Permissions::from_mode(m);
                std::fs::set_permissions(f.root.join("Alt"), rights).unwrap();
            };
            mode(0o000);
            std::fs::write(f.root.join("C (2022).mkv"), b"new").unwrap();
            let report = f.scan().await;
            mode(0o755);
            let report = report.unwrap();
            assert_eq!((report.added, report.removed), (1, 0));
            assert_eq!(report.failed.len(), 1);
            assert_eq!(report.failed[0].path, "Alt");
            assert_eq!(f.places(), [A, B]);
        }
    }
}
