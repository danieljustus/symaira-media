//! Cover art (poster, backdrop, logo) and the overview text of titles (ADR 0006).
//!
//! Sources, best first: image files next to the media (Radarr, Sonarr, Plex, Jellyfin, Kodi
//! scrapers such as Mediarium and Audiobookshelf write them; zero network; the title logo
//! `clearlogo.png` comes from files only), for books the cover inside the files (EPUB cover image,
//! picture tag of audio files via ffmpeg; zero network), the plot in a Kodi `.nfo` file, TMDB with the owner's key (images and overview,
//! display only), TVmaze for series, Open Library for books. A background job per title looks
//! them up after a match; a backfill at server start and after a TMDB key change catches the
//! rest. Nothing here blocks a request: the HTTP side only serves what the jobs stored.
//!
//! Images from TMDB, TVmaze, Open Library and the book files themselves are copied to `<data dir>/artwork/<title>/<kind>.<ext>`;
//! local images stay where they are (`artwork.path` is absolute) and are served fresh. The
//! agent contract never carries images or TMDB text; the server filters them for agent keys.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::auth;
use crate::library::LibraryKind;
use crate::net::{Net, Reply, Request};
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Name of the TMDB key in the encrypted secret store.
pub const TMDB_SECRET: &str = "tmdb_api_key";
const TMDB_API: &str = "https://api.themoviedb.org/3";
const TMDB_IMAGES: &str = "https://image.tmdb.org/t/p";
const POSTER_SIZE: &str = "w780";
/// Discover rows show small covers.
const DISCOVER_POSTER_SIZE: &str = "w342";
const BACKDROP_SIZE: &str = "w1280";
const OPENLIBRARY_COVERS: &str = "https://covers.openlibrary.org";
/// A lookup that found nothing is repeated after a week.
pub const NONE_RETRY_SECS: i64 = 7 * 24 * 3600;
/// A lookup that failed (source unreachable) is repeated after an hour.
const FAILED_RETRY_SECS: i64 = 3600;
/// Largest image kept (a local 4K fan art stays far below).
const MAX_IMAGE_BYTES: u64 = 40 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtKind {
    Poster,
    Backdrop,
    /// Transparent title logo (`clearlogo.png`); local files only, never looked up online.
    Logo,
}

/// One slot per kind, indexed by `ArtKind::index`.
type Current = [Option<Art>; ArtKind::ALL.len()];

impl ArtKind {
    pub const ALL: [ArtKind; 3] = [ArtKind::Poster, ArtKind::Backdrop, ArtKind::Logo];
    /// The kinds the network can fill; only these decide whether a lookup is complete.
    const ONLINE: [ArtKind; 2] = [ArtKind::Poster, ArtKind::Backdrop];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Poster => "poster",
            Self::Backdrop => "backdrop",
            Self::Logo => "logo",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "poster" => Some(Self::Poster),
            "backdrop" => Some(Self::Backdrop),
            "logo" => Some(Self::Logo),
            _ => None,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Poster => 0,
            Self::Backdrop => 1,
            Self::Logo => 2,
        }
    }

    /// File names (without extension) of local images, best first.
    fn generic_names(self) -> &'static [&'static str] {
        match self {
            Self::Poster => &["poster", "folder", "cover"],
            Self::Backdrop => &["fanart", "backdrop", "background"],
            Self::Logo => &["clearlogo", "logo"],
        }
    }

    /// Suffixes after the media file's own name: `Film (2020)-poster.jpg`.
    fn stem_suffixes(self) -> &'static [&'static str] {
        match self {
            Self::Poster => &["-poster"],
            Self::Backdrop => &["-fanart"],
            Self::Logo => &["-clearlogo", "-logo"],
        }
    }

    /// File extensions of local images, best first (a logo needs transparency: PNG first).
    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Logo => &["png", "jpg", "jpeg"],
            _ => &["jpg", "jpeg", "png"],
        }
    }
}

/// Relative URL clients load an image from; `version` changes with the image.
pub fn url(title_id: i64, kind: ArtKind, version: &str) -> String {
    format!(
        "/api/v1/titles/{title_id}/artwork/{}?v={version}",
        kind.as_str()
    )
}

/// The URL for an optional stored version (a row without an image has none).
pub fn art_url(title_id: i64, kind: ArtKind, version: Option<String>) -> Option<String> {
    version.map(|v| url(title_id, kind, &v))
}

/// The image chosen for a title and kind.
#[derive(Clone, Debug, PartialEq)]
pub struct Art {
    pub source: String,
    pub path: String,
    pub mime: String,
    pub version: String,
    /// Width divided by height, read from the JPEG or PNG header; `None` when unknown (WebP,
    /// rows from before it was recorded).
    pub aspect: Option<f64>,
}

/// What the lookups need to know about a title.
#[derive(Clone, Debug)]
struct ArtTitle {
    kind: String,
    wikidata_id: Option<String>,
    tvmaze_id: Option<i64>,
    imdb_id: Option<String>,
    openlibrary_id: Option<String>,
    has_overview: bool,
}

/// One media file of a title: library folder, library kind and the path inside it.
type ArtFile = (PathBuf, LibraryKind, String);

impl Store {
    pub fn artwork(&self, title_id: i64, kind: ArtKind) -> Result<Option<Art>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT source, path, mime, version, aspect FROM artwork
                 WHERE title_id = ?1 AND kind = ?2",
                params![title_id, kind.as_str()],
                |r| {
                    Ok(Art {
                        source: r.get(0)?,
                        path: r.get(1)?,
                        mime: r.get(2)?,
                        version: r.get(3)?,
                        aspect: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    fn put_artwork(&self, title_id: i64, kind: ArtKind, art: &Art) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO artwork (title_id, kind, source, path, mime, version, aspect, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (title_id, kind) DO UPDATE SET source = excluded.source,
                path = excluded.path, mime = excluded.mime, version = excluded.version,
                aspect = excluded.aspect, fetched_at = excluded.fetched_at",
            params![
                title_id,
                kind.as_str(),
                art.source,
                art.path,
                art.mime,
                art.version,
                art.aspect,
                auth::now()
            ],
        )?;
        Ok(())
    }

    /// The files of a book title that may carry a cover: library folder, path inside it and
    /// whether the probe saw a picture stream (ffprobe lists an attached cover of an audio file
    /// as a video stream), in natural order.
    fn embedded_sources(&self, id: i64) -> Result<Vec<EmbeddedSource>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT l.path, f.rel_path, EXISTS (SELECT 1 FROM json_each(f.streams)
                    WHERE json_extract(value, '$.kind') = 'video')
             FROM media_file f JOIN library l ON l.id = f.library_id WHERE f.title_id = ?1",
        )?;
        let rows = stmt.query_map([id], |r| {
            Ok(EmbeddedSource {
                root: PathBuf::from(r.get::<_, String>(0)?),
                rel_path: r.get(1)?,
                picture_stream: r.get(2)?,
            })
        })?;
        let mut list: Vec<EmbeddedSource> = rows.collect::<Result<_, _>>()?;
        list.sort_by(|a, b| natural_cmp(&a.rel_path, &b.rel_path));
        Ok(list)
    }

    fn drop_artwork(&self, title_id: i64, kind: ArtKind) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM artwork WHERE title_id = ?1 AND kind = ?2",
            params![title_id, kind.as_str()],
        )?;
        Ok(())
    }

    fn record_lookup(
        &self,
        title_id: i64,
        next_check_at: Option<i64>,
        with_tmdb: bool,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO artwork_lookup (title_id, checked_at, next_check_at, with_tmdb)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (title_id) DO UPDATE SET checked_at = excluded.checked_at,
                next_check_at = excluded.next_check_at, with_tmdb = excluded.with_tmdb",
            params![title_id, auth::now(), next_check_at, with_tmdb],
        )?;
        Ok(())
    }

    /// A title whose local image went away looks again at once (the next backfill).
    fn mark_lookup_due(&self, title_id: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE artwork_lookup SET next_check_at = 0 WHERE title_id = ?1",
            [title_id],
        )?;
        Ok(())
    }

    /// Titles with files that were never looked up, or whose next lookup is due.
    pub fn artwork_due(&self, now: i64, limit: i64) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT t.id FROM title t
             WHERE EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id)
               AND (NOT EXISTS (SELECT 1 FROM artwork_lookup l WHERE l.title_id = t.id)
                    OR EXISTS (SELECT 1 FROM artwork_lookup l WHERE l.title_id = t.id
                               AND l.next_check_at IS NOT NULL AND l.next_check_at <= ?1))
             ORDER BY t.id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![now, limit], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The TMDB key was set or changed: titles that lack something (or never asked TMDB) are
    /// due again.
    pub fn reset_artwork_lookups(&self) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE artwork_lookup SET next_check_at = 0
             WHERE (next_check_at IS NOT NULL OR with_tmdb = 0)
               AND title_id IN (SELECT id FROM title WHERE kind != 'book')",
            [],
        )?;
        Ok(())
    }

    /// Whether a TMDB key is stored (never the key itself).
    pub fn tmdb_key_set(&self) -> Result<bool, StoreError> {
        Ok(self.secret_names()?.iter().any(|n| n == TMDB_SECRET))
    }

    /// Whether a movie lacks a poster while no TMDB key is stored: movies have no other source
    /// than an image next to the file, so the owner should learn why covers are missing (#8).
    pub fn posters_need_tmdb_key(&self) -> Result<bool, StoreError> {
        if self.tmdb_key_set()? {
            return Ok(false);
        }
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM title t WHERE t.kind = 'movie' AND NOT EXISTS
                 (SELECT 1 FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster'))",
            [],
            |r| r.get(0),
        )?)
    }

    /// Stores or clears the TMDB key; the titles are looked at again either way something
    /// new can be found (a cleared key keeps what TMDB already gave).
    pub fn set_tmdb_key(&self, key: Option<&str>) -> Result<(), StoreError> {
        self.forget_service_status(crate::services::Source::Tmdb)?;
        match key {
            Some(key) => {
                self.put_secret(TMDB_SECRET, key.as_bytes())?;
                // Trailers not found with the old key (or none) are looked up again (D105).
                self.conn()
                    .execute("DELETE FROM tmdb_trailer WHERE youtube_id IS NULL", [])?;
                self.reset_artwork_lookups()
            }
            None => self.delete_secret(TMDB_SECRET),
        }
    }

    pub(crate) fn tmdb_key(&self) -> Option<String> {
        self.get_secret(TMDB_SECRET)
            .ok()
            .flatten()
            .and_then(|b| String::from_utf8(b).ok())
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
    }

    fn art_title(&self, id: i64) -> Result<Option<ArtTitle>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT kind, wikidata_id, tvmaze_id, imdb_id, openlibrary_id, overview IS NOT NULL
                 FROM title WHERE id = ?1",
                [id],
                |r| {
                    Ok(ArtTitle {
                        kind: r.get(0)?,
                        wikidata_id: r.get(1)?,
                        tvmaze_id: r.get(2)?,
                        imdb_id: r.get(3)?,
                        openlibrary_id: r.get(4)?,
                        has_overview: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    fn art_files(&self, id: i64) -> Result<Vec<ArtFile>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT l.path, l.kind, f.rel_path FROM media_file f JOIN library l ON l.id = f.library_id
             WHERE f.title_id = ?1 ORDER BY f.rel_path",
        )?;
        let rows = stmt.query_map([id], |r| {
            Ok((
                PathBuf::from(r.get::<_, String>(0)?),
                LibraryKind::parse(&r.get::<_, String>(1)?),
                r.get::<_, String>(2)?,
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn art_titles_in(&self, library: Option<i64>) -> Result<Vec<i64>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT DISTINCT title_id FROM media_file
             WHERE title_id IS NOT NULL AND (?1 IS NULL OR library_id = ?1) ORDER BY title_id",
        )?;
        let rows = stmt.query_map([library], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn set_overview(&self, title_id: i64, text: &str) -> Result<(), StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        tx.execute(
            "UPDATE title SET overview = ?2 WHERE id = ?1",
            params![title_id, text],
        )?;
        tx.execute(
            "INSERT INTO field_source (title_id, field, source, fetched_at) VALUES (?1, 'overview', 'tmdb', ?2)
             ON CONFLICT (title_id, field) DO UPDATE SET source = excluded.source, fetched_at = excluded.fetched_at",
            params![title_id, auth::now()],
        )?;
        tx.commit()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// Images: format, local files
// ---------------------------------------------------------------------------------------

/// Mime type and extension by the first bytes; only JPEG, PNG and WebP count as images.
fn sniff(head: &[u8]) -> Option<(&'static str, &'static str)> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(("image/png", "png"))
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

fn short_hash(text: &str) -> String {
    hex::encode(&Sha256::digest(text.as_bytes())[..6])
}

/// Version of a local file: changes with its path, size and modification time.
fn local_version(path: &Path, meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    short_hash(&format!("{}|{mtime}|{}", path.display(), meta.len()))
}

fn local_art(path: &Path) -> Option<Art> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 16];
    let n = file.read(&mut head).ok()?;
    let (mime, _) = sniff(&head[..n])?;
    Some(Art {
        source: "local".into(),
        path: path.to_string_lossy().into_owned(),
        mime: mime.into(),
        version: local_version(path, &meta),
        aspect: image_size(&mut file).and_then(|(w, h)| aspect(w, h)),
    })
}

/// Width divided by height, three decimals; `None` for an empty image.
fn aspect(width: u32, height: u32) -> Option<f64> {
    (width > 0 && height > 0)
        .then(|| (f64::from(width) / f64::from(height) * 1000.0).round() / 1000.0)
}

/// Pixel size of a PNG or JPEG from its headers (no decoding, no new crate); `None` for
/// anything else or a damaged file.
fn image_size<R: Read + Seek>(reader: &mut R) -> Option<(u32, u32)> {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut byte = [0u8; 1];
    let mut head = [0u8; 8];
    reader.seek(SeekFrom::Start(0)).ok()?;
    reader.read_exact(&mut head).ok()?;
    if head == PNG {
        // The IHDR chunk comes first: length, "IHDR", width, height.
        let mut ihdr = [0u8; 16];
        reader.read_exact(&mut ihdr).ok()?;
        if &ihdr[4..8] != b"IHDR" {
            return None;
        }
        let width = u32::from_be_bytes(ihdr[8..12].try_into().ok()?);
        let height = u32::from_be_bytes(ihdr[12..16].try_into().ok()?);
        return Some((width, height));
    }
    if head[..3] != [0xFF, 0xD8, 0xFF] {
        return None;
    }
    // JPEG: walk the marker segments up to the frame header (SOFn).
    reader.seek(SeekFrom::Start(2)).ok()?;
    for _ in 0..512 {
        reader.read_exact(&mut byte).ok()?;
        if byte[0] != 0xFF {
            continue;
        }
        let marker = loop {
            reader.read_exact(&mut byte).ok()?;
            if byte[0] != 0xFF {
                break byte[0];
            }
        };
        match marker {
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let mut len = [0u8; 2];
        reader.read_exact(&mut len).ok()?;
        let len = i64::from(u16::from_be_bytes(len));
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let mut frame = [0u8; 5];
            reader.read_exact(&mut frame).ok()?;
            let height = u32::from(u16::from_be_bytes([frame[1], frame[2]]));
            let width = u32::from(u16::from_be_bytes([frame[3], frame[4]]));
            return Some((width, height));
        }
        reader.seek(SeekFrom::Current(len - 2)).ok()?;
    }
    None
}

/// A folder to look into: `generic` names (`poster.jpg`) belong to the folder, `stem` names
/// (`<file>-poster.jpg`) to one media file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    pub(crate) dir: PathBuf,
    pub(crate) generic: bool,
    pub(crate) stem: Option<String>,
}

/// Where the images of a file's title may lie. A film or book: the folder of the file. A series:
/// the series' top folder above `Season xx`, and the file's own folder for its name. Files loose
/// in the library folder share it with others, so only their own name counts there.
pub(crate) fn spots(root: &Path, kind: LibraryKind, rel_path: &str) -> Vec<Spot> {
    let parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
    let Some((file, dirs)) = parts.split_last() else {
        return Vec::new();
    };
    let stem = Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned());
    let mut file_dir = root.to_path_buf();
    file_dir.extend(dirs);
    let mut list = Vec::new();
    if kind == LibraryKind::Series && !dirs.is_empty() {
        list.push(Spot {
            dir: root.join(dirs[0]),
            generic: true,
            stem: None,
        });
    }
    list.push(Spot {
        generic: !dirs.is_empty() && kind != LibraryKind::Series,
        dir: file_dir,
        stem,
    });
    list
}

/// File names of `dir` in lower case, to match case-insensitively.
pub(crate) fn listing(dir: &Path) -> HashMap<String, PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return HashMap::new();
    };
    entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_lowercase(), e.path()))
        .collect()
}

/// First existing image of `kind` among the spots, in the order the spots and names are listed.
fn find_local(files: &[ArtFile], kind: ArtKind) -> Option<PathBuf> {
    let mut listings: HashMap<PathBuf, HashMap<String, PathBuf>> = HashMap::new();
    for (root, library_kind, rel_path) in files {
        for spot in spots(root, *library_kind, rel_path) {
            let names = listings
                .entry(spot.dir.clone())
                .or_insert_with(|| listing(&spot.dir));
            let mut bases: Vec<String> = Vec::new();
            if spot.generic {
                bases.extend(kind.generic_names().iter().map(|n| (*n).to_owned()));
            }
            if let Some(stem) = &spot.stem {
                bases.extend(
                    kind.stem_suffixes()
                        .iter()
                        .map(|suffix| format!("{}{suffix}", stem.to_lowercase())),
                );
            }
            for base in bases {
                for ext in kind.extensions() {
                    if let Some(path) = names.get(&format!("{base}.{ext}"))
                        && local_art(path).is_some()
                    {
                        return Some(path.clone());
                    }
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------
// Covers uploaded for a book (D91)

/// The image a cover upload writes beside a book file: `<file stem>-poster.<ext>`, the name
/// [`find_local`] reads as the file's own poster.
pub(crate) fn stem_poster(root: &Path, rel_path: &str, ext: &str) -> Option<PathBuf> {
    let stem = Path::new(rel_path).file_stem()?.to_string_lossy();
    Some(folder(root, rel_path).join(format!("{stem}-poster.{ext}")))
}

/// Whether a book file already has a cover beside it: its own `<stem>-poster` image, or a
/// generic `poster`/`folder`/`cover` of its folder. A file loose in a shared folder
/// (`Importiert/`, the library root) owns only its stem name; a generic image there is the
/// folder's, so a new stem poster may still be written.
pub(crate) fn has_book_cover(root: &Path, rel_path: &str) -> bool {
    let Some(stem) = Path::new(rel_path).file_stem() else {
        return false;
    };
    let stem = stem.to_string_lossy().to_lowercase();
    let dir = folder(root, rel_path);
    let names = listing(&dir);
    let mut bases: Vec<String> = ArtKind::Poster
        .stem_suffixes()
        .iter()
        .map(|suffix| format!("{stem}{suffix}"))
        .collect();
    if !shared_folder(root, rel_path) {
        bases.extend(
            ArtKind::Poster
                .generic_names()
                .iter()
                .map(|name| (*name).to_owned()),
        );
    }
    bases.iter().any(|base| {
        ArtKind::Poster
            .extensions()
            .iter()
            .filter_map(|ext| names.get(&format!("{base}.{ext}")))
            .any(|path| local_art(path).is_some())
    })
}

/// The folder of a media file inside the library.
fn folder(root: &Path, rel_path: &str) -> PathBuf {
    root.join(Path::new(rel_path).parent().unwrap_or(Path::new("")))
}

/// A folder many files share (the library root, `Importiert/`): its generic images belong to
/// nobody in particular.
fn shared_folder(root: &Path, rel_path: &str) -> bool {
    let dir = folder(root, rel_path);
    dir == root
        || dir
            .file_name()
            .is_some_and(|name| crate::books::is_placeholder_folder(&name.to_string_lossy()))
}

// ---------------------------------------------------------------------------------------
// Covers embedded in book files (EPUB, audio tags)
// ---------------------------------------------------------------------------------------

/// Largest embedded cover taken (a cover is a few hundred KB; this keeps a bomb out).
const MAX_EMBEDDED_BYTES: u64 = 20 * 1024 * 1024;
/// ffmpeg gets this long to hand over a cover picture.
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 15 });

/// A book file that may carry a cover, see `Store::embedded_sources`.
#[derive(Clone, Debug)]
struct EmbeddedSource {
    root: PathBuf,
    rel_path: String,
    /// The probe saw a picture stream: the file has an attached cover.
    picture_stream: bool,
}

/// `Track 2` before `Track 10`, upper and lower case alike.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        match (a.first(), b.first()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na = a.iter().take_while(|c| c.is_ascii_digit()).count();
                let nb = b.iter().take_while(|c| c.is_ascii_digit()).count();
                let strip = |d: &[u8]| {
                    let zeros = d.iter().take_while(|c| **c == b'0').count();
                    d[zeros..].to_vec()
                };
                let (da, db) = (strip(&a[..na]), strip(&b[..nb]));
                match da.len().cmp(&db.len()).then_with(|| da.cmp(&db)) {
                    Ordering::Equal => (a, b) = (&a[na..], &b[nb..]),
                    other => return other,
                }
            }
            (Some(x), Some(y)) => match x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()) {
                Ordering::Equal => (a, b) = (&a[1..], &b[1..]),
                other => return other,
            },
        }
    }
}

/// An entry of the archive, at most `limit` bytes (the declared size is not trusted).
fn zip_entry(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    limit: u64,
) -> Option<Vec<u8>> {
    let entry = archive.by_name(name).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut buf = Vec::new();
    entry.take(limit + 1).read_to_end(&mut buf).ok()?;
    (buf.len() as u64 <= limit).then_some(buf)
}

fn is_jpeg_or_png(bytes: &[u8]) -> bool {
    matches!(sniff(bytes), Some(("image/jpeg" | "image/png", _)))
}

/// The cover of an EPUB: the manifest item with the property `cover-image` (EPUB 3), else the
/// item `<meta name="cover" content="ID">` names (EPUB 2), else an image whose id or file name
/// says `cover`. Only JPEG and PNG; an href that leaves the archive is never followed.
fn epub_cover(path: &Path) -> Option<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let container = crate::books::tree(&zip_entry(
        &mut archive,
        "META-INF/container.xml",
        crate::books::MAX_XML,
    )?)
    .ok()?;
    let opf_path = container
        .find_all("rootfile")
        .into_iter()
        .find_map(|r| r.attr("full-path"))
        .and_then(|p| crate::books::resolve("", p))?;
    let opf =
        crate::books::tree(&zip_entry(&mut archive, &opf_path, crate::books::MAX_XML)?).ok()?;
    let items = opf.find_all("item");
    let is_image = |item: &crate::books::Node| {
        item.attr("media-type")
            .is_some_and(|t| matches!(t, "image/jpeg" | "image/jpg" | "image/png"))
    };
    let mut candidates: Vec<&crate::books::Node> = items
        .iter()
        .copied()
        .filter(|i| {
            i.attr("properties")
                .is_some_and(|p| p.split_whitespace().any(|x| x == "cover-image"))
        })
        .collect();
    if let Some(id) = opf
        .find_all("meta")
        .into_iter()
        .find(|m| m.attr("name") == Some("cover"))
        .and_then(|m| m.attr("content"))
    {
        candidates.extend(items.iter().copied().filter(|i| i.attr("id") == Some(id)));
    }
    candidates.extend(items.iter().copied().filter(|i| {
        is_image(i)
            && [i.attr("id"), i.attr("href")]
                .into_iter()
                .flatten()
                .any(|v| v.to_ascii_lowercase().contains("cover"))
    }));
    for item in candidates {
        if !is_image(item) {
            continue;
        }
        let Some(full) = item
            .attr("href")
            .and_then(|h| crate::books::resolve(&opf_path, h))
            .filter(|f| !f.is_empty() && !f.contains('#'))
        else {
            continue;
        };
        if let Some(bytes) = zip_entry(&mut archive, &full, MAX_EMBEDDED_BYTES)
            && is_jpeg_or_png(&bytes)
        {
            return Some(bytes);
        }
    }
    None
}

/// ffmpeg arguments that print the attached picture of `file` to stdout: the stream as it is,
/// or (`reencode`) as JPEG for pictures in a format that cannot be copied out.
fn cover_args(file: &Path, reencode: bool) -> Vec<OsString> {
    // A relative path starting with `-` would pass for an option.
    let input = if file.is_absolute() {
        file.to_path_buf()
    } else {
        Path::new(".").join(file)
    };
    let mut args: Vec<OsString> = ["-v", "error", "-nostdin", "-i"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.push(input.into_os_string());
    let rest: &[&str] = if reencode {
        &[
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-c:v",
            "mjpeg",
            "-q:v",
            "2",
        ]
    } else {
        &["-map", "0:v:0", "-frames:v", "1", "-c:v", "copy"]
    };
    args.extend(rest.iter().map(OsString::from));
    args.extend(["-f", "image2pipe", "-"].map(OsString::from));
    args
}

/// Runs ffmpeg for at most `EXTRACT_TIMEOUT` and returns what it printed (at most
/// `MAX_EMBEDDED_BYTES`); `None` when it cannot start, fails or takes too long.
fn run_capture(ffmpeg: &Path, args: &[OsString]) -> Option<Vec<u8>> {
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        stdout
            .take(MAX_EMBEDDED_BYTES + 1)
            .read_to_end(&mut out)
            .map(|_| out)
    });
    let deadline = Instant::now() + EXTRACT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let out = reader.join().ok()?.ok()?;
    (status.success() && out.len() as u64 <= MAX_EMBEDDED_BYTES).then_some(out)
}

/// The picture attached to an audio file (ID3 `APIC`, MP4 `covr`, FLAC and Ogg pictures).
fn audio_cover(ffmpeg: &Path, file: &Path) -> Option<Vec<u8>> {
    [false, true].into_iter().find_map(|reencode| {
        run_capture(ffmpeg, &cover_args(file, reencode)).filter(|bytes| is_jpeg_or_png(bytes))
    })
}

/// The embedded cover of a book: the first EPUB with one, else the first audio file with a
/// picture stream (natural order of the paths; many MP3 parts share one cover). ffmpeg is the
/// separate process of D40; where it is missing, audio files simply give nothing.
fn embedded_cover(ffmpeg: &Path, sources: &[EmbeddedSource]) -> Option<Vec<u8>> {
    let epub = sources
        .iter()
        .filter(|s| crate::books::has_extension(&s.rel_path, &["epub"]))
        .find_map(|s| epub_cover(&s.root.join(&s.rel_path)));
    epub.or_else(|| {
        let first = sources.iter().find(|s| {
            s.picture_stream
                && crate::books::has_extension(&s.rel_path, crate::books::AUDIO_EXTENSIONS)
        })?;
        audio_cover(ffmpeg, &first.root.join(&first.rel_path))
    })
}

// ---------------------------------------------------------------------------------------
// Overview from Kodi NFO files
// ---------------------------------------------------------------------------------------

/// An NFO is a few KB of XML; anything near this size is not one.
const MAX_NFO_BYTES: u64 = 1024 * 1024;

/// Text of the first non-empty `<tag>…</tag>` of a Kodi NFO: CDATA taken as it is, the five XML
/// entities and numeric references unescaped, trimmed. Tolerant on purpose (NFOs from scrapers
/// are not always well formed XML); a tag with attributes does not count.
pub(crate) fn nfo_tag(xml: &str, tag: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase(); // same byte offsets as `xml`
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut from = 0;
    while let Some(start) = lower[from..].find(&open) {
        let start = from + start + open.len();
        let end = start + lower[start..].find(&close)?;
        let text = xml_text(&xml[start..end]);
        if !text.is_empty() {
            return Some(text);
        }
        from = end + close.len();
    }
    None
}

/// Element content to plain text: CDATA sections verbatim, the rest unescaped.
pub(crate) fn xml_text(raw: &str) -> String {
    const OPEN: &str = "<![CDATA[";
    let mut out = String::new();
    let mut rest = raw;
    while let Some(at) = rest.find(OPEN) {
        out.push_str(&unescape(&rest[..at]));
        let inner = &rest[at + OPEN.len()..];
        match inner.find("]]>") {
            Some(end) => {
                out.push_str(&inner[..end]);
                rest = &inner[end + 3..];
            }
            None => {
                out.push_str(inner);
                rest = "";
            }
        }
    }
    out.push_str(&unescape(rest));
    out.replace("\r\n", "\n").trim().to_owned()
}

/// `&amp; &lt; &gt; &quot; &apos; &#NNN; &#xHH;`, once (`&amp;lt;` stays `&lt;`); anything else
/// stays as written.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').filter(|end| *end <= 10).and_then(|end| {
            let name = &rest[1..end];
            let ch = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => name.strip_prefix('#').and_then(|num| {
                    let code = match num.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => num.parse().ok()?,
                    };
                    char::from_u32(code).filter(|c| *c != '\0')
                }),
            };
            ch.map(|c| (c, end + 1))
        });
        match decoded {
            Some((ch, used)) => {
                out.push(ch);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of an NFO file; `None` when it is no file, too large or unreadable.
pub(crate) fn read_nfo(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_NFO_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let xml = String::from_utf8_lossy(&bytes);
    Some(xml.trim_start_matches('\u{feff}').to_owned())
}

/// The plot of a Kodi NFO (`<plot>`, else `<outline>`).
fn nfo_overview(path: &Path) -> Option<String> {
    let xml = read_nfo(path)?;
    nfo_tag(&xml, "plot").or_else(|| nfo_tag(&xml, "outline"))
}

/// The plot from the NFO files of a title: a film's `movie.nfo` in its folder or
/// `<file name>.nfo` next to the file, a series' `tvshow.nfo` in its top folder (episode NFOs
/// describe one episode, not the series). Books have none.
fn find_local_overview(files: &[ArtFile]) -> Option<String> {
    let mut listings: HashMap<PathBuf, HashMap<String, PathBuf>> = HashMap::new();
    for (root, library_kind, rel_path) in files {
        let generic_name = match library_kind {
            LibraryKind::Movie => "movie.nfo",
            LibraryKind::Series => "tvshow.nfo",
            _ => continue,
        };
        for spot in spots(root, *library_kind, rel_path) {
            let names = listings
                .entry(spot.dir.clone())
                .or_insert_with(|| listing(&spot.dir));
            let mut wanted: Vec<String> = Vec::new();
            if spot.generic {
                wanted.push(generic_name.to_owned());
            }
            if let Some(stem) = spot
                .stem
                .as_ref()
                .filter(|_| *library_kind == LibraryKind::Movie)
            {
                wanted.push(format!("{}.nfo", stem.to_lowercase()));
            }
            for name in wanted {
                if let Some(text) = names.get(&name).and_then(|p| nfo_overview(p)) {
                    return Some(text);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------
// Network: pacing, TMDB, TVmaze, Open Library
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Host {
    Tmdb,
    TmdbImages,
    Tvmaze,
    OpenLibrary,
    /// Covers by Open Library id and the records behind them: the cover API does not
    /// rate-limit id lookups (only ISBN and similar), the API allows about three calls a second.
    OpenLibraryOlid,
    /// Wikimedia Commons: portraits of actors (title facts).
    Commons,
}

impl Host {
    /// Pause between two calls to the same host: TMDB asks for politeness, TVmaze allows 20
    /// calls per 10 s, Open Library's cover API about 100 per 5 minutes.
    fn gap(self) -> Duration {
        if cfg!(test) {
            return Duration::ZERO;
        }
        match self {
            Self::Tmdb => Duration::from_millis(250),
            Self::TmdbImages => Duration::from_millis(100),
            Self::Tvmaze => Duration::from_millis(550),
            Self::OpenLibrary => Duration::from_secs(3),
            Self::OpenLibraryOlid => Duration::from_millis(400),
            Self::Commons => Duration::from_millis(200),
        }
    }
}

fn pace(host: Host) {
    static LAST: OnceLock<Mutex<HashMap<Host, Instant>>> = OnceLock::new();
    let gap = host.gap();
    if gap.is_zero() {
        return;
    }
    let wait = {
        let Ok(mut last) = LAST.get_or_init(Mutex::default).lock() else {
            return;
        };
        let now = Instant::now();
        let next = last.get(&host).map_or(now, |t| *t + gap).max(now);
        last.insert(host, next);
        next - now
    };
    std::thread::sleep(wait);
}

/// Why a source gave nothing.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Unreachable or an error status: look again soon.
    Transient(String),
    /// The source refuses us (bad key): looking again soon would not help.
    Rejected(String),
}

/// Removes the key from text that may be logged or stored.
fn redact(text: &str, key: Option<&str>) -> String {
    match key {
        Some(k) if !k.is_empty() => text.replace(k, "***"),
        _ => text.to_owned(),
    }
}

/// One request with the pause of its host and a polite answer to 429 (`Retry-After`).
fn call(net: &dyn Net, host: Host, request: &Request, key: Option<&str>) -> Result<Reply, Failure> {
    const TRIES: u32 = 3;
    for attempt in 1..=TRIES {
        pace(host);
        let reply = net
            .send(request.clone())
            .map_err(|e| Failure::Transient(redact(&e.to_string(), key)))?;
        if reply.status == 429 && attempt < TRIES {
            let wait = reply.retry_after().unwrap_or(2).clamp(0, 30);
            std::thread::sleep(Duration::from_secs(u64::try_from(wait).unwrap_or(0)));
            continue;
        }
        return Ok(reply);
    }
    Err(Failure::Transient("rate limited".into()))
}

fn json_body(reply: &Reply) -> Result<Value, Failure> {
    serde_json::from_slice(&reply.body)
        .map_err(|e| Failure::Transient(format!("unexpected answer: {e}")))
}

/// Image bytes; `None` for 404 and for an answer that is no image.
fn download(
    net: &dyn Net,
    host: Host,
    url: &str,
    follow: &[&str],
) -> Result<Option<Vec<u8>>, Failure> {
    let mut url = url.to_owned();
    // Commons answers Special:FilePath with two redirects before the thumbnail.
    for _ in 0..5 {
        let reply = call(net, host, &Request::get(url.clone()), None)?;
        match reply.status {
            200..=299 => {
                return Ok(sniff(&reply.body)
                    .filter(|_| reply.body.len() as u64 <= MAX_IMAGE_BYTES)
                    .map(|_| reply.body));
            }
            301 | 302 | 303 | 307 | 308 => {
                // Open Library hands covers over to archive.org: https and known hosts only.
                let Some(next) = reply.header("location").map(str::to_owned) else {
                    return Ok(None);
                };
                let host_ok = next
                    .strip_prefix("https://")
                    .and_then(|r| r.split('/').next())
                    .is_some_and(|h| {
                        follow
                            .iter()
                            .any(|f| h == *f || h.ends_with(&format!(".{f}")))
                    });
                if !host_ok {
                    return Ok(None);
                }
                url = next;
            }
            404 | 403 | 410 => return Ok(None),
            status => return Err(Failure::Transient(format!("HTTP {status} for an image"))),
        }
    }
    Ok(None)
}

/// What TMDB knows about a title.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tmdb {
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    overview: Option<String>,
}

pub(crate) fn tmdb_request(path: &str, key: &str) -> Request {
    let request = Request::get(format!("{TMDB_API}{path}")).header("Accept", "application/json");
    // A v4 read access token is a JWT; a v3 key is 32 hex characters.
    if key.starts_with("eyJ") {
        request.header("Authorization", format!("Bearer {key}"))
    } else {
        request.query("api_key", key)
    }
}

/// `de` gives `de-DE`; a full tag stays.
pub(crate) fn tmdb_language(language: &str) -> String {
    if language.contains('-') {
        return language.to_owned();
    }
    match language {
        "de" => "de-DE".into(),
        "en" => "en-US".into(),
        other => format!("{other}-{}", other.to_uppercase()),
    }
}

fn clean(text: Option<&Value>) -> Option<String> {
    text.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// An external id may only hold letters and digits before it goes into a URL path.
pub(crate) fn path_safe(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn tmdb_get(
    net: &dyn Net,
    request: &Request,
    key: &str,
) -> Result<Option<Value>, Failure> {
    let reply = call(net, Host::Tmdb, request, Some(key))?;
    match reply.status {
        200..=299 => json_body(&reply).map(Some),
        404 => Ok(None),
        401 | 403 => Err(Failure::Rejected("TMDB did not accept the key".into())),
        status => Err(Failure::Transient(format!("TMDB answered HTTP {status}"))),
    }
}

/// Finds the title at TMDB by its IMDb or Wikidata id and reads poster, backdrop and overview
/// in the server language, with the English texts filling what is empty.
fn tmdb_lookup(
    net: &dyn Net,
    key: &str,
    language: &str,
    series: bool,
    title: &ArtTitle,
) -> Result<Option<Tmdb>, Failure> {
    let (list, class) = if series {
        ("tv_results", "tv")
    } else {
        ("movie_results", "movie")
    };
    let mut found = None;
    for (id, source) in [
        (title.imdb_id.as_deref(), "imdb_id"),
        (title.wikidata_id.as_deref(), "wikidata_id"),
    ] {
        let Some(id) = id.filter(|i| path_safe(i)) else {
            continue;
        };
        let request = tmdb_request(&format!("/find/{id}"), key).query("external_source", source);
        let Some(body) = tmdb_get(net, &request, key)? else {
            continue;
        };
        found = body[list][0]["id"].as_i64();
        if found.is_some() {
            break;
        }
    }
    let Some(tmdb_id) = found else {
        return Ok(None);
    };
    let mut info = Tmdb::default();
    let wanted = tmdb_language(language);
    let mut languages = vec![wanted.clone()];
    if wanted != "en-US" {
        languages.push("en-US".into());
    }
    for lang in languages {
        let request = tmdb_request(&format!("/{class}/{tmdb_id}"), key).query("language", lang);
        let Some(body) = tmdb_get(net, &request, key)? else {
            break;
        };
        info.poster_path = info.poster_path.or(clean(body.get("poster_path")));
        info.backdrop_path = info.backdrop_path.or(clean(body.get("backdrop_path")));
        info.overview = info.overview.or(clean(body.get("overview")));
        if info.poster_path.is_some() && info.backdrop_path.is_some() && info.overview.is_some() {
            break;
        }
    }
    Ok(Some(info))
}

/// The cover of an Open Library work (`OL…W`, under /w/) or edition (`OL…M`, under /b/) in
/// `size` (`M`, `L`). On a miss the record is read: Wikidata often still names a work Open
/// Library has merged into another (a redirect the covers API does not follow), and the covers
/// API finds nothing for a work whose first cover slot is empty (`-1`) although the record
/// lists covers. Then the first real cover id is fetched under /b/id/.
fn openlibrary_cover(
    net: &dyn Net,
    host: Host,
    olid: &str,
    size: &str,
) -> Result<Option<Vec<u8>>, Failure> {
    const FOLLOW: &[&str] = &["archive.org", "openlibrary.org"];
    let work = olid.ends_with(['W', 'w']);
    let class = if work { "w" } else { "b" };
    let url = format!("{OPENLIBRARY_COVERS}/{class}/olid/{olid}-{size}.jpg?default=false");
    if let Some(bytes) = download(net, host, &url, FOLLOW)? {
        return Ok(Some(bytes));
    }
    let record = if work { "works" } else { "books" };
    let mut id = olid.to_owned();
    for _ in 0..3 {
        let request = Request::get(format!(
            "{}/{record}/{id}.json",
            crate::metadata::OPENLIBRARY_API
        ))
        .header("Accept", "application/json");
        let reply = call(net, host, &request, None)?;
        if !(200..=299).contains(&reply.status) {
            return Ok(None);
        }
        let body = json_body(&reply)?;
        if body["type"]["key"] == "/type/redirect" {
            match body["location"]
                .as_str()
                .and_then(|l| l.rsplit('/').next())
                .filter(|next| path_safe(next) && *next != id && next.ends_with(['W', 'w']) == work)
            {
                Some(next) => {
                    id = next.to_owned();
                    continue;
                }
                None => return Ok(None),
            }
        }
        let cover = body["covers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
            .find(|c| *c > 0);
        return match cover {
            Some(c) => download(
                net,
                host,
                &format!("{OPENLIBRARY_COVERS}/b/id/{c}-{size}.jpg?default=false"),
                FOLLOW,
            ),
            None => Ok(None),
        };
    }
    Ok(None)
}

/// Poster and backdrop URLs of a TVmaze show: the main image of each type first.
fn tvmaze_images(net: &dyn Net, tvmaze_id: i64) -> Result<[Option<String>; 2], Failure> {
    let request = Request::get(format!(
        "{}/shows/{tvmaze_id}/images",
        crate::metadata::TVMAZE_API
    ))
    .header("Accept", "application/json");
    let reply = call(net, Host::Tvmaze, &request, None)?;
    let body = match reply.status {
        200..=299 => json_body(&reply)?,
        404 => return Ok([None, None]),
        status => return Err(Failure::Transient(format!("TVmaze answered HTTP {status}"))),
    };
    let pick = |kind: &str| -> Option<String> {
        let mut images: Vec<&Value> = body
            .as_array()?
            .iter()
            .filter(|i| i["type"] == kind)
            .collect();
        images.sort_by_key(|i| i["main"] != true);
        images.iter().find_map(|i| {
            let r = &i["resolutions"];
            clean(r["original"].get("url").or(r["medium"].get("url")))
                .filter(|u| u.starts_with("https://static.tvmaze.com/"))
        })
    };
    Ok([pick("poster"), pick("background")])
}

// ---------------------------------------------------------------------------------------
// The lookup of one title
// ---------------------------------------------------------------------------------------

/// Copies an image into the data directory: `artwork/<title>/<kind>.<ext>`.
fn store_copy(
    data_dir: &Path,
    title_id: i64,
    kind: ArtKind,
    source: &str,
    bytes: &[u8],
) -> Result<Art, String> {
    let (mime, ext) = sniff(bytes).ok_or("not an image")?;
    let relative = format!("artwork/{title_id}/{}.{ext}", kind.as_str());
    let target = data_dir.join(&relative);
    let dir = target.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let temp = dir.join(format!(".{}.part", kind.as_str()));
    std::fs::write(&temp, bytes).map_err(|e| format!("cannot write {}: {e}", temp.display()))?;
    std::fs::rename(&temp, &target)
        .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    // A copy with another extension from an earlier run would only waste space.
    for other in ["jpg", "png", "webp"] {
        if other != ext {
            let _ = std::fs::remove_file(dir.join(format!("{}.{other}", kind.as_str())));
        }
    }
    Ok(Art {
        source: source.into(),
        path: relative,
        mime: mime.into(),
        version: hex::encode(&Sha256::digest(bytes)[..6]),
        aspect: image_size(&mut std::io::Cursor::new(bytes)).and_then(|(w, h)| aspect(w, h)),
    })
}

/// Removes the copy a replaced row pointed to (local images are never touched).
fn forget_copy(data_dir: &Path, art: &Art) {
    if art.source != "local"
        && Path::new(&art.path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        let _ = std::fs::remove_file(data_dir.join(&art.path));
    }
}

fn log_warn(message: String) {
    let _ = symaira_core_log::default_logger().warn(message);
}

/// Looks for the images and the overview of one title. Without `network` only the local files
/// are read (a library scan, the start of the server); with it the open sources and TMDB are
/// asked for what is still missing. Blocking.
pub fn refresh_title(state: &AppState, title_id: i64, network: bool) -> Result<Value, String> {
    let Some(data_dir) = state.data_dir() else {
        return Ok(json!({ "skipped": "no data directory" }));
    };
    let (title, files, mut current, key, language) = state.db(|s| {
        Ok((
            s.art_title(title_id)?,
            s.art_files(title_id)?,
            [
                s.artwork(title_id, ArtKind::Poster)?,
                s.artwork(title_id, ArtKind::Backdrop)?,
                s.artwork(title_id, ArtKind::Logo)?,
            ],
            s.tmdb_key(),
            s.language()?,
        ))
    })?;
    let Some(title) = title else {
        return Ok(json!({ "skipped": "title removed" }));
    };
    let book = title.kind == "book";
    // Books have a cover and maybe a logo, no backdrop. The network never gives a logo, so it
    // is no kind to look for (`online`), only one to read from files (`kinds`).
    let (kinds, online): (&[ArtKind], &[ArtKind]) = if book {
        (&[ArtKind::Poster, ArtKind::Logo], &[ArtKind::Poster])
    } else {
        (&ArtKind::ALL, &ArtKind::ONLINE)
    };

    // 1. Local files win over everything and are re-read every time.
    let mut lost_local = false;
    for &kind in kinds {
        let slot = kind.index();
        match find_local(&files, kind).and_then(|p| local_art(&p)) {
            Some(art) if current[slot].as_ref() != Some(&art) => {
                state.db(|s| s.put_artwork(title_id, kind, &art))?;
                if let Some(old) = current[slot].replace(art) {
                    forget_copy(data_dir, &old);
                }
            }
            Some(_) => {}
            None if current[slot].as_ref().is_some_and(|a| a.source == "local") => {
                state.db(|s| s.drop_artwork(title_id, kind))?;
                current[slot] = None;
                // Only an image the network may replace is worth another lookup.
                lost_local |= online.contains(&kind);
            }
            None => {}
        }
    }
    // A book without a cover file gets the one inside its files (EPUB cover image, picture of
    // the audio files), still before any network. An Open Library cover from an earlier run
    // gives way to it; one that is already embedded stays (no ffmpeg on every sweep).
    if book
        && current[0]
            .as_ref()
            .is_none_or(|a| a.source != "local" && a.source != "embedded")
    {
        let sources = state.db(|s| s.embedded_sources(title_id))?;
        let ffmpeg = state.transcoding().ffmpeg.clone();
        if let Some(bytes) = embedded_cover(&ffmpeg, &sources) {
            let art = store_copy(data_dir, title_id, ArtKind::Poster, "embedded", &bytes)?;
            state.db(|s| s.put_artwork(title_id, ArtKind::Poster, &art))?;
            if let Some(old) = current[0].replace(art.clone()) {
                // The copy has the same name when the extension matches: it was just replaced.
                if old.path != art.path {
                    forget_copy(data_dir, &old);
                }
            }
        }
    }
    // The plot of a Kodi NFO next to the media (Mediarium, Kodi, Radarr and Sonarr write them)
    // fills an empty overview before TMDB is asked. Those scrapers take the plot from TMDB, so
    // it is recorded as `tmdb` (display only, never shown to agents), exactly like the text
    // fetched here. A text that is there is never replaced by an empty or older one.
    let mut overview_now = title.has_overview;
    if !overview_now && let Some(text) = find_local_overview(&files) {
        state.db(|s| s.set_overview(title_id, &text))?;
        overview_now = true;
    }
    if !network {
        if lost_local {
            state.db(|s| s.mark_lookup_due(title_id))?;
        }
        return Ok(json!({ "local": true }));
    }

    // 2. Everything else, for the kinds that still lack an image (or have a worse one while
    // TMDB can give a better one).
    let wants_tmdb = key.is_some() && !book;
    let mut failed = false;
    let needs = |current: &Current, kind: ArtKind| match &current[kind.index()] {
        None => true,
        Some(a) => wants_tmdb && a.source != "local" && a.source != "tmdb",
    };
    let net = state.net();
    if let Some(key) = key.as_deref().filter(|_| wants_tmdb)
        && (online.iter().any(|k| needs(&current, *k)) || !overview_now)
    {
        match tmdb_lookup(net, key, &language, title.kind == "series", &title) {
            Ok(Some(info)) => {
                for (kind, path, size) in [
                    (ArtKind::Poster, &info.poster_path, POSTER_SIZE),
                    (ArtKind::Backdrop, &info.backdrop_path, BACKDROP_SIZE),
                ] {
                    let Some(path) = path.as_deref().filter(|p| {
                        p.starts_with('/') && path_safe(&p[1..].replace(['.', '-', '_'], ""))
                    }) else {
                        continue;
                    };
                    if !needs(&current, kind) {
                        continue;
                    }
                    match download(
                        net,
                        Host::TmdbImages,
                        &format!("{TMDB_IMAGES}/{size}{path}"),
                        &[],
                    ) {
                        Ok(Some(bytes)) => {
                            let art = store_copy(data_dir, title_id, kind, "tmdb", &bytes)?;
                            state.db(|s| s.put_artwork(title_id, kind, &art))?;
                            current[kind.index()] = Some(art);
                        }
                        Ok(None) => {}
                        Err(Failure::Transient(e) | Failure::Rejected(e)) => {
                            failed = true;
                            log_warn(format!("artwork {title_id}: TMDB image: {e}"));
                        }
                    }
                }
                if let Some(text) = info.overview.filter(|_| !overview_now) {
                    state.db(|s| s.set_overview(title_id, &text))?;
                    overview_now = true;
                }
            }
            Ok(None) => {}
            Err(Failure::Transient(e)) => {
                failed = true;
                log_warn(format!("artwork {title_id}: TMDB: {e}"));
            }
            Err(Failure::Rejected(e)) => log_warn(format!("artwork {title_id}: {e}")),
        }
    }
    // The open sources only fill what is still empty.
    if title.kind == "series"
        && let Some(tvmaze) = title.tvmaze_id
        && online.iter().any(|k| current[k.index()].is_none())
    {
        match tvmaze_images(net, tvmaze) {
            Ok(urls) => {
                for kind in online {
                    let Some(url) = urls[kind.index()].as_deref() else {
                        continue;
                    };
                    if current[kind.index()].is_some() {
                        continue;
                    }
                    match download(net, Host::Tvmaze, url, &[]) {
                        Ok(Some(bytes)) => {
                            let art = store_copy(data_dir, title_id, *kind, "tvmaze", &bytes)?;
                            state.db(|s| s.put_artwork(title_id, *kind, &art))?;
                            current[kind.index()] = Some(art);
                        }
                        Ok(None) => {}
                        Err(Failure::Transient(e) | Failure::Rejected(e)) => {
                            failed = true;
                            log_warn(format!("artwork {title_id}: TVmaze image: {e}"));
                        }
                    }
                }
            }
            Err(Failure::Transient(e) | Failure::Rejected(e)) => {
                failed = true;
                log_warn(format!("artwork {title_id}: TVmaze: {e}"));
            }
        }
    }
    if book
        && let Some(olid) = title.openlibrary_id.as_deref().filter(|o| path_safe(o))
        && current[0].is_none()
    {
        match openlibrary_cover(net, Host::OpenLibrary, olid, "L") {
            Ok(Some(bytes)) => {
                let art = store_copy(data_dir, title_id, ArtKind::Poster, "openlibrary", &bytes)?;
                state.db(|s| s.put_artwork(title_id, ArtKind::Poster, &art))?;
                current[0] = Some(art);
            }
            Ok(None) => {}
            Err(Failure::Transient(e) | Failure::Rejected(e)) => {
                failed = true;
                log_warn(format!("artwork {title_id}: Open Library: {e}"));
            }
        }
    }

    // 3. Remember what came out: nothing left, or when to look again.
    // A missing logo never counts: nothing online could fill it.
    let complete =
        online.iter().all(|k| current[k.index()].is_some()) && (!wants_tmdb || overview_now);
    let next = if complete {
        None
    } else if failed {
        Some(auth::now() + FAILED_RETRY_SECS)
    } else {
        Some(auth::now() + NONE_RETRY_SECS)
    };
    state.db(|s| s.record_lookup(title_id, next, wants_tmdb))?;
    Ok(json!({
        "poster": current[0].as_ref().map(|a| a.source.as_str()),
        "backdrop": current[1].as_ref().map(|a| a.source.as_str()),
        "logo": current[2].as_ref().map(|a| a.source.as_str()),
        "overview": overview_now,
        "complete": complete,
        "failed": failed,
    }))
}

// ---------------------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------------------

pub fn title_key(title_id: i64) -> String {
    format!("artwork:{title_id}")
}

const BACKFILL_KEY: &str = "artwork_backfill";

fn sweep_key(library: Option<i64>) -> String {
    match library {
        Some(id) => format!("artwork_sweep:{id}"),
        None => "artwork_sweep:all".into(),
    }
}

fn enqueue(state: &AppState, kind: &str, key: &str, payload: &Value) {
    crate::jobs::enqueue(state, kind, key, payload, auth::now());
}

/// Queues the lookup of everything that was never looked up or is due again (new titles after a
/// match, the start of the server, a new TMDB key).
pub fn enqueue_backfill(state: &AppState) {
    enqueue(state, "artwork_backfill", BACKFILL_KEY, &json!({}));
}

/// Queues a read of the local image files of a library's titles (or of all titles).
pub fn enqueue_sweep(state: &AppState, library: Option<i64>) {
    enqueue(
        state,
        "artwork_sweep",
        &sweep_key(library),
        &json!({ "library_id": library }),
    );
}

/// Runs an artwork job; `None` when the kind is not one of them.
pub fn run_job(state: &AppState, kind: &str, payload: &Value) -> Option<Result<Value, String>> {
    match kind {
        "artwork" => Some(
            payload["title_id"]
                .as_i64()
                .ok_or_else(|| "missing title_id".to_owned())
                .and_then(|id| refresh_title(state, id, true)),
        ),
        "artwork_backfill" => Some(backfill(state)),
        "artwork_sweep" => Some(sweep(state, payload["library_id"].as_i64())),
        _ => None,
    }
}

/// One job per title that needs a lookup; the jobs run one after the other politely.
fn backfill(state: &AppState) -> Result<Value, String> {
    if state.data_dir().is_none() {
        return Ok(json!({ "skipped": "no data directory" }));
    }
    let due = state.db(|s| s.artwork_due(auth::now(), 100_000))?;
    for id in &due {
        enqueue(
            state,
            "artwork",
            &title_key(*id),
            &json!({ "title_id": id }),
        );
    }
    Ok(json!({ "queued": due.len() }))
}

/// Reads the local image files of the titles; no network.
fn sweep(state: &AppState, library: Option<i64>) -> Result<Value, String> {
    let ids = state.db(|s| s.art_titles_in(library))?;
    for id in &ids {
        refresh_title(state, *id, false)?;
    }
    Ok(json!({ "titles": ids.len() }))
}

// ---------------------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ArtworkQuery {
    v: Option<String>,
    /// Longest side in pixels the client shows the image at; the answer is a copy scaled down
    /// to the next step of `SIZE_STEPS`, never larger than the original.
    w: Option<u32>,
}

/// Long sides the server scales images to. A request takes the next step up, so a handful of
/// copies per image serve every screen and an arbitrary `w` cannot fill the disk.
const SIZE_STEPS: [u32; 6] = [320, 640, 960, 1280, 1920, 2560];

/// The step for a requested long side; `None` keeps the original (0 or beyond the last step).
fn size_step(requested: u32) -> Option<u32> {
    if requested == 0 {
        return None;
    }
    SIZE_STEPS.into_iter().find(|step| *step >= requested)
}

/// ffmpeg runs scaling images at once: a page of new posters must not start dozens on a small
/// server.
static SCALING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// ffmpeg arguments that print `original` scaled into a `step` × `step` box (never enlarged) as
/// JPEG, or as PNG (`png`) to keep a logo's transparency.
fn scale_args(original: &Path, step: u32, png: bool) -> Vec<OsString> {
    // A relative path starting with `-` would pass for an option.
    let input = if original.is_absolute() {
        original.to_path_buf()
    } else {
        Path::new(".").join(original)
    };
    let mut args: Vec<OsString> = ["-v", "error", "-nostdin", "-i"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.push(input.into_os_string());
    let filter = format!(
        "scale='min(iw,{step})':'min(ih,{step})':force_original_aspect_ratio=decrease:flags=lanczos"
    );
    args.extend(["-vf".into(), filter.into()]);
    let codec: &[&str] = if png {
        &["-frames:v", "1", "-c:v", "png"]
    } else {
        &["-frames:v", "1", "-c:v", "mjpeg", "-q:v", "3"]
    };
    args.extend(codec.iter().map(OsString::from));
    args.extend(["-f", "image2pipe", "-"].map(OsString::from));
    args
}

/// Whether `original` is a JPEG or PNG with a long side above `step` (WebP and damaged files
/// stay as they are).
fn larger_than(original: &Path, step: u32) -> bool {
    std::fs::File::open(original)
        .ok()
        .and_then(|mut file| image_size(&mut file))
        .is_some_and(|(width, height)| width.max(height) > step)
}

/// Writes the scaled copy of `original` to `target`; `false` when ffmpeg fails or answers
/// something else than the wanted format. Blocking.
fn write_scaled(ffmpeg: &Path, original: &Path, target: &Path, step: u32, png: bool) -> bool {
    static PART: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if target.is_file() {
        // Another request made it while this one waited for a slot.
        return true;
    }
    let Some(bytes) = run_capture(ffmpeg, &scale_args(original, step, png)) else {
        return false;
    };
    let wanted = if png { "png" } else { "jpg" };
    if sniff(&bytes).map(|(_, ext)| ext) != Some(wanted) {
        return false;
    }
    let Some(dir) = target.parent() else {
        return false;
    };
    // Two requests for the same copy each write their own part file; the rename is atomic.
    let n = PART.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = dir.join(format!(".{n}.part"));
    let written = std::fs::create_dir_all(dir).is_ok()
        && std::fs::write(&temp, &bytes).is_ok()
        && std::fs::rename(&temp, target).is_ok();
    if !written {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// The image to answer for `w`: a copy with its long side at most `step` from
/// `<data dir>/artwork/sized/`, made on first request with ffmpeg (D40), with its own ETag. The
/// original where it is small enough, has no readable size or scaling fails, so a client always
/// gets an image.
// ponytail: copies of replaced images stay in `sized/` (tens of KB each); prune them with the
// trash job if the folder ever grows noticeably.
async fn scaled(
    state: &AppState,
    id: i64,
    kind: ArtKind,
    original: (PathBuf, String, String),
    step: u32,
) -> (PathBuf, String, String) {
    let Some(dir) = state.data_dir().map(|d| d.join("artwork").join("sized")) else {
        return original;
    };
    let (path, _, etag) = &original;
    // Logos keep their transparency; posters and backdrops are photos and become JPEG.
    let png = kind == ArtKind::Logo;
    let (mime, ext) = if png {
        ("image/png", "png")
    } else {
        ("image/jpeg", "jpg")
    };
    let target = dir.join(format!("{id}-{}-{etag}-{step}.{ext}", kind.as_str()));
    let copy = (target.clone(), mime.to_owned(), format!("{etag}-w{step}"));
    if tokio::fs::metadata(&target)
        .await
        .is_ok_and(|m| m.is_file())
    {
        return copy;
    }
    let source = path.clone();
    let needed = tokio::task::spawn_blocking(move || larger_than(&source, step))
        .await
        .unwrap_or(false);
    if !needed {
        return original;
    }
    let Ok(_slot) = SCALING.acquire().await else {
        return original;
    };
    let ffmpeg = state.transcoding().ffmpeg.clone();
    let source = path.clone();
    let made =
        tokio::task::spawn_blocking(move || write_scaled(&ffmpeg, &source, &target, step, png))
            .await
            .unwrap_or(false);
    if made { copy } else { original }
}

/// `GET /api/v1/titles/{id}/artwork/{kind}`: the stored image of a title the caller may see.
/// Everything that is not allowed or not there is 404, so existence never leaks. Agent keys get
/// no images at all (ADR 0006).
pub(crate) async fn get_artwork(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath((key, kind)): UrlPath<(String, String)>,
    Query(query): Query<ArtworkQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    let kind = ArtKind::parse(&kind).ok_or_else(ApiError::not_found)?;
    if caller.agent_key.is_some() {
        return Err(ApiError::not_found());
    }
    let art = state
        .with_store(|s| -> Result<Option<Art>, StoreError> {
            if s.title(id, &caller.effective)?.is_none() {
                return Ok(None);
            }
            s.artwork(id, kind)
        })?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let path = if art.source == "local" {
        PathBuf::from(&art.path)
    } else {
        let relative = Path::new(&art.path);
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(ApiError::not_found());
        }
        state
            .data_dir()
            .ok_or_else(ApiError::not_found)?
            .join(relative)
    };
    let (etag, mime) = if art.source == "local" {
        // Fresh from the file: replaced images show at once, the version in the list catches up
        // with the next scan.
        let current = tokio::task::spawn_blocking({
            let path = path.clone();
            move || local_art(&path)
        })
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
        (current.version, current.mime)
    } else {
        (art.version, art.mime)
    };
    // A client that names the size it shows gets a scaled copy: a 4K fan art or a 2000 px poster
    // costs the TV megabytes and a long decode for a tile of a few hundred pixels.
    let (path, mime, etag) = match query.w.and_then(size_step) {
        Some(step) => scaled(&state, id, kind, (path, mime, etag), step).await,
        None => (path, mime, etag),
    };
    let etag_value = format!("\"{etag}\"");
    let cache = if query.v.is_some() {
        "private, max-age=31536000, immutable"
    } else {
        "private, max-age=300"
    };
    let mut response = if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag_value))
    {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|_| ApiError::not_found())?;
        let mut ok = bytes.into_response();
        ok.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&mime).map_err(ApiError::internal)?,
        );
        ok
    };
    let out = response.headers_mut();
    out.insert(
        header::ETAG,
        HeaderValue::from_str(&etag_value).map_err(ApiError::internal)?,
    );
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// A show's main poster in medium size (about 210 × 295), enough for a discover row.
fn tvmaze_poster(net: &dyn Net, tvmaze_id: i64) -> Result<Option<String>, Failure> {
    let request = Request::get(format!("{}/shows/{tvmaze_id}", crate::metadata::TVMAZE_API))
        .header("Accept", "application/json");
    let reply = call(net, Host::Tvmaze, &request, None)?;
    match reply.status {
        200..=299 => Ok(clean(json_body(&reply)?["image"].get("medium"))
            .filter(|u| u.starts_with("https://static.tvmaze.com/"))),
        404 => Ok(None),
        status => Err(Failure::Transient(format!("TVmaze answered HTTP {status}"))),
    }
}

/// A film's TMDB poster path by its Wikidata id, in the server language.
fn tmdb_find_poster(
    net: &dyn Net,
    key: &str,
    language: &str,
    qid: &str,
) -> Result<Option<String>, Failure> {
    let request = tmdb_request(&format!("/find/{qid}"), key)
        .query("external_source", "wikidata_id")
        .query("language", tmdb_language(language));
    let Some(body) = tmdb_get(net, &request, key)? else {
        return Ok(None);
    };
    Ok(clean(body["movie_results"][0].get("poster_path"))
        .filter(|p| p.starts_with('/') && path_safe(&p[1..].replace(['.', '-', '_'], ""))))
}

/// The cover of a discover hit: from the cache folder, else fetched once and kept there.
/// `None` when no source has one (or it is unreachable right now).
fn discover_cover(
    state: &AppState,
    dir: &Path,
    kind: &str,
    id: &str,
) -> Result<Option<(Vec<u8>, &'static str)>, String> {
    let base = dir.join(format!("{kind}-{id}"));
    for ext in ["jpg", "png", "webp"] {
        if let Ok(bytes) = std::fs::read(base.with_extension(ext))
            && let Some((mime, _)) = sniff(&bytes)
        {
            return Ok(Some((bytes, mime)));
        }
    }
    let net = state.net();
    let fetched = match kind {
        "movie" => {
            let (key, language) = state.db(|s| Ok((s.tmdb_key(), s.language()?)))?;
            let Some(key) = key else { return Ok(None) };
            tmdb_find_poster(net, &key, &language, id).and_then(|path| match path {
                Some(path) => download(
                    net,
                    Host::TmdbImages,
                    &format!("{TMDB_IMAGES}/{DISCOVER_POSTER_SIZE}{path}"),
                    &[],
                ),
                None => Ok(None),
            })
        }
        "series" => {
            let Ok(tvmaze) = id.parse::<i64>() else {
                return Ok(None);
            };
            tvmaze_poster(net, tvmaze).and_then(|poster| match poster {
                Some(url) => download(net, Host::Tvmaze, &url, &[]),
                None => Ok(None),
            })
        }
        "book" => openlibrary_cover(net, Host::OpenLibraryOlid, id, "M"),
        _ => return Ok(None),
    };
    let bytes = match fetched {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(None),
        Err(Failure::Transient(e) | Failure::Rejected(e)) => {
            log_warn(format!("discover cover {kind}/{id}: {e}"));
            return Ok(None);
        }
    };
    let Some((mime, ext)) = sniff(&bytes) else {
        return Ok(None);
    };
    // ponytail: covers stay cached for good (a few dozen KB each); prune with the trash job if
    // the folder ever grows noticeably.
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(base.with_extension(ext), &bytes).map_err(|e| e.to_string())?;
    Ok(Some((bytes, mime)))
}

/// `GET /api/v1/discover/artwork/{kind}/{id}`: the cover of a discover hit that is not in the
/// library (a film's TMDB poster with the owner's key, a series' TVmaze poster, a book's Open
/// Library cover). Fetched on first view, then served from `<data dir>/artwork/discover/`.
/// Display only: agent keys get 404 (ADR 0006).
pub(crate) async fn get_discover_artwork(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath((kind, id)): UrlPath<(String, String)>,
) -> Result<Response, ApiError> {
    if caller.agent_key.is_some() || !path_safe(&id) {
        return Err(ApiError::not_found());
    }
    let dir = state
        .data_dir()
        .ok_or_else(ApiError::not_found)?
        .join("artwork")
        .join("discover");
    let worker = state.clone();
    let (bytes, mime) =
        tokio::task::spawn_blocking(move || discover_cover(&worker, &dir, &kind, &id))
            .await
            .map_err(ApiError::internal)?
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
    let mut response = bytes.into_response();
    let out = response.headers_mut();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// A Commons file name as a path segment: spaces become underscores, everything but letters,
/// digits and `-_.~` is percent-encoded.
fn commons_name(file: &str) -> String {
    let mut out = String::with_capacity(file.len());
    for b in file.trim().replace(' ', "_").bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The portrait of an actor: from the cache folder, else the Commons image Wikidata names for
/// them (known from the facts of a title), fetched once as a 300 px thumbnail and kept there.
fn person_photo(
    state: &AppState,
    dir: &Path,
    qid: &str,
) -> Result<Option<(Vec<u8>, &'static str)>, String> {
    let base = dir.join(qid);
    for ext in ["jpg", "png", "webp"] {
        if let Ok(bytes) = std::fs::read(base.with_extension(ext))
            && let Some((mime, _)) = sniff(&bytes)
        {
            return Ok(Some((bytes, mime)));
        }
    }
    let Some(file) = state.db(|s| s.person_photo_file(qid))? else {
        return Ok(None);
    };
    let url = format!(
        "https://commons.wikimedia.org/wiki/Special:FilePath/{}?width=300",
        commons_name(&file)
    );
    let bytes = match download(state.net(), Host::Commons, &url, &["wikimedia.org"]) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(None),
        Err(Failure::Transient(e) | Failure::Rejected(e)) => {
            log_warn(format!("portrait {qid}: {e}"));
            return Ok(None);
        }
    };
    let Some((mime, ext)) = sniff(&bytes) else {
        return Ok(None);
    };
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(base.with_extension(ext), &bytes).map_err(|e| e.to_string())?;
    Ok(Some((bytes, mime)))
}

/// `GET /api/v1/people/{qid}/photo`: the portrait of an actor listed in a title's cast, from
/// Wikimedia Commons (Wikidata P18). Fetched on first view, then served from
/// `<data dir>/artwork/people/`. For people only: agent keys get 404 (ADR 0006).
pub(crate) async fn get_person_photo(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(qid): UrlPath<String>,
) -> Result<Response, ApiError> {
    if caller.agent_key.is_some() || !crate::catalog_api::is_qid(&qid) || qid.len() > 16 {
        return Err(ApiError::not_found());
    }
    let dir = state
        .data_dir()
        .ok_or_else(ApiError::not_found)?
        .join("artwork")
        .join("people");
    let worker = state.clone();
    let (bytes, mime) = tokio::task::spawn_blocking(move || person_photo(&worker, &dir, &qid))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let mut response = bytes.into_response();
    let out = response.headers_mut();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=604800"),
    );
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::StatusCode;
    use serde_json::json;
    use symmedia_domain::permissions::{Libraries, Template};

    use super::*;
    use crate::accounts::AccountKind;
    use crate::net::NetError;
    use crate::server::router;
    use crate::server::testing::{owner_token, page, request, send, send_raw, settle, state};

    const JPEG_HEAD: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1,
    ];
    const PNG_HEAD: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];

    /// A JPEG that differs by `tag` (tests compare which image was chosen).
    fn jpeg(tag: u8) -> Vec<u8> {
        [JPEG_HEAD, &[tag; 8]].concat()
    }

    fn png(tag: u8) -> Vec<u8> {
        [PNG_HEAD, &[tag; 8]].concat()
    }

    /// The network of the tests: answers by a part of the URL (with query), records requests.
    #[derive(Default)]
    struct Fake {
        routes: Mutex<Vec<(String, Vec<Reply>)>>,
        log: Mutex<Vec<Request>>,
    }

    impl Fake {
        fn on(self, needle: &str, status: u16, headers: &[(&str, &str)], body: &[u8]) -> Self {
            let reply = Reply {
                status,
                headers: headers
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                body: body.to_vec(),
            };
            {
                let mut routes = self.routes.lock().unwrap();
                match routes.iter_mut().find(|(n, _)| n == needle) {
                    Some((_, replies)) => replies.push(reply),
                    None => routes.push((needle.to_owned(), vec![reply])),
                }
            }
            self
        }

        fn json(self, needle: &str, body: &Value) -> Self {
            self.on(needle, 200, &[], body.to_string().as_bytes())
        }

        fn image(self, needle: &str, bytes: &[u8]) -> Self {
            self.on(needle, 200, &[], bytes)
        }

        fn requests(&self, needle: &str) -> Vec<Request> {
            self.log
                .lock()
                .unwrap()
                .iter()
                .filter(|r| full_url(r).contains(needle))
                .cloned()
                .collect()
        }

        fn total(&self) -> usize {
            self.log.lock().unwrap().len()
        }
    }

    fn full_url(r: &Request) -> String {
        // The key (v3) is left out: routes match on the rest.
        let query: Vec<String> = r
            .query
            .iter()
            .filter(|(k, _)| k != "api_key")
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        format!("{}?{}", r.url, query.join("&"))
    }

    impl Net for Fake {
        fn send(&self, request: Request) -> Result<Reply, NetError> {
            let url = full_url(&request);
            self.log.lock().unwrap().push(request);
            let mut routes = self.routes.lock().unwrap();
            for (needle, replies) in routes.iter_mut() {
                if url.contains(needle.as_str()) {
                    // The last answer repeats; earlier ones are used up in order.
                    return Ok(if replies.len() > 1 {
                        replies.remove(0)
                    } else {
                        replies[0].clone()
                    });
                }
            }
            Ok(Reply {
                status: 404,
                headers: Vec::new(),
                body: Vec::new(),
            })
        }
    }

    struct Env {
        dir: tempfile::TempDir,
        state: AppState,
        net: Arc<Fake>,
    }

    fn env(net: Fake) -> Env {
        let (dir, state) = state();
        let net = Arc::new(net);
        let state = state
            .with_data_dir(dir.path().to_path_buf())
            .with_net(net.clone());
        Env { dir, state, net }
    }

    impl Env {
        fn sql(&self, sql: &str) {
            self.state
                .with_store(|s| s.conn().execute_batch(sql))
                .unwrap()
                .unwrap();
        }

        /// A library of `kind` in its own folder; returns the folder.
        fn library(&self, id: i64, kind: &str) -> PathBuf {
            let path = self.dir.path().join(format!("lib{id}"));
            std::fs::create_dir_all(&path).unwrap();
            self.sql(&format!(
                "INSERT INTO library (id, name, kind, path, created_at) VALUES ({id}, 'L{id}', '{kind}', '{}', 0)",
                path.display()
            ));
            path
        }

        fn title(&self, id: i64, kind: &str, name: &str, extra: &str) {
            self.sql(&format!(
                "INSERT INTO title (id, kind, name, created_at, updated_at) VALUES ({id}, '{kind}', '{name}', 0, 0);
                 {extra}"
            ));
        }

        /// A media file of a title; the file itself is written under the library folder.
        fn media(&self, library: i64, root: &Path, rel: &str, title: i64) {
            self.write(root, rel, b"x");
            self.sql(&format!(
                "INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, match_state)
                 VALUES ({library}, '{rel}', 1, 0, 0, {title}, 'matched')"
            ));
        }

        fn write(&self, root: &Path, rel: &str, bytes: &[u8]) {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }

        fn art(&self, title: i64, kind: ArtKind) -> Option<Art> {
            self.state
                .with_store(|s| s.artwork(title, kind))
                .unwrap()
                .unwrap()
        }

        fn bytes_of(&self, art: &Art) -> Vec<u8> {
            let path = if art.source == "local" {
                PathBuf::from(&art.path)
            } else {
                self.dir.path().join(&art.path)
            };
            std::fs::read(path).unwrap()
        }

        fn refresh(&self, title: i64, network: bool) -> Value {
            refresh_title(&self.state, title, network).unwrap()
        }

        fn next_check(&self, title: i64) -> Option<i64> {
            self.state
                .with_store(|s| {
                    s.conn().query_row(
                        "SELECT next_check_at FROM artwork_lookup WHERE title_id = ?1",
                        [title],
                        |r| r.get(0),
                    )
                })
                .unwrap()
                .unwrap()
        }

        fn due(&self, now: i64) -> Vec<i64> {
            self.state
                .with_store(|s| s.artwork_due(now, 100))
                .unwrap()
                .unwrap()
        }

        fn key(&self, key: &str) {
            self.state
                .with_store(|s| s.set_tmdb_key(Some(key)))
                .unwrap()
                .unwrap();
        }
    }

    #[test]
    fn local_files_follow_the_folder_rules_and_case() {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        let series = env.library(2, "series");
        let books = env.library(3, "book");
        // A film folder: names in any case, poster and backdrop.
        env.title(1, "movie", "Film", "");
        env.media(1, &movies, "Film (2020)/Film (2020).mkv", 1);
        env.write(&movies, "Film (2020)/POSTER.JPG", &jpeg(1));
        env.write(&movies, "Film (2020)/Fanart.png", &png(2));
        // A film loose in the library folder: the shared `poster.jpg` is not its own.
        env.title(2, "movie", "Loose", "");
        env.media(1, &movies, "Loose (2001).mkv", 2);
        env.write(&movies, "poster.jpg", &jpeg(3));
        env.write(&movies, "Loose (2001)-poster.jpg", &jpeg(4));
        env.write(&movies, "Loose (2001)-fanart.png", &png(5));
        // Generic names rank in the documented order: poster before folder before cover.
        env.title(3, "movie", "Order", "");
        env.media(1, &movies, "Order/Order.mkv", 3);
        env.write(&movies, "Order/cover.jpg", &jpeg(6));
        env.write(&movies, "Order/folder.jpg", &jpeg(7));
        env.write(&movies, "Order/background.jpg", &jpeg(8));
        // A series: the root folder above the season folders; season folders do not count.
        env.title(4, "series", "Dark", "");
        env.media(2, &series, "Dark/Staffel 1/S01E01.mkv", 4);
        env.media(2, &series, "Dark/Season 02/S02E01.mkv", 4);
        env.write(&series, "Dark/folder.png", &png(9));
        env.write(&series, "Dark/backdrop.jpg", &jpeg(10));
        env.write(&series, "Dark/Staffel 1/poster.jpg", &jpeg(11));
        // A series loose in the library folder.
        env.title(5, "series", "Loose Show", "");
        env.media(2, &series, "Loose.S01E01.mkv", 5);
        env.write(&series, "poster.jpg", &jpeg(12));
        // A book: the cover Calibre and Audiobookshelf write.
        env.title(6, "book", "Buch", "");
        env.media(3, &books, "Autor/Buch (1)/Buch.epub", 6);
        env.write(&books, "Autor/Buch (1)/cover.jpg", &jpeg(13));

        for id in 1..=6 {
            env.refresh(id, false);
        }
        let poster = |id| env.art(id, ArtKind::Poster).map(|a| env.bytes_of(&a));
        let backdrop = |id| env.art(id, ArtKind::Backdrop).map(|a| env.bytes_of(&a));
        assert_eq!(poster(1), Some(jpeg(1)));
        assert_eq!(backdrop(1), Some(png(2)));
        assert_eq!(env.art(1, ArtKind::Backdrop).unwrap().mime, "image/png");
        assert_eq!(poster(2), Some(jpeg(4)), "own name, not the shared poster");
        assert_eq!(backdrop(2), Some(png(5)));
        assert_eq!(poster(3), Some(jpeg(7)), "folder before cover");
        assert_eq!(backdrop(3), Some(jpeg(8)));
        assert_eq!(poster(4), Some(png(9)), "series root folder");
        assert_eq!(backdrop(4), Some(jpeg(10)));
        assert_eq!(poster(5), None, "a shared poster is nobody's");
        assert_eq!(poster(6), Some(jpeg(13)));
        assert_eq!(backdrop(6), None, "books have no backdrop");
        assert!(
            env.art(1, ArtKind::Poster)
                .is_some_and(|a| a.source == "local")
        );
        assert_eq!(env.net.total(), 0, "local files need no network");
    }

    /// D91: a cover the app uploads goes beside the book as `<name>-poster`; an image of the
    /// book's own folder stops it, an image of a shared folder (`Importiert/`) does not.
    #[test]
    fn an_uploaded_cover_is_blocked_by_an_image_of_the_book_not_of_the_shared_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Kafka/Buch")).unwrap();
        std::fs::create_dir_all(root.join("Importiert")).unwrap();
        let write = |rel: &str, bytes: &[u8]| std::fs::write(root.join(rel), bytes).unwrap();
        assert!(!has_book_cover(root, "Kafka/Buch/Buch.pdf"));
        assert_eq!(
            stem_poster(root, "Kafka/Buch/Buch.pdf", "jpg"),
            Some(root.join("Kafka/Buch/Buch-poster.jpg"))
        );
        // The book's own folder: any generic poster is its cover.
        write("Kafka/Buch/cover.png", &png(1));
        assert!(has_book_cover(root, "Kafka/Buch/Buch.pdf"));
        // A shared folder's generic poster belongs to the folder, not to one file.
        write("Importiert/poster.jpg", &jpeg(2));
        assert!(!has_book_cover(root, "Importiert/Bericht.pdf"));
        write("Importiert/Bericht-poster.jpg", &jpeg(3));
        assert!(has_book_cover(root, "Importiert/Bericht.pdf"));
        // A name that is no image never counts, and the stem matches in any case.
        write("Importiert/Andere-poster.jpg", b"kein Bild");
        assert!(!has_book_cover(root, "Importiert/Andere.pdf"));
        assert!(has_book_cover(root, "Kafka/Buch/buch.pdf"));
    }

    #[test]
    fn local_images_follow_changes_by_version_and_disappear_with_the_file() {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        env.title(1, "movie", "Film", "");
        env.media(1, &movies, "Film/Film.mkv", 1);
        env.write(&movies, "Film/poster.jpg", &jpeg(1));
        env.refresh(1, false);
        let first = env.art(1, ArtKind::Poster).unwrap();
        env.refresh(1, false);
        assert_eq!(env.art(1, ArtKind::Poster).unwrap(), first, "unchanged");
        env.write(&movies, "Film/poster.jpg", &[jpeg(1), vec![0; 40]].concat());
        env.refresh(1, false);
        let second = env.art(1, ArtKind::Poster).unwrap();
        assert_ne!(first.version, second.version);
        // Something that is no image is never taken, whatever its name.
        env.write(&movies, "Film/fanart.jpg", b"not an image at all");
        env.refresh(1, false);
        assert!(env.art(1, ArtKind::Backdrop).is_none());
        std::fs::remove_file(movies.join("Film/poster.jpg")).unwrap();
        env.state
            .with_store(|s| s.record_lookup(1, None, false))
            .unwrap()
            .unwrap();
        env.refresh(1, false);
        assert!(env.art(1, ArtKind::Poster).is_none());
        assert_eq!(env.next_check(1), Some(0), "looks again at once");
    }

    fn tmdb_net() -> Fake {
        Fake::default()
            .json(
                "/find/tt0133093",
                &json!({"movie_results": [{"id": 603}], "tv_results": []}),
            )
            .json(
                "/movie/603?language=de-DE",
                &json!({"poster_path": "/p.jpg", "backdrop_path": "/b.jpg", "overview": ""}),
            )
            .json(
                "/movie/603?language=en-US",
                &json!({"poster_path": "/q.jpg", "backdrop_path": null, "overview": "A hacker learns the truth."}),
            )
            .image("image.tmdb.org/t/p/w780/p.jpg", &jpeg(20))
            .image("image.tmdb.org/t/p/w1280/b.jpg", &jpeg(21))
    }

    #[test]
    fn tmdb_with_v3_key_and_v4_token_fills_what_is_missing_and_marks_the_source() {
        for (key, bearer) in [
            ("0123456789abcdef0123456789abcdef", false),
            ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.c2ln", true),
        ] {
            let env = env(tmdb_net());
            let movies = env.library(1, "movie");
            env.title(
                1,
                "movie",
                "Matrix",
                "UPDATE title SET imdb_id = 'tt0133093', wikidata_id = 'Q83495' WHERE id = 1;",
            );
            env.media(1, &movies, "Matrix (1999)/Matrix.mkv", 1);
            // The local poster wins; TMDB gives the backdrop and the overview.
            env.write(&movies, "Matrix (1999)/poster.jpg", &jpeg(1));
            env.sql("INSERT INTO server_setting (key, value) VALUES ('language', 'de')");
            env.key(key);
            let result = env.refresh(1, true);
            assert_eq!(result["complete"], true, "{result}");
            let poster = env.art(1, ArtKind::Poster).unwrap();
            assert_eq!(poster.source, "local");
            let backdrop = env.art(1, ArtKind::Backdrop).unwrap();
            assert_eq!(backdrop.source, "tmdb");
            assert_eq!(backdrop.path, "artwork/1/backdrop.jpg");
            assert_eq!(env.bytes_of(&backdrop), jpeg(21));
            let (overview, source): (String, String) = env
                .state
                .with_store(|s| {
                    s.conn().query_row(
                        "SELECT t.overview, f.source FROM title t JOIN field_source f
                         ON f.title_id = t.id AND f.field = 'overview' WHERE t.id = 1",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(
                (overview.as_str(), source.as_str()),
                ("A hacker learns the truth.", "tmdb"),
                "English fills the empty German text"
            );
            // Request shapes: the key goes the way its kind says and never to the image host.
            let find = env.net.requests("/find/tt0133093");
            assert_eq!(find.len(), 1);
            assert_eq!(find[0].param("external_source"), Some("imdb_id"));
            let details = env.net.requests("/movie/603");
            assert_eq!(details.len(), 2);
            assert_eq!(details[0].param("language"), Some("de-DE"));
            assert_eq!(details[1].param("language"), Some("en-US"));
            for request in find.iter().chain(&details) {
                let auth = request
                    .headers
                    .iter()
                    .find(|(k, _)| k == "Authorization")
                    .map(|(_, v)| v.as_str());
                if bearer {
                    assert_eq!(auth, Some(format!("Bearer {key}").as_str()));
                    assert_eq!(request.param("api_key"), None);
                } else {
                    assert_eq!(auth, None);
                    assert_eq!(request.param("api_key"), Some(key));
                }
            }
            let images = env.net.requests("image.tmdb.org");
            assert_eq!(
                images.len(),
                1,
                "the poster is local, only the backdrop is fetched"
            );
            for image in images {
                assert!(image.headers.is_empty() && image.query.is_empty());
            }
            // Nothing left to find: no repeat, however late.
            assert_eq!(env.next_check(1), None);
            assert!(env.due(auth::now() + 365 * 24 * 3600).is_empty());
        }
    }

    /// D105: the trailer button gets a concrete video from TMDB: a German trailer before an
    /// English one, a trailer before a teaser, non-YouTube and broken ids never; cached.
    #[test]
    fn the_trailer_comes_from_tmdb_videos_and_is_cached() {
        let videos = json!({"results": [
            {"site": "YouTube", "type": "Teaser", "iso_639_1": "de", "official": true, "key": "teaserDE001"},
            {"site": "Vimeo", "type": "Trailer", "iso_639_1": "de", "official": true, "key": "vimeo000001"},
            {"site": "YouTube", "type": "Trailer", "iso_639_1": "en", "official": true, "key": "trailerEN01"},
            {"site": "YouTube", "type": "Trailer", "iso_639_1": "de", "official": false, "key": "bad id"},
            {"site": "YouTube", "type": "Trailer", "iso_639_1": "de", "official": true, "key": "trailerDE01"},
            {"site": "YouTube", "type": "Clip", "iso_639_1": "de", "official": true, "key": "clipDE00001"}
        ]});
        let env = env(Fake::default()
            .json(
                "/find/Q83495?external_source=wikidata_id",
                &json!({"movie_results": [{"id": 603}], "tv_results": []}),
            )
            .json("/movie/603/videos", &videos));
        env.sql("INSERT INTO server_setting (key, value) VALUES ('language', 'de')");
        // Without a key nothing is asked.
        assert_eq!(crate::trailer::find(&env.state, false, "Q83495"), None);
        assert!(env.net.requests("api.themoviedb.org").is_empty());
        env.key("eyJhbG...c2ln");
        let found = crate::trailer::find(&env.state, false, "Q83495");
        assert_eq!(found.as_deref(), Some("trailerDE01"));
        let asked = env.net.requests("/movie/603/videos");
        assert_eq!(asked[0].param("language"), Some("de-DE"));
        assert_eq!(asked[0].param("include_video_language"), Some("de,en,null"));
        // The second view comes from the cache.
        assert_eq!(crate::trailer::find(&env.state, false, "Q83495"), found);
        assert_eq!(env.net.requests("/movie/603/videos").len(), 1);
    }

    #[test]
    fn tmdb_finds_series_by_wikidata_id_when_there_is_no_imdb_id() {
        let net = Fake::default()
            .json(
                "/find/Q42?external_source=wikidata_id",
                &json!({"movie_results": [{"id": 1}], "tv_results": [{"id": 77}]}),
            )
            .json(
                "/tv/77?language=en-US",
                &json!({"poster_path": "/s.jpg", "backdrop_path": "/t.jpg", "overview": " Plot. "}),
            )
            .image("/w780/s.jpg", &jpeg(30))
            .image("/w1280/t.jpg", &jpeg(31));
        let env = env(net);
        let series = env.library(1, "series");
        env.title(
            1,
            "series",
            "Show",
            "UPDATE title SET wikidata_id = 'Q42' WHERE id = 1;",
        );
        env.media(1, &series, "Show/S01E01.mkv", 1);
        env.key("0123456789abcdef0123456789abcdef");
        env.refresh(1, true);
        assert_eq!(env.net.requests("external_source=imdb_id").len(), 0);
        assert_eq!(
            env.bytes_of(&env.art(1, ArtKind::Poster).unwrap()),
            jpeg(30)
        );
        assert_eq!(
            env.bytes_of(&env.art(1, ArtKind::Backdrop).unwrap()),
            jpeg(31)
        );
        let overview: String = env
            .state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT overview FROM title", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(overview, "Plot.");
    }

    #[test]
    fn tmdb_waits_out_429_and_a_rejected_key_is_not_retried_soon() {
        let net = Fake::default()
            .on("/find/tt1", 429, &[("Retry-After", "0")], b"")
            .json(
                "/find/tt1",
                &json!({"movie_results": [{"id": 5}], "tv_results": []}),
            )
            .json(
                "/movie/5",
                &json!({"poster_path": null, "backdrop_path": null, "overview": "Text."}),
            );
        let env = env(net);
        let movies = env.library(1, "movie");
        env.title(
            1,
            "movie",
            "A",
            "UPDATE title SET imdb_id = 'tt1' WHERE id = 1;",
        );
        env.media(1, &movies, "A/A.mkv", 1);
        env.key("0123456789abcdef0123456789abcdef");
        let result = env.refresh(1, true);
        assert_eq!(
            env.net.requests("/find/tt1").len(),
            2,
            "asked again after 429"
        );
        assert_eq!(result["overview"], true);
        assert_eq!(result["complete"], false, "no images anywhere");
        assert_eq!(result["failed"], false);

        let rejected = env2_rejected();
        let movies = rejected.library(1, "movie");
        rejected.title(
            1,
            "movie",
            "A",
            "UPDATE title SET imdb_id = 'tt1' WHERE id = 1;",
        );
        rejected.media(1, &movies, "A/A.mkv", 1);
        rejected.key("0123456789abcdef0123456789abcdef");
        let result = rejected.refresh(1, true);
        assert_eq!(result["failed"], false, "a refused key is not an outage");
        let next = rejected.next_check(1).unwrap();
        assert!(next >= auth::now() + NONE_RETRY_SECS - 5);
    }

    fn env2_rejected() -> Env {
        env(Fake::default().on("/find/", 401, &[], b"{}"))
    }

    #[test]
    fn errors_never_carry_the_key() {
        struct Leaky;
        impl Net for Leaky {
            fn send(&self, r: Request) -> Result<Reply, NetError> {
                Err(NetError::Connect(format!(
                    "failed: {} {:?} {:?}",
                    r.url, r.query, r.headers
                )))
            }
        }
        let key = "0123456789abcdef0123456789abcdef";
        let request = tmdb_request("/find/tt1", key);
        let Err(Failure::Transient(message)) = call(&Leaky, Host::Tmdb, &request, Some(key)) else {
            panic!("expected a transient failure");
        };
        assert!(!message.contains(key), "{message}");
        assert!(message.contains("***"));
        let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.c2ln";
        let request = tmdb_request("/find/tt1", token);
        let Err(Failure::Transient(message)) = call(&Leaky, Host::Tmdb, &request, Some(token))
        else {
            panic!("expected a transient failure");
        };
        assert!(!message.contains(token), "{message}");
    }

    #[test]
    fn tvmaze_gives_series_main_poster_and_background_without_a_key() {
        let images = json!([
            {"id": 1, "type": "poster", "main": false, "resolutions": {"original": {"url": "https://static.tvmaze.com/uploads/images/original_untouched/0/1.jpg"}}},
            {"id": 2, "type": "poster", "main": true, "resolutions": {
                "original": {"url": "https://static.tvmaze.com/uploads/images/original_untouched/0/2.jpg"},
                "medium": {"url": "https://static.tvmaze.com/uploads/images/medium_portrait/0/2.jpg"}}},
            {"id": 3, "type": "banner", "main": true, "resolutions": {"original": {"url": "https://static.tvmaze.com/uploads/images/original_untouched/0/3.jpg"}}},
            {"id": 4, "type": "background", "main": false, "resolutions": {"medium": {"url": "https://static.tvmaze.com/uploads/images/medium_landscape/0/4.jpg"}}},
            {"id": 5, "type": "background", "main": false, "resolutions": {"original": {"url": "https://evil.example/5.jpg"}}}
        ]);
        let net = Fake::default()
            .json("/shows/82/images", &images)
            .image("original_untouched/0/2.jpg", &jpeg(40))
            .image("medium_landscape/0/4.jpg", &jpeg(41));
        let env = env(net);
        let series = env.library(1, "series");
        env.title(
            1,
            "series",
            "GoT",
            "UPDATE title SET tvmaze_id = 82 WHERE id = 1;",
        );
        env.media(1, &series, "GoT/S01E01.mkv", 1);
        env.refresh(1, true);
        let poster = env.art(1, ArtKind::Poster).unwrap();
        assert_eq!(poster.source, "tvmaze");
        assert_eq!(env.bytes_of(&poster), jpeg(40), "main poster first");
        assert_eq!(
            env.bytes_of(&env.art(1, ArtKind::Backdrop).unwrap()),
            jpeg(41),
            "medium when there is no original; foreign hosts are skipped"
        );
        assert_eq!(
            env.net.requests("api.themoviedb.org").len(),
            0,
            "no key, no TMDB"
        );
        assert_eq!(env.next_check(1), None);
    }

    #[test]
    fn open_library_cover_follows_known_redirects_and_404_means_none() {
        let net = Fake::default()
            .on(
                "/w/olid/OL1W-L.jpg",
                302,
                &[(
                    "Location",
                    "https://ia800000.us.archive.org/1/items/c/1-L.jpg",
                )],
                b"",
            )
            .image("ia800000.us.archive.org/1/items/c/1-L.jpg", &jpeg(50))
            .on("/w/olid/OL2W-L.jpg", 404, &[], b"")
            .on(
                "/w/olid/OL3W-L.jpg",
                302,
                &[("Location", "https://evil.example/x.jpg")],
                b"",
            )
            .image("evil.example", &jpeg(51));
        let env = env(net);
        let books = env.library(1, "book");
        for (id, olid) in [(1, "OL1W"), (2, "OL2W"), (3, "OL3W")] {
            env.title(
                id,
                "book",
                &format!("B{id}"),
                &format!("UPDATE title SET openlibrary_id = '{olid}' WHERE id = {id};"),
            );
            env.media(1, &books, &format!("A/B{id}/b.epub"), id);
            env.refresh(id, true);
        }
        let cover = env.art(1, ArtKind::Poster).unwrap();
        assert_eq!(
            (cover.source.as_str(), env.bytes_of(&cover)),
            ("openlibrary", jpeg(50))
        );
        assert!(env.art(2, ArtKind::Poster).is_none());
        assert!(
            env.art(3, ArtKind::Poster).is_none(),
            "unknown redirect host"
        );
        assert!(env.net.requests("evil.example").is_empty());
        let next = env.next_check(2).unwrap();
        assert!(
            next >= auth::now() + NONE_RETRY_SECS - 5,
            "404 is remembered for a week"
        );
        assert_eq!(env.next_check(1), None);
        let requested = &env.net.requests("OL1W")[0];
        assert!(
            requested.url.ends_with("/w/olid/OL1W-L.jpg?default=false"),
            "{}",
            requested.url
        );
    }

    #[test]
    fn failed_and_empty_lookups_wait_before_they_are_repeated() {
        let env = env(Fake::default());
        let series = env.library(1, "series");
        env.title(
            1,
            "series",
            "Gone",
            "UPDATE title SET tvmaze_id = 9 WHERE id = 1;",
        );
        env.media(1, &series, "Gone/S01E01.mkv", 1);
        let now = auth::now();
        assert_eq!(env.due(now), vec![1], "never looked up");
        env.refresh(1, true);
        assert!(
            env.due(now).is_empty(),
            "found nothing: not again right away"
        );
        assert!(env.due(now + NONE_RETRY_SECS - 60).is_empty());
        assert_eq!(env.due(now + NONE_RETRY_SECS + 60), vec![1], "after a week");

        // An outage is retried after an hour, not a week.
        struct Down;
        impl Net for Down {
            fn send(&self, _: Request) -> Result<Reply, NetError> {
                Err(NetError::Connect("offline".into()))
            }
        }
        let (dir, state) = crate::server::testing::state();
        let down = state
            .with_data_dir(dir.path().to_path_buf())
            .with_net(Arc::new(Down));
        let env2 = Env {
            dir,
            state: down,
            net: Arc::default(),
        };
        let series = env2.library(1, "series");
        env2.title(
            1,
            "series",
            "Gone",
            "UPDATE title SET tvmaze_id = 9 WHERE id = 1;",
        );
        env2.media(1, &series, "Gone/S01E01.mkv", 1);
        let result = env2.refresh(1, true);
        assert_eq!(result["failed"], true);
        let next = env2.next_check(1).unwrap();
        assert!((now + FAILED_RETRY_SECS - 5..=now + FAILED_RETRY_SECS + 60).contains(&next));

        // A new TMDB key makes everything that lacks something due again, books excepted.
        env.title(2, "book", "Buch", "");
        env.media(1, &series, "x/B/b.epub", 2);
        env.refresh(2, true);
        assert!(!env.due(now).contains(&2));
        env.key("0123456789abcdef0123456789abcdef");
        assert_eq!(env.due(now + 10), vec![1]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backfill_and_sweep_jobs_run_without_blocking_anything() {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        env.title(1, "movie", "Film", "");
        env.media(1, &movies, "Film/Film.mkv", 1);
        env.write(&movies, "Film/poster.jpg", &jpeg(1));
        enqueue_backfill(&env.state);
        enqueue_sweep(&env.state, Some(1));
        settle(&env.state).await;
        assert_eq!(env.art(1, ArtKind::Poster).unwrap().source, "local");
        assert!(env.due(auth::now()).is_empty(), "looked up once");
        assert!(
            env.next_check(1).is_some(),
            "no backdrop yet: a week later again"
        );
        // Without a data directory nothing is queued at all.
        let (_dir, bare) = state();
        enqueue_backfill(&bare);
        let jobs: i64 = bare
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM job", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(jobs, 0);
    }

    // -- Logo and NFO ----------------------------------------------------------------

    fn overview_of(env: &Env, title: i64) -> Option<(String, String)> {
        env.state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT t.overview, f.source FROM title t LEFT JOIN field_source f
                         ON f.title_id = t.id AND f.field = 'overview' WHERE t.id = ?1",
                    [title],
                    |r| {
                        Ok(r.get::<_, Option<String>>(0)?
                            .zip(r.get::<_, Option<String>>(1)?))
                    },
                )
            })
            .unwrap()
            .unwrap()
    }

    #[test]
    fn logo_comes_from_clearlogo_files_in_the_usual_places() {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        let series = env.library(2, "series");
        let books = env.library(3, "book");
        // Mediarium layout: poster, fanart and clearlogo in the film folder.
        env.title(1, "movie", "Mariupol", "");
        env.media(
            1,
            &movies,
            "20 Days in Mariupol (2023)/20 Days in Mariupol (2023).mp4",
            1,
        );
        env.write(&movies, "20 Days in Mariupol (2023)/poster.jpg", &jpeg(1));
        env.write(&movies, "20 Days in Mariupol (2023)/fanart.jpg", &jpeg(2));
        env.write(&movies, "20 Days in Mariupol (2023)/clearlogo.png", &png(3));
        // Series root; the season folder's logo is not the series' own.
        env.title(2, "series", "Dark", "");
        env.media(2, &series, "Dark/Season 01/S01E01.mkv", 2);
        env.write(&series, "Dark/CLEARLOGO.PNG", &png(4));
        env.write(&series, "Dark/season01-poster.jpg", &jpeg(5));
        env.write(&series, "Dark/Season 01/clearlogo.png", &png(6));
        // A film loose in the library folder: only its own name counts.
        env.title(3, "movie", "Loose", "");
        env.media(1, &movies, "Loose (2001).mkv", 3);
        env.write(&movies, "clearlogo.png", &png(7));
        env.write(&movies, "Loose (2001)-clearlogo.png", &png(8));
        env.title(4, "movie", "Loose Two", "");
        env.media(1, &movies, "Two (2002).mkv", 4);
        env.write(&movies, "Two (2002)-logo.jpg", &jpeg(9));
        // `logo` is the second generic name, PNG beats JPEG of the same name, clearlogo comes first.
        env.title(5, "movie", "Order", "");
        env.media(1, &movies, "Order/Order.mkv", 5);
        env.write(&movies, "Order/logo.png", &png(10));
        env.write(&movies, "Order/clearlogo.jpg", &jpeg(11));
        env.write(&movies, "Order/clearlogo.png", &png(12));
        // A book folder, and something that is no image.
        env.title(6, "book", "Buch", "");
        env.media(3, &books, "Autor/Buch (1)/Buch.epub", 6);
        env.write(&books, "Autor/Buch (1)/logo.png", &png(13));
        env.title(7, "movie", "Fake", "");
        env.media(1, &movies, "Fake/Fake.mkv", 7);
        env.write(&movies, "Fake/clearlogo.png", b"not an image at all");

        for id in 1..=7 {
            env.refresh(id, false);
        }
        let logo = |id| env.art(id, ArtKind::Logo).map(|a| env.bytes_of(&a));
        assert_eq!(logo(1), Some(png(3)), "film folder");
        assert_eq!(env.art(1, ArtKind::Logo).unwrap().mime, "image/png");
        assert_eq!(
            env.art(1, ArtKind::Logo).unwrap().source,
            "local",
            "a logo is never copied"
        );
        assert_eq!(
            env.art(1, ArtKind::Poster).map(|a| env.bytes_of(&a)),
            Some(jpeg(1))
        );
        assert_eq!(logo(2), Some(png(4)), "series root, any case");
        assert_eq!(logo(3), Some(png(8)), "own name, not the shared logo");
        assert_eq!(logo(4), Some(jpeg(9)), "-logo suffix, JPEG accepted");
        assert_eq!(
            logo(5),
            Some(png(12)),
            "clearlogo before logo, PNG before JPEG"
        );
        assert_eq!(logo(6), Some(png(13)), "book folder");
        assert_eq!(logo(7), None);
        assert_eq!(env.net.total(), 0, "local files need no network");

        // The sweep job picks logos up like posters, and a removed logo disappears.
        std::fs::remove_file(movies.join("20 Days in Mariupol (2023)/clearlogo.png")).unwrap();
        env.refresh(1, false);
        assert!(env.art(1, ArtKind::Logo).is_none());
    }

    #[test]
    fn a_missing_logo_never_makes_a_lookup_incomplete_or_asks_the_network() {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        env.title(1, "movie", "Film", "");
        env.media(1, &movies, "Film/Film.mkv", 1);
        env.write(&movies, "Film/poster.jpg", &jpeg(1));
        env.write(&movies, "Film/fanart.jpg", &jpeg(2));
        let result = env.refresh(1, true);
        assert_eq!(result["complete"], true, "{result}");
        assert_eq!(result["logo"], Value::Null);
        assert_eq!(env.next_check(1), None, "nothing left to find, no re-check");
        assert!(env.due(auth::now() + 365 * 24 * 3600).is_empty());
        assert_eq!(env.net.total(), 0, "no logo lookup anywhere");

        // The same with a TMDB key: the logo is not asked for either.
        let env = self::env(tmdb_net());
        let movies = env.library(1, "movie");
        env.title(
            1,
            "movie",
            "Matrix",
            "UPDATE title SET imdb_id = 'tt0133093' WHERE id = 1;",
        );
        env.media(1, &movies, "Matrix/Matrix.mkv", 1);
        env.sql("INSERT INTO server_setting (key, value) VALUES ('language', 'de')");
        env.key("0123456789abcdef0123456789abcdef");
        let result = env.refresh(1, true);
        assert_eq!(result["complete"], true, "{result}");
        assert!(env.art(1, ArtKind::Poster).is_some() && env.art(1, ArtKind::Logo).is_none());
        assert!(
            env.net
                .requests("")
                .iter()
                .all(|r| !r.url.to_lowercase().contains("logo"))
        );
    }

    #[test]
    fn nfo_text_parsing_handles_entities_cdata_and_fallbacks() {
        let plot = |xml: &str| nfo_tag(xml, "plot");
        assert_eq!(
            plot("<movie><plot>Simple.</plot></movie>").as_deref(),
            Some("Simple.")
        );
        assert_eq!(
            plot("<plot>  Tom &amp; Jerry &lt;3 &quot;you&quot; &apos;me&apos; &gt; x\r\nLine 2  </plot>")
                .as_deref(),
            Some("Tom & Jerry <3 \"you\" 'me' > x\nLine 2")
        );
        assert_eq!(
            plot("<plot>caf&#233; &#xE9; &#x1F600; &#0; &#xD800;</plot>").as_deref(),
            Some("café é 😀 &#0; &#xD800;"),
            "numeric references; invalid code points stay as written"
        );
        assert_eq!(
            plot("<plot><![CDATA[ Raw <b>text</b> & more ]]></plot>").as_deref(),
            Some("Raw <b>text</b> & more")
        );
        assert_eq!(
            plot("<plot>a &amp;lt; <![CDATA[&amp;]]> b</plot>").as_deref(),
            Some("a &lt; &amp; b"),
            "unescaped once, CDATA verbatim"
        );
        assert_eq!(
            plot("<plot>&bogus; & alone</plot>").as_deref(),
            Some("&bogus; & alone")
        );
        assert_eq!(plot("<plot>   </plot>"), None, "empty is ignored");
        assert_eq!(plot("<plot/>"), None);
        assert_eq!(plot("<plot>unclosed"), None);
        assert_eq!(
            plot("<PLOT>Upper</PLOT>").as_deref(),
            Some("Upper"),
            "tag case does not matter"
        );
        assert_eq!(
            plot("<plot></plot><plot>Second</plot>").as_deref(),
            Some("Second"),
            "an empty first tag does not hide the next"
        );
    }

    fn nfo(plot: &str) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<movie>\n  <title>X</title>\n  \
             <uniqueid type=\"tmdb\" default=\"true\">603</uniqueid>\n{plot}\n</movie>\n"
        )
        .into_bytes()
    }

    #[test]
    fn nfo_plot_becomes_the_overview_without_tmdb_key_and_network() {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        let series = env.library(2, "series");
        // movie.nfo in the film folder, entities and CDATA, outline ignored when a plot exists.
        env.title(1, "movie", "Mariupol", "");
        env.media(1, &movies, "Mariupol (2023)/Mariupol (2023).mp4", 1);
        env.write(
            &movies,
            "Mariupol (2023)/movie.nfo",
            &nfo(
                "<outline>Short.</outline><plot>Journalists &amp; doctors &#8211; 20 days.</plot>",
            ),
        );
        // `<file stem>.nfo` next to a film loose in the library folder; CDATA; outline fallback.
        env.title(2, "movie", "Loose", "");
        env.media(1, &movies, "Loose (2001).mkv", 2);
        env.write(
            &movies,
            "Loose (2001).nfo",
            &nfo("<plot><![CDATA[Cdata <plot> & text]]></plot>"),
        );
        env.title(3, "movie", "Outline", "");
        env.media(1, &movies, "Outline/Outline.mkv", 3);
        env.write(
            &movies,
            "Outline/MOVIE.NFO",
            &nfo("<plot></plot><outline>Only outline.</outline>"),
        );
        // A shared movie.nfo of loose films belongs to nobody.
        env.title(4, "movie", "Other", "");
        env.media(1, &movies, "Other (2003).mkv", 4);
        env.write(&movies, "movie.nfo", &nfo("<plot>Shared.</plot>"));
        // tvshow.nfo in the series root; episode NFOs and tvshow.nfo in a season folder are ignored.
        env.title(5, "series", "Dark", "");
        env.media(2, &series, "Dark/Season 01/S01E01.mkv", 5);
        env.write(
            &series,
            "Dark/tvshow.nfo",
            &nfo("<plot>The series plot.</plot>"),
        );
        env.write(
            &series,
            "Dark/Season 01/S01E01.nfo",
            &nfo("<plot>Episode plot.</plot>"),
        );
        env.title(6, "series", "Episodes only", "");
        env.media(2, &series, "Eps/Season 01/S01E01.mkv", 6);
        env.write(
            &series,
            "Eps/Season 01/S01E01.nfo",
            &nfo("<plot>Episode plot.</plot>"),
        );
        env.write(
            &series,
            "Eps/Season 01/tvshow.nfo",
            &nfo("<plot>Wrong place.</plot>"),
        );
        // An NFO without a plot, and one that is no XML at all.
        env.title(7, "movie", "Empty", "");
        env.media(1, &movies, "Empty/Empty.mkv", 7);
        env.write(
            &movies,
            "Empty/movie.nfo",
            b"https://www.themoviedb.org/movie/603",
        );
        // A film that already has an overview keeps it.
        env.title(8, "movie", "Has", "");
        env.media(1, &movies, "Has/Has.mkv", 8);
        env.write(&movies, "Has/movie.nfo", &nfo("<plot>New text.</plot>"));
        env.state
            .with_store(|s| s.set_overview(8, "Old text."))
            .unwrap()
            .unwrap();

        for id in 1..=8 {
            env.refresh(id, false);
        }
        let text = |id| overview_of(&env, id);
        let tmdb = |t: &str| Some((t.to_owned(), "tmdb".to_owned()));
        assert_eq!(text(1), tmdb("Journalists & doctors \u{2013} 20 days."));
        assert_eq!(text(2), tmdb("Cdata <plot> & text"));
        assert_eq!(text(3), tmdb("Only outline."));
        assert_eq!(text(4), None);
        assert_eq!(text(5), tmdb("The series plot."));
        assert_eq!(text(6), None, "episode plots are no series overview");
        assert_eq!(text(7), None);
        assert_eq!(text(8), tmdb("Old text."), "never replaced");
        assert_eq!(env.net.total(), 0, "no network, no TMDB key");

        // Network pass without a key: still no request, the overview stays.
        let result = env.refresh(1, true);
        assert_eq!(result["overview"], true);
        assert_eq!(env.net.total(), 0);
        assert_eq!(text(1), tmdb("Journalists & doctors \u{2013} 20 days."));
    }

    #[test]
    fn a_title_with_nfo_plot_and_local_images_is_complete_and_never_asks_tmdb() {
        let env = env(tmdb_net());
        let movies = env.library(1, "movie");
        env.title(
            1,
            "movie",
            "Matrix",
            "UPDATE title SET imdb_id = 'tt0133093' WHERE id = 1;",
        );
        env.media(1, &movies, "Matrix (1999)/Matrix (1999).mkv", 1);
        env.write(&movies, "Matrix (1999)/poster.jpg", &jpeg(1));
        env.write(&movies, "Matrix (1999)/fanart.jpg", &jpeg(2));
        env.write(&movies, "Matrix (1999)/clearlogo.png", &png(3));
        env.write(
            &movies,
            "Matrix (1999)/movie.nfo",
            &nfo("<plot>A hacker.</plot>"),
        );
        env.key("0123456789abcdef0123456789abcdef");
        let result = env.refresh(1, true);
        assert_eq!(result["complete"], true, "{result}");
        assert_eq!(result["overview"], true);
        assert_eq!(
            env.net.total(),
            0,
            "poster, backdrop and overview are all there"
        );
        assert_eq!(env.next_check(1), None);
        assert_eq!(
            overview_of(&env, 1),
            Some(("A hacker.".to_owned(), "tmdb".to_owned()))
        );
        assert!(env.due(auth::now() + 365 * 24 * 3600).is_empty());

        // Without the plot TMDB is asked (for the overview only) and fills it.
        let env = env_with_nfo_missing();
        let result = env.refresh(1, true);
        assert_eq!(result["complete"], true, "{result}");
        assert_eq!(env.net.requests("/find/").len(), 1);
        assert_eq!(
            overview_of(&env, 1),
            Some(("A hacker learns the truth.".to_owned(), "tmdb".to_owned()))
        );
    }

    fn env_with_nfo_missing() -> Env {
        let env = env(tmdb_net());
        let movies = env.library(1, "movie");
        env.title(
            1,
            "movie",
            "Matrix",
            "UPDATE title SET imdb_id = 'tt0133093' WHERE id = 1;",
        );
        env.media(1, &movies, "Matrix (1999)/Matrix (1999).mkv", 1);
        env.write(&movies, "Matrix (1999)/poster.jpg", &jpeg(1));
        env.write(&movies, "Matrix (1999)/fanart.jpg", &jpeg(2));
        env.sql("INSERT INTO server_setting (key, value) VALUES ('language', 'de')");
        env.key("0123456789abcdef0123456789abcdef");
        env
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_sweep_job_reads_logos_and_nfo_plots() {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        env.title(1, "movie", "Film", "");
        env.media(1, &movies, "Film/Film.mkv", 1);
        env.write(&movies, "Film/clearlogo.png", &png(1));
        env.write(&movies, "Film/movie.nfo", &nfo("<plot>Sweep plot.</plot>"));
        enqueue_sweep(&env.state, Some(1));
        settle(&env.state).await;
        assert_eq!(env.art(1, ArtKind::Logo).unwrap().source, "local");
        assert_eq!(
            overview_of(&env, 1),
            Some(("Sweep plot.".to_owned(), "tmdb".to_owned()))
        );
        assert_eq!(env.net.total(), 0);
    }

    // -- HTTP ------------------------------------------------------------------------

    /// Titles 1 (age 0), 2 (age 16), 3 (unrated) in library 1, title 4 in library 2, each with a
    /// stored poster; title 1 also has a backdrop, a local logo and a TMDB overview.
    fn seeded() -> Env {
        let env = env(Fake::default());
        let movies = env.library(1, "movie");
        let other = env.library(2, "movie");
        for (id, name) in [(1, "Urmel"), (2, "Memento"), (3, "Ohne Freigabe")] {
            env.title(id, "movie", name, "");
            env.media(1, &movies, &format!("{name}/{name}.mkv"), id);
        }
        env.title(4, "movie", "Woanders", "");
        env.media(2, &other, "Woanders/w.mkv", 4);
        env.state
            .with_store(|s| {
                let rating = |age: u8| crate::ratings::Rating {
                    system: "fsk".into(),
                    country: Some("DE".into()),
                    value: Some("Q1".into()),
                    label: None,
                    min_age: age,
                };
                s.replace_ratings(1, &[rating(0)])?;
                s.replace_ratings(2, &[rating(16)])?;
                s.replace_ratings(4, &[rating(0)])?;
                for id in 1..=4 {
                    let art =
                        store_copy(env.dir.path(), id, ArtKind::Poster, "tmdb", &jpeg(id as u8))
                            .unwrap();
                    s.put_artwork(id, ArtKind::Poster, &art)?;
                }
                let back =
                    store_copy(env.dir.path(), 1, ArtKind::Backdrop, "tmdb", &png(9)).unwrap();
                s.put_artwork(1, ArtKind::Backdrop, &back)?;
                let logo = std::fs::canonicalize(env.dir.path())
                    .unwrap()
                    .join("logo.png");
                std::fs::write(&logo, png(7)).unwrap();
                let logo = local_art(&logo).unwrap();
                s.put_artwork(1, ArtKind::Logo, &logo)?;
                s.set_overview(1, "Ein kleiner Drache.")?;
                Ok::<_, StoreError>(())
            })
            .unwrap()
            .unwrap();
        env
    }

    async fn get(app: &axum::Router, uri: &str, token: &str) -> (StatusCode, Value) {
        send(app, request("GET", uri, Some(token), Value::Null)).await
    }

    #[tokio::test]
    async fn artwork_route_serves_what_the_title_route_shows_and_nothing_else() {
        let env = seeded();
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;

        // Lists and detail carry the URLs with the version.
        let version = env.art(1, ArtKind::Poster).unwrap().version;
        let (_, list) = get(&app, "/api/v1/titles", &owner).await;
        assert_eq!(list["titles"].as_array().unwrap().len(), 4);
        let urmel = list["titles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == 1)
            .unwrap();
        assert_eq!(
            urmel["poster"],
            format!("/api/v1/titles/1/artwork/poster?v={version}")
        );
        assert!(urmel["backdrop"].as_str().unwrap().ends_with(&format!(
            "/artwork/backdrop?v={}",
            env.art(1, ArtKind::Backdrop).unwrap().version
        )));
        let memento = list["titles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == 2)
            .unwrap();
        assert!(memento.get("backdrop").is_none(), "no image, no field");
        assert!(memento.get("logo").is_none(), "no logo, no field");
        assert_eq!(
            urmel["logo"],
            format!(
                "/api/v1/titles/1/artwork/logo?v={}",
                env.art(1, ArtKind::Logo).unwrap().version
            )
        );
        let (_, detail) = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(detail["title"]["logo"], urmel["logo"]);
        let (_, detail) = get(&app, "/api/v1/titles/2", &owner).await;
        assert!(detail["title"].get("logo").is_none());
        let (_, detail) = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(detail["title"]["poster"], urmel["poster"]);
        assert_eq!(detail["title"]["overview"], "Ein kleiner Drache.");
        assert_eq!(detail["title"]["sources"]["overview"], "tmdb");

        // The image: bytes, type, validators and caching by `v`.
        let response = send_raw(
            &app,
            request(
                "GET",
                &format!("/api/v1/titles/1/artwork/poster?v={version}"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers().clone();
        assert_eq!(headers["content-type"], "image/jpeg");
        assert_eq!(headers["etag"], format!("\"{version}\""));
        assert_eq!(
            headers["cache-control"],
            "private, max-age=31536000, immutable"
        );
        let body = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(body.as_ref(), jpeg(1).as_slice());
        let response = send_raw(
            &app,
            request(
                "GET",
                "/api/v1/titles/1/artwork/poster",
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(response.headers()["cache-control"], "private, max-age=300");
        let response = send_raw(
            &app,
            request(
                "GET",
                "/api/v1/titles/1/artwork/backdrop",
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(response.headers()["content-type"], "image/png");
        let response = send_raw(
            &app,
            request(
                "GET",
                &format!(
                    "/api/v1/titles/1/artwork/logo?v={}",
                    env.art(1, ArtKind::Logo).unwrap().version
                ),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/png");
        let body = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(body.as_ref(), png(7).as_slice());
        let revalidate = axum::http::Request::builder()
            .method("GET")
            .uri("/api/v1/titles/1/artwork/poster")
            .header("authorization", format!("Bearer {owner}"))
            .header("if-none-match", format!("\"{version}\""))
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            send_raw(&app, revalidate).await.status(),
            StatusCode::NOT_MODIFIED
        );

        // 404 for what is not there: no image, unknown kind or title, bad id.
        for uri in [
            "/api/v1/titles/2/artwork/backdrop",
            "/api/v1/titles/2/artwork/logo",
            "/api/v1/titles/1/artwork/banner",
            "/api/v1/titles/999/artwork/poster",
            "/api/v1/titles/x/artwork/poster",
        ] {
            assert_eq!(
                get(&app, uri, &owner).await.0,
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }

        // A viewer limited to library 2 gets 404 for library 1, exactly like for a missing title.
        let mut set = Template::WatchOnly.permission_set();
        set.libraries = Libraries::Only([2].into());
        let id = env
            .state
            .with_store(|s| s.create_account("Gast", AccountKind::Guest, "x", &set))
            .unwrap()
            .unwrap();
        let guest = auth::new_token().unwrap();
        env.state
            .with_store(|s| s.create_session(id, &guest))
            .unwrap()
            .unwrap();
        let (hidden, hidden_body) = get(&app, "/api/v1/titles/1/artwork/poster", &guest).await;
        let (missing, missing_body) = get(&app, "/api/v1/titles/999/artwork/poster", &guest).await;
        assert_eq!(
            (hidden, &hidden_body),
            (StatusCode::NOT_FOUND, &missing_body)
        );
        assert_eq!(missing, StatusCode::NOT_FOUND);
        assert_eq!(
            get(&app, "/api/v1/titles/4/artwork/poster", &guest).await.0,
            StatusCode::OK
        );
        let (_, visible) = get(&app, "/api/v1/titles", &guest).await;
        assert_eq!(visible["titles"].as_array().unwrap().len(), 1);

        // Without a session: 401, no image.
        let (status, _) = send(
            &app,
            request("GET", "/api/v1/titles/1/artwork/poster", None, Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // A kids profile (age 6): only the title with a known age within it; unrated and 16+ are 404.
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
        let kid_id = kid["id"].as_i64().unwrap();
        let (status, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{kid_id}/switch"),
                Some(&owner),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            get(&app, "/api/v1/titles/1/artwork/poster", &owner).await.0,
            StatusCode::OK
        );
        for hidden in [2, 3] {
            assert_eq!(
                get(
                    &app,
                    &format!("/api/v1/titles/{hidden}/artwork/poster"),
                    &owner
                )
                .await
                .0,
                StatusCode::NOT_FOUND,
                "title {hidden} is above the profile's age or unrated"
            );
        }
    }

    #[tokio::test]
    async fn continue_watching_and_the_library_page_carry_the_poster() {
        let env = seeded();
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let (_, profiles) = get(&app, "/api/v1/profiles", &owner).await;
        let profile = profiles["profiles"][0]["id"].as_i64().unwrap();
        env.state
            .with_store(|s| s.save_progress(profile, 1, 60.0, Some(600.0)))
            .unwrap()
            .unwrap();
        let (_, cont) = get(&app, "/api/v1/continue", &owner).await;
        let item = &cont["items"][0];
        let version = env.art(1, ArtKind::Poster).unwrap().version;
        assert_eq!(
            item["poster"],
            format!("/api/v1/titles/1/artwork/poster?v={version}")
        );
        assert!(
            item["backdrop"]
                .as_str()
                .unwrap()
                .contains("/artwork/backdrop?v=")
        );
        assert!(item["logo"].as_str().unwrap().contains("/artwork/logo?v="));
        let (status, html) = page(&app, "/", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(&format!(
            "src=\"/api/v1/titles/1/artwork/poster?v={version}&amp;w=640\""
        )));
        assert!(html.contains("loading=\"lazy\""));
        let (_, title_page) = page(&app, "/titles/1", Some(&owner)).await;
        assert!(title_page.contains("Ein kleiner Drache."));
    }

    /// Covers of discover hits (TestFlight feedback): fetched once from the open source, then
    /// served from the cache folder; agent keys and odd ids get 404; films need the TMDB key.
    #[tokio::test]
    async fn discover_covers_are_fetched_once_and_kept() {
        let show = json!({"id": 7, "image": {
            "medium": "https://static.tvmaze.com/uploads/images/medium_portrait/0/2.jpg"}});
        // Wikidata names OL1W, which Open Library merged into OL2W.
        let env = env(Fake::default()
            .json("api.tvmaze.com/shows/7?", &show)
            .image("medium_portrait/0/2.jpg", &jpeg(60))
            .image("/b/olid/OL5M-M.jpg", &png(61))
            .on("/w/olid/OL1W-M.jpg", 404, &[], b"")
            .json(
                "openlibrary.org/works/OL1W.json",
                &json!({"key": "/works/OL1W",
                "type": {"key": "/type/redirect"}, "location": "/works/OL2W"}),
            )
            // The record lists covers, the first slot is empty: the covers API finds none.
            .json(
                "openlibrary.org/works/OL2W.json",
                &json!({"key": "/works/OL2W", "type": {"key": "/type/work"}, "covers": [-1, 77]}),
            )
            .image("/b/id/77-M.jpg", &jpeg(62)));
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let fetch = |path: &str| {
            let app = app.clone();
            let request = request("GET", path, Some(&owner), Value::Null);
            async move {
                let response = send_raw(&app, request).await;
                let status = response.status();
                let mime = response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .map(|v| v.to_str().unwrap().to_owned());
                let body = http_body_util::BodyExt::collect(response.into_body())
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec();
                (status, mime, body)
            }
        };
        let (status, mime, body) = fetch("/api/v1/discover/artwork/series/7").await;
        assert_eq!(
            (status, mime.as_deref()),
            (StatusCode::OK, Some("image/jpeg"))
        );
        assert_eq!(body, jpeg(60));
        let calls = env.net.total();
        let (status, _, body) = fetch("/api/v1/discover/artwork/series/7").await;
        assert_eq!((status, body), (StatusCode::OK, jpeg(60)));
        assert_eq!(env.net.total(), calls, "second view from the cache");
        let (status, mime, _) = fetch("/api/v1/discover/artwork/book/OL5M").await;
        assert_eq!(
            (status, mime.as_deref()),
            (StatusCode::OK, Some("image/png"))
        );
        let (status, _, body) = fetch("/api/v1/discover/artwork/book/OL1W").await;
        assert_eq!(
            (status, body),
            (StatusCode::OK, jpeg(62)),
            "merged work followed"
        );
        assert_eq!(
            fetch("/api/v1/discover/artwork/movie/Q1").await.0,
            StatusCode::NOT_FOUND,
            "no TMDB key, no film poster"
        );
        assert_eq!(env.net.requests("themoviedb").len(), 0);
        assert_eq!(
            fetch("/api/v1/discover/artwork/book/OL5M%2E..").await.0,
            StatusCode::NOT_FOUND
        );
        let (_, key) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/agent-keys",
                Some(&owner),
                json!({"name": "Hermes"}),
            ),
        )
        .await;
        let agent = key["token"].as_str().unwrap().to_owned();
        let (status, _) = get(&app, "/api/v1/discover/artwork/series/7", &agent).await;
        assert!(
            matches!(status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
            "images are for people only: {status}"
        );
    }

    /// ADR 0006: agent keys (CLI, MCP) never see images or text from TMDB, and the contract
    /// check rejects both names.
    #[tokio::test]
    async fn agents_get_no_images_and_no_tmdb_text() {
        let env = seeded();
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let (_, key) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/agent-keys",
                Some(&owner),
                json!({"name": "Hermes"}),
            ),
        )
        .await;
        let agent = key["token"].as_str().unwrap().to_owned();

        let (status, list) = get(&app, "/api/v1/titles?q=urmel", &agent).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["titles"].as_array().unwrap().len(), 1);
        crate::contract::assert_tool_output("library_search", &list);
        let (status, detail) = get(&app, "/api/v1/titles/1", &agent).await;
        assert_eq!(status, StatusCode::OK);
        crate::contract::assert_tool_output("title_get", &detail);
        let text = format!("{list}{detail}");
        for word in [
            "poster", "backdrop", "logo", "overview", "Drache", "tmdb", "artwork",
        ] {
            assert!(!text.contains(word), "agent output mentions {word}: {text}");
        }
        assert!(detail["title"]["sources"].get("overview").is_none());
        // The image route is closed to agent keys, the title route stays open.
        for kind in ["poster", "logo"] {
            assert_eq!(
                get(&app, &format!("/api/v1/titles/1/artwork/{kind}"), &agent)
                    .await
                    .0,
                StatusCode::NOT_FOUND
            );
        }
        // The same title for a person has all of it.
        let (_, person) = get(&app, "/api/v1/titles/1", &owner).await;
        assert!(person["title"]["poster"].is_string() && person["title"]["overview"].is_string());
        assert!(person["title"]["logo"].is_string());
        // The contract check itself rejects them, so no tool output can add them unnoticed.
        for bad in [
            json!({"schema_version": 1, "titles": [{"id": 1, "kind": "movie", "name": "A", "original_name": null, "year": 1, "file_count": 1, "poster": "/x"}]}),
            json!({"schema_version": 1, "titles": [{"id": 1, "kind": "movie", "name": "A", "original_name": null, "year": 1, "file_count": 1, "overview": "x"}]}),
            json!({"schema_version": 1, "titles": [{"id": 1, "kind": "movie", "name": "A", "original_name": null, "year": 1, "file_count": 1, "logo": "/x"}]}),
        ] {
            let result = std::panic::catch_unwind(|| {
                crate::contract::assert_tool_output("library_search", &bad)
            });
            assert!(result.is_err(), "accepted {bad}");
        }
        // And the mark of an image host in any text.
        let result = std::panic::catch_unwind(|| {
            crate::contract::assert_tool_output(
                "library_search",
                &json!({"schema_version": 1, "titles": [{"id": 1, "kind": "movie", "name": "https://image.tmdb.org/t/p/w780/x.jpg", "original_name": null, "year": 1, "file_count": 1}]}),
            )
        });
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn tmdb_key_is_set_and_cleared_by_the_owner_and_never_shown() {
        let env = env(Fake::default());
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let patch = |body: Value| request("PATCH", "/api/v1/settings", Some(&owner), body);
        let key = "0123456789abcdef0123456789abcdef";
        let (status, body) = send(&app, patch(json!({"tmdb_api_key": "short key!"}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!body.to_string().contains("short key"));
        let (_, settings) = get(&app, "/api/v1/settings", &owner).await;
        assert_eq!(settings["tmdb_api_key_set"], false);
        let (status, _) = send(&app, patch(json!({"tmdb_api_key": format!(" {key} ")}))).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, settings) = get(&app, "/api/v1/settings", &owner).await;
        assert_eq!(settings["tmdb_api_key_set"], true);
        assert!(!settings.to_string().contains(key));
        let stored = env
            .state
            .with_store(|s| s.get_secret(TMDB_SECRET))
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.as_deref(),
            Some(key.as_bytes()),
            "trimmed, stored encrypted"
        );
        let raw: Vec<u8> = env
            .state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT ciphertext FROM secret WHERE name = 'tmdb_api_key'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .unwrap();
        assert!(!raw.windows(key.len()).any(|w| w == key.as_bytes()));

        // The services page (D103, simple view too) says "set" and mentions the display-only
        // rule, never the key; the server page only points there.
        let (status, html) = page(&app, "/manage/services", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Key stored") && html.contains("ADR 0006"));
        assert!(html.contains(r#"name="tmdb_api_key""#));
        assert!(!html.contains(key));
        let (_, html) = page(&app, "/manage/server", Some(&owner)).await;
        assert!(html.contains("/manage/services#tmdb") && !html.contains(key));

        let (status, _) = send(&app, patch(json!({"clear_tmdb_api_key": true}))).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, settings) = get(&app, "/api/v1/settings", &owner).await;
        assert_eq!(settings["tmdb_api_key_set"], false);
    }

    // -- Scaled copies ---------------------------------------------------------------

    #[test]
    fn size_steps_round_up_and_keep_the_original_beyond_the_last() {
        assert_eq!(size_step(0), None);
        assert_eq!(size_step(1), Some(320));
        assert_eq!(size_step(900), Some(960));
        assert_eq!(size_step(960), Some(960));
        assert_eq!(size_step(1920), Some(1920));
        assert_eq!(size_step(2560), Some(2560));
        assert_eq!(size_step(2561), None);
    }

    async fn image_response(
        app: &axum::Router,
        uri: &str,
        token: &str,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let response = send_raw(app, request("GET", uri, Some(token), Value::Null)).await;
        let status = response.status();
        let headers = response.headers().clone();
        let body = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, headers, body)
    }

    /// Without a working ffmpeg a sized request still gets the original: never a broken image.
    #[tokio::test]
    async fn a_sized_request_falls_back_to_the_original_without_ffmpeg() {
        let mut env = seeded();
        env.state = env
            .state
            .clone()
            .with_transcoding(crate::playback::Transcoding {
                ffmpeg: env.dir.path().join("no-ffmpeg"),
                ..crate::playback::Transcoding::default()
            });
        let big = jpeg_sized(4000, 3000, 5);
        let art = store_copy(env.dir.path(), 1, ArtKind::Poster, "tmdb", &big).unwrap();
        env.state
            .with_store(|s| s.put_artwork(1, ArtKind::Poster, &art))
            .unwrap()
            .unwrap();
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let uri = format!("/api/v1/titles/1/artwork/poster?v={}&w=640", art.version);
        let (status, headers, body) = image_response(&app, &uri, &owner).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, big);
        assert_eq!(headers["etag"], format!("\"{}\"", art.version));
        assert!(
            !env.dir
                .path()
                .join("artwork/sized")
                .join(format!("1-poster-{}-640.jpg", art.version))
                .exists()
        );
    }

    /// Needs a real ffmpeg (skipped without): a 1200 × 1800 poster scaled into the 640 step as
    /// JPEG with its own ETag and kept on disk, the original for a step above its size, and a
    /// transparent logo that stays PNG.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn real_ffmpeg_scales_to_the_step_once_and_keeps_logos_png() {
        let Some((ffmpeg, _)) = real_tools() else {
            eprintln!("SKIPPED real_ffmpeg_scales_to_the_step_once_and_keeps_logos_png: no ffmpeg");
            return;
        };
        let mut env = seeded();
        env.state = env
            .state
            .clone()
            .with_transcoding(crate::playback::Transcoding {
                ffmpeg: ffmpeg.clone(),
                ..crate::playback::Transcoding::default()
            });
        let scratch = tempfile::tempdir().unwrap();
        let make = |source: &str, name: &str| {
            let out = scratch.path().join(name);
            let status = Command::new(&ffmpeg)
                .args([
                    "-hide_banner",
                    "-v",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    source,
                ])
                .args(["-frames:v", "1"])
                .arg(&out)
                .status()
                .unwrap();
            assert!(status.success());
            std::fs::read(out).unwrap()
        };
        let poster = make("testsrc2=s=1200x1800", "poster.jpg");
        make("color=c=red@0.5:s=1600x600,format=rgba", "logo.png");
        let poster_art = store_copy(env.dir.path(), 1, ArtKind::Poster, "tmdb", &poster).unwrap();
        let logo_path = std::fs::canonicalize(scratch.path())
            .unwrap()
            .join("logo.png");
        let logo_art = local_art(&logo_path).unwrap();
        env.state
            .with_store(|s| {
                s.put_artwork(1, ArtKind::Poster, &poster_art)?;
                s.put_artwork(1, ArtKind::Logo, &logo_art)
            })
            .unwrap()
            .unwrap();
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let size = |bytes: &[u8]| image_size(&mut std::io::Cursor::new(bytes)).unwrap();

        let uri = format!(
            "/api/v1/titles/1/artwork/poster?v={}&w=600",
            poster_art.version
        );
        let (status, headers, body) = image_response(&app, &uri, &owner).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/jpeg");
        assert_eq!(headers["etag"], format!("\"{}-w640\"", poster_art.version));
        assert_eq!(
            headers["cache-control"],
            "private, max-age=31536000, immutable"
        );
        let (width, height) = size(&body);
        assert_eq!(height, 640);
        assert!((426..=427).contains(&width), "{width}");
        assert!(body.len() < poster.len());
        let kept = env
            .dir
            .path()
            .join("artwork/sized")
            .join(format!("1-poster-{}-640.jpg", poster_art.version));
        assert_eq!(std::fs::read(&kept).unwrap(), body);
        // Served from the kept copy: a marker written into it comes back.
        std::fs::write(&kept, jpeg_sized(427, 640, 9)).unwrap();
        assert_eq!(
            image_response(&app, &uri, &owner).await.2,
            jpeg_sized(427, 640, 9)
        );
        let revalidate = axum::http::Request::builder()
            .method("GET")
            .uri(&uri)
            .header("authorization", format!("Bearer {owner}"))
            .header("if-none-match", format!("\"{}-w640\"", poster_art.version))
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            send_raw(&app, revalidate).await.status(),
            StatusCode::NOT_MODIFIED
        );

        // A step above the original's size answers the original itself.
        let uri = format!(
            "/api/v1/titles/1/artwork/poster?v={}&w=2000",
            poster_art.version
        );
        let (_, headers, body) = image_response(&app, &uri, &owner).await;
        assert_eq!(body, poster);
        assert_eq!(headers["etag"], format!("\"{}\"", poster_art.version));

        let uri = format!(
            "/api/v1/titles/1/artwork/logo?v={}&w=1000",
            logo_art.version
        );
        let (status, headers, body) = image_response(&app, &uri, &owner).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/png");
        assert_eq!(size(&body), (1280, 480));
    }

    // -- Embedded covers -------------------------------------------------------------

    /// A JPEG with a real frame header of `width` x `height` (the pixels are not there).
    fn jpeg_sized(width: u16, height: u16, tag: u8) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        out.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        out.extend_from_slice(&[0xFF, 0xC0, 0, 17, 8]);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        out.extend_from_slice(&[tag; 8]);
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    fn png_sized(width: u32, height: u32, tag: u8) -> Vec<u8> {
        let mut out = PNG_HEAD[..8].to_vec();
        out.extend_from_slice(&[0, 0, 0, 13]);
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[tag; 8]);
        out
    }

    /// An archive with the entries as named (names are not checked, so `../x` works).
    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, body) in files {
                zip.start_file(*name, stored).unwrap();
                zip.write_all(body).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    fn container(opf: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="{opf}" media-type="application/oebps-package+xml"/></rootfiles></container>"#
        )
    }

    fn package(extra_metadata: &str, manifest: &str) -> String {
        format!(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>T</dc:title>{extra_metadata}</metadata><manifest>{manifest}</manifest></package>"#
        )
    }

    /// An EPUB with the OPF at `opf_path` and more entries; `epub_cover` of it.
    fn epub_cover_of(opf_path: &str, opf: &str, entries: &[(&str, &[u8])]) -> Option<Vec<u8>> {
        let dir = tempfile::tempdir().unwrap();
        let container = container(opf_path);
        let mut files: Vec<(&str, &[u8])> = vec![
            ("META-INF/container.xml", container.as_bytes()),
            (opf_path, opf.as_bytes()),
        ];
        files.extend_from_slice(entries);
        let path = dir.path().join("book.epub");
        std::fs::write(&path, archive(&files)).unwrap();
        epub_cover(&path)
    }

    #[test]
    fn epub_cover_follows_epub3_property_epub2_meta_and_the_name_rule() {
        // EPUB 3: the `cover-image` property beats an image with `cover` in its name; the href
        // is relative to the OPF and percent-encoded.
        let opf = package(
            "",
            r#"<item id="decoy" href="images/decoy-cover.jpg" media-type="image/jpeg"/>
               <item id="c" href="images/a%20b.png" media-type="image/png" properties="x cover-image"/>"#,
        );
        let found = epub_cover_of(
            "OEBPS/content.opf",
            &opf,
            &[
                ("OEBPS/images/a b.png", &png(1)),
                ("OEBPS/images/decoy-cover.jpg", &jpeg(2)),
            ],
        );
        assert_eq!(found, Some(png(1)));

        // EPUB 2: `<meta name="cover" content="ID">` names the manifest item.
        let opf = package(
            r#"<meta name="cover" content="img1"/><meta name="other" content="img2"/>"#,
            r#"<item id="img2" href="other.jpg" media-type="image/jpeg"/>
               <item id="img1" href="Images/front.jpg" media-type="image/jpeg"/>
               <item id="cover-decoy" href="decoy.jpg" media-type="image/jpeg"/>"#,
        );
        let found = epub_cover_of(
            "content.opf",
            &opf,
            &[
                ("Images/front.jpg", &jpeg(3)),
                ("other.jpg", &jpeg(4)),
                ("decoy.jpg", &jpeg(5)),
            ],
        );
        assert_eq!(found, Some(jpeg(3)));

        // Neither: an image whose id or file name says `cover`.
        let opf = package(
            "",
            r#"<item id="logo" href="logo.jpg" media-type="image/jpeg"/>
               <item id="coverpage-image" href="pic.jpg" media-type="image/jpeg"/>"#,
        );
        let found = epub_cover_of(
            "content.opf",
            &opf,
            &[("logo.jpg", &jpeg(6)), ("pic.jpg", &jpeg(7))],
        );
        assert_eq!(found, Some(jpeg(7)));

        // No cover at all.
        let opf = package(
            "",
            r#"<item id="logo" href="logo.jpg" media-type="image/jpeg"/>"#,
        );
        assert_eq!(
            epub_cover_of("content.opf", &opf, &[("logo.jpg", &jpeg(8))]),
            None
        );
    }

    #[test]
    fn epub_cover_takes_only_jpeg_and_png_and_checks_the_bytes() {
        // An SVG cover image is skipped, the JPEG that follows by name is taken.
        let opf = package(
            "",
            r#"<item id="svg" href="c.svg" media-type="image/svg+xml" properties="cover-image"/>
               <item id="cover" href="c.jpg" media-type="image/jpeg"/>"#,
        );
        let found = epub_cover_of(
            "content.opf",
            &opf,
            &[("c.svg", b"<svg/>"), ("c.jpg", &jpeg(1))],
        );
        assert_eq!(found, Some(jpeg(1)));
        // A manifest that says PNG over bytes that are none (HTML, WebP) gives nothing.
        let opf = package(
            "",
            r#"<item id="c" href="c.png" media-type="image/png" properties="cover-image"/>"#,
        );
        assert_eq!(
            epub_cover_of("content.opf", &opf, &[("c.png", b"<html></html>")]),
            None
        );
        let webp = [b"RIFF\0\0\0\0WEBP".as_slice(), &[0; 8]].concat();
        assert_eq!(
            epub_cover_of("content.opf", &opf, &[("c.png", &webp)]),
            None
        );
        // Not an archive, no container, no package document.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.epub");
        std::fs::write(&path, b"plain text").unwrap();
        assert_eq!(epub_cover(&path), None);
        std::fs::write(&path, archive(&[("mimetype", b"application/epub+zip")])).unwrap();
        assert_eq!(epub_cover(&path), None);
        let container = container("missing.opf");
        std::fs::write(
            &path,
            archive(&[("META-INF/container.xml", container.as_bytes())]),
        )
        .unwrap();
        assert_eq!(epub_cover(&path), None);
    }

    #[test]
    fn epub_cover_never_leaves_the_archive() {
        let tricks = [
            "../outside.jpg",
            "%2e%2e/outside.jpg",
            "sub/../../outside.jpg",
            "/abs.jpg",
            "https://example.com/outside.jpg",
            "c.jpg#fragment",
            "",
        ];
        for href in tricks {
            let opf = package(
                "",
                &format!(
                    r#"<item id="c" href="{href}" media-type="image/jpeg" properties="cover-image"/>"#
                ),
            );
            // The entries the tricks aim at exist: a sloppy lookup would find them.
            let found = epub_cover_of(
                "content.opf",
                &opf,
                &[
                    ("../outside.jpg", &jpeg(1)),
                    ("outside.jpg", &jpeg(1)),
                    ("/abs.jpg", &jpeg(1)),
                    ("abs.jpg", &jpeg(1)),
                    ("c.jpg", &jpeg(1)),
                ],
            );
            assert_eq!(found, None, "href {href:?}");
        }
        // The OPF in a folder: `..` may climb to the archive root, not above it.
        let opf = package(
            "",
            r#"<item id="c" href="../img/c.jpg" media-type="image/jpeg" properties="cover-image"/>"#,
        );
        assert_eq!(
            epub_cover_of("OEBPS/content.opf", &opf, &[("img/c.jpg", &jpeg(2))]),
            Some(jpeg(2))
        );
        let opf = package(
            "",
            r#"<item id="c" href="../../img/c.jpg" media-type="image/jpeg" properties="cover-image"/>"#,
        );
        assert_eq!(
            epub_cover_of("OEBPS/content.opf", &opf, &[("img/c.jpg", &jpeg(2))]),
            None
        );
        // A package path that climbs out is no package.
        assert_eq!(epub_cover_of("../content.opf", &package("", ""), &[]), None);
    }

    #[test]
    fn archive_entries_are_capped_whatever_the_header_says() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        std::fs::write(
            &path,
            archive(&[("big", &[7u8; 100]), ("small", &[7u8; 10])]),
        )
        .unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(zip_entry(&mut zip, "small", 10), Some(vec![7u8; 10]));
        assert_eq!(zip_entry(&mut zip, "big", 99), None);
        assert_eq!(zip_entry(&mut zip, "missing", 99), None);
    }

    #[test]
    fn image_sizes_come_from_the_headers_of_jpeg_and_png() {
        let size = |bytes: &[u8]| image_size(&mut std::io::Cursor::new(bytes));
        assert_eq!(size(&jpeg_sized(600, 600, 1)), Some((600, 600)));
        assert_eq!(size(&jpeg_sized(400, 600, 1)), Some((400, 600)));
        assert_eq!(size(&png_sized(1400, 1400, 1)), Some((1400, 1400)));
        assert_eq!(size(&png_sized(200, 300, 1)), Some((200, 300)));
        // A JPEG with an application segment in front (EXIF, ICC) is walked through.
        let mut with_exif = vec![
            0xFF, 0xD8, 0xFF, 0xE1, 0, 10, b'E', b'x', b'i', b'f', 0, 0, 1, 2,
        ];
        with_exif.extend_from_slice(&jpeg_sized(10, 20, 1)[2..]);
        assert_eq!(size(&with_exif), Some((10, 20)));
        // No frame header, truncated, or not an image.
        assert_eq!(size(&jpeg(1)), None);
        assert_eq!(size(&jpeg_sized(10, 20, 1)[..12]), None);
        assert_eq!(size(&png(1)), None);
        assert_eq!(size(b"GIF89a....."), None);
        assert_eq!(size(b""), None);
        assert_eq!(aspect(600, 600), Some(1.0));
        assert_eq!(aspect(400, 600), Some(0.667));
        assert_eq!(aspect(0, 600), None);
    }

    #[test]
    fn natural_order_puts_part_2_before_part_10() {
        let mut names = [
            "Buch/Part 10.mp3",
            "Buch/part 2.mp3",
            "Buch/Part 1.mp3",
            "Buch/Part 01a.mp3",
            "Buch/Part 11.mp3",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "Buch/Part 1.mp3",
                "Buch/Part 01a.mp3",
                "Buch/part 2.mp3",
                "Buch/Part 10.mp3",
                "Buch/Part 11.mp3"
            ]
        );
    }

    /// An executable script standing in for a tool; returns its path.
    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// A stand-in for ffmpeg: logs its arguments (one line per call) and prints `cover` unless
    /// the arguments contain `fail_on`.
    #[cfg(unix)]
    fn fake_ffmpeg(dir: &Path, cover: &Path, log: &Path, fail_on: &str) -> PathBuf {
        script(
            dir,
            "ffmpeg",
            &format!(
                "echo \"$@\" >> '{log}'\ncase \" $* \" in *\" {fail_on} \"*) echo boom >&2; exit 1;; esac\ncat '{cover}'",
                log = log.display(),
                cover = cover.display()
            ),
        )
    }

    #[cfg(unix)]
    #[test]
    fn audio_cover_asks_ffmpeg_for_the_attached_picture_and_falls_back_to_reencoding() {
        let tools = tempfile::tempdir().unwrap();
        let cover = tools.path().join("cover.bin");
        std::fs::write(&cover, jpeg(9)).unwrap();
        let log = tools.path().join("calls.log");
        let file = Path::new("/lib/Autor/Buch/part 1.mp3");

        let ffmpeg = fake_ffmpeg(tools.path(), &cover, &log, "never");
        assert_eq!(audio_cover(&ffmpeg, file), Some(jpeg(9)));
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            calls.trim(),
            "-v error -nostdin -i /lib/Autor/Buch/part 1.mp3 -map 0:v:0 -frames:v 1 -c:v copy -f image2pipe -"
        );

        // A picture that cannot be copied out is encoded as JPEG instead.
        std::fs::remove_file(&log).unwrap();
        let ffmpeg = fake_ffmpeg(tools.path(), &cover, &log, "copy");
        assert_eq!(audio_cover(&ffmpeg, file), Some(jpeg(9)));
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 2);
        assert!(calls.lines().nth(1).unwrap().contains("-c:v mjpeg -q:v 2"));

        // A relative path never passes for an option.
        let args = cover_args(Path::new("-evil.mp3"), false);
        assert_eq!(args[4], OsString::from("./-evil.mp3"));
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_failing_garbage_or_hanging_ffmpeg_gives_nothing() {
        let tools = tempfile::tempdir().unwrap();
        let file = Path::new("/lib/b.m4b");
        // Not there: skipped without a word.
        assert_eq!(audio_cover(&tools.path().join("no-ffmpeg"), file), None);
        // Fails for every try.
        let failing = script(tools.path(), "fails", "echo 'no such stream' >&2; exit 1");
        assert_eq!(audio_cover(&failing, file), None);
        // Succeeds but prints something that is no JPEG or PNG.
        let garbage = script(tools.path(), "garbage", "echo 'not an image'");
        assert_eq!(audio_cover(&garbage, file), None);
        // Prints nothing.
        let silent = script(tools.path(), "silent", "exit 0");
        assert_eq!(audio_cover(&silent, file), None);
        // Hangs: killed at the timeout.
        let hang = script(tools.path(), "hang", "exec sleep 30");
        let started = Instant::now();
        assert_eq!(run_capture(&hang, &cover_args(file, false)), None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// An EPUB file with a cover image inside, written under `root`.
    fn write_epub(env: &Env, root: &Path, rel: &str, cover: &[u8]) {
        let opf = package(
            "",
            r#"<item id="c" href="c.jpg" media-type="image/jpeg" properties="cover-image"/>"#,
        );
        let container = container("content.opf");
        env.write(
            root,
            rel,
            &archive(&[
                ("META-INF/container.xml", container.as_bytes()),
                ("content.opf", opf.as_bytes()),
                ("c.jpg", cover),
            ]),
        );
    }

    #[test]
    fn an_embedded_epub_cover_comes_before_open_library_and_after_a_cover_file() {
        let net = Fake::default()
            .on("/w/olid/OL1W-L.jpg", 200, &[], &jpeg(50))
            .on("/w/olid/OL2W-L.jpg", 200, &[], &jpeg(51));
        let env = env(net);
        let books = env.library(1, "book");
        env.title(
            1,
            "book",
            "Buch",
            "UPDATE title SET openlibrary_id = 'OL1W' WHERE id = 1;",
        );
        env.media(1, &books, "Autor/Buch (1)/Buch.epub", 1);
        write_epub(
            &env,
            &books,
            "Autor/Buch (1)/Buch.epub",
            &jpeg_sized(400, 600, 1),
        );

        // Embedded wins over the network: Open Library is not even asked.
        let result = env.refresh(1, true);
        let poster = env.art(1, ArtKind::Poster).unwrap();
        assert_eq!(poster.source, "embedded", "{result}");
        assert_eq!(poster.path, "artwork/1/poster.jpg");
        assert_eq!(poster.mime, "image/jpeg");
        assert_eq!(poster.aspect, Some(0.667));
        assert_eq!(env.bytes_of(&poster), jpeg_sized(400, 600, 1));
        assert_eq!(env.net.total(), 0);
        assert_eq!(result["complete"], true);
        assert_eq!(env.next_check(1), None);
        // Nothing changes on the next sweep: same row, same version.
        env.refresh(1, false);
        assert_eq!(env.art(1, ArtKind::Poster).unwrap(), poster);

        // A cover file next to the book wins, and the copy of the embedded one goes away.
        env.write(&books, "Autor/Buch (1)/cover.jpg", &jpeg_sized(500, 500, 2));
        env.refresh(1, false);
        let local = env.art(1, ArtKind::Poster).unwrap();
        assert_eq!(local.source, "local");
        assert_eq!(local.aspect, Some(1.0));
        assert!(!env.dir.path().join("artwork/1/poster.jpg").exists());

        // Without it the embedded cover is back (the sweep after the file went away).
        std::fs::remove_file(books.join("Autor/Buch (1)/cover.jpg")).unwrap();
        env.refresh(1, false);
        let again = env.art(1, ArtKind::Poster).unwrap();
        assert_eq!(again.source, "embedded");
        assert_eq!(env.bytes_of(&again), jpeg_sized(400, 600, 1));

        // A book whose Open Library cover was fetched earlier gets the embedded one.
        env.title(
            2,
            "book",
            "Zwei",
            "UPDATE title SET openlibrary_id = 'OL2W' WHERE id = 2;",
        );
        env.media(1, &books, "Autor/Zwei (2)/Zwei.pdf", 2);
        env.refresh(2, true);
        let from_network = env.art(2, ArtKind::Poster).unwrap();
        assert_eq!(from_network.source, "openlibrary");
        assert_eq!(env.net.requests("OL2W").len(), 1);
        env.media(1, &books, "Autor/Zwei (2)/Zwei.epub", 2);
        write_epub(&env, &books, "Autor/Zwei (2)/Zwei.epub", &jpeg(60));
        env.refresh(2, false);
        let replaced = env.art(2, ArtKind::Poster).unwrap();
        assert_eq!(replaced.source, "embedded");
        assert_eq!(env.bytes_of(&replaced), jpeg(60));
        assert_eq!(env.net.requests("OL2W").len(), 1, "no new request");

        // Films and series never look inside their files.
        let movies = env.library(2, "movie");
        env.title(3, "movie", "Film", "");
        env.media(2, &movies, "Film/Film.epub", 3);
        write_epub(&env, &movies, "Film/Film.epub", &jpeg(61));
        env.refresh(3, false);
        assert!(env.art(3, ArtKind::Poster).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn an_audiobook_cover_comes_from_the_first_part_with_a_picture_and_ffmpeg_runs_once() {
        let tools = tempfile::tempdir().unwrap();
        let cover = tools.path().join("cover.bin");
        std::fs::write(&cover, png_sized(1400, 1400, 3)).unwrap();
        let log = tools.path().join("calls.log");
        let mut env = env(Fake::default());
        let ffmpeg = fake_ffmpeg(tools.path(), &cover, &log, "never");
        env.state = env
            .state
            .clone()
            .with_transcoding(crate::playback::Transcoding {
                ffmpeg,
                ..crate::playback::Transcoding::default()
            });
        let books = env.library(1, "book");
        env.title(1, "book", "Hörbuch", "");
        for part in ["Part 10", "Part 2", "Part 1", "Part 3"] {
            env.media(1, &books, &format!("Autor/Hörbuch/{part}.mp3"), 1);
        }
        let picture = r#"[{"index":0,"kind":"audio","codec":"mp3","default":false},{"index":1,"kind":"video","codec":"mjpeg","default":false}]"#;
        // Part 1 has no picture, so part 2 is the first to ask; the others have one as well.
        for part in ["Part 10", "Part 2", "Part 3"] {
            env.sql(&format!(
                "UPDATE media_file SET streams = '{picture}' WHERE rel_path = 'Autor/Hörbuch/{part}.mp3'"
            ));
        }

        let result = env.refresh(1, false);
        let poster = env.art(1, ArtKind::Poster).unwrap();
        assert_eq!(poster.source, "embedded", "{result}");
        assert_eq!(poster.mime, "image/png");
        assert_eq!(poster.path, "artwork/1/poster.png");
        assert_eq!(
            poster.aspect,
            Some(1.0),
            "square, like every audiobook cover"
        );
        assert_eq!(env.bytes_of(&poster), png_sized(1400, 1400, 3));
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 1);
        assert!(calls.contains("Part 2.mp3"), "{calls}");

        // Sweeps and lookups that follow leave it alone, ffmpeg is not run again.
        env.refresh(1, false);
        env.refresh(1, true);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        assert_eq!(env.net.total(), 0);

        // Parts without any picture stream never start ffmpeg.
        env.title(2, "book", "Ohne Bild", "");
        env.media(1, &books, "Autor/Ohne Bild/Part 1.m4b", 2);
        env.refresh(2, false);
        assert!(env.art(2, ArtKind::Poster).is_none());
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);

        // No ffmpeg on the machine: the book simply has no embedded cover.
        let env = env_without_ffmpeg();
        let books = env.library(1, "book");
        env.title(1, "book", "Hörbuch", "");
        env.media(1, &books, "Autor/Hörbuch/Part 1.mp3", 1);
        env.sql(&format!("UPDATE media_file SET streams = '{picture}'"));
        env.refresh(1, true);
        assert!(env.art(1, ArtKind::Poster).is_none());
    }

    #[cfg(unix)]
    fn env_without_ffmpeg() -> Env {
        let mut env = env(Fake::default());
        env.state = env
            .state
            .clone()
            .with_transcoding(crate::playback::Transcoding {
                ffmpeg: PathBuf::from("/nonexistent/ffmpeg"),
                ..crate::playback::Transcoding::default()
            });
        env
    }

    #[test]
    fn the_poster_aspect_reaches_the_list_and_the_detail_of_a_title_but_never_an_agent() {
        let env = env(Fake::default());
        let books = env.library(1, "book");
        env.title(1, "book", "Hörbuch", "");
        env.media(1, &books, "A/Hörbuch/Part 1.mp3", 1);
        env.write(&books, "A/Hörbuch/cover.jpg", &jpeg_sized(1000, 1000, 1));
        env.title(2, "book", "Roman", "");
        env.media(1, &books, "A/Roman/Roman.epub", 2);
        env.write(&books, "A/Roman/cover.png", &png_sized(400, 600, 2));
        env.title(3, "book", "Unbekannt", "");
        env.media(1, &books, "A/Unbekannt/u.epub", 3);
        env.write(&books, "A/Unbekannt/cover.jpg", &jpeg(3));
        for id in 1..=3 {
            env.refresh(id, false);
        }
        let all = symmedia_domain::permissions::PermissionSet {
            libraries: Libraries::All,
            ..Default::default()
        };
        let (list, detail) = env
            .state
            .with_store(|s| {
                let list = s.titles(&all, None, None)?;
                let detail = s.title(1, &all)?.unwrap();
                Ok::<_, StoreError>((list, detail))
            })
            .unwrap()
            .unwrap();
        let aspect = |id: i64| list.iter().find(|t| t.id == id).unwrap().poster_aspect;
        assert_eq!(aspect(1), Some(1.0));
        assert_eq!(aspect(2), Some(0.667));
        assert_eq!(aspect(3), None, "size unknown: no field");
        assert_eq!(detail.summary.poster_aspect, Some(1.0));
        let json = serde_json::to_value(&detail.summary).unwrap();
        assert_eq!(json["poster_aspect"], 1.0);
        let unknown = serde_json::to_value(list.iter().find(|t| t.id == 3).unwrap()).unwrap();
        assert!(unknown.get("poster_aspect").is_none());
        let mut for_agent = detail.summary.clone();
        for_agent.for_agent();
        let json = serde_json::to_value(&for_agent).unwrap();
        assert!(json.get("poster").is_none() && json.get("poster_aspect").is_none());
    }

    /// The LGPL ffmpeg and ffprobe of the workspace build folder (`scripts/build-ffmpeg-macos.sh`),
    /// else the ones on the PATH.
    #[cfg(unix)]
    fn real_tools() -> Option<(PathBuf, PathBuf)> {
        // ponytail: the build folder is found relative to this crate for the main checkout
        // (`Repos/symaira-media`) and a worktree (`Worktrees/symaira-media/<name>`); other layouts
        // fall back to the PATH.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let built = ["../../../..", "../../../../.."].map(|up| {
            manifest
                .join(up)
                .join("builds/symaira-media/ffmpeg-macos/bin")
        });
        let pairs = [
            (built[0].join("ffmpeg"), built[0].join("ffprobe")),
            (built[1].join("ffmpeg"), built[1].join("ffprobe")),
            (PathBuf::from("ffmpeg"), PathBuf::from("ffprobe")),
        ];
        pairs.into_iter().find(|(ffmpeg, ffprobe)| {
            [ffmpeg, ffprobe].iter().all(|t| {
                Command::new(t)
                    .arg("-version")
                    .stdout(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            })
        })
    }

    /// Needs a real ffmpeg (skipped without): an M4A with a PNG picture and one with a JPEG
    /// picture, found by the probe as a picture stream and read back through `refresh_title`.
    #[cfg(unix)]
    #[test]
    fn real_ffmpeg_extracts_png_and_jpeg_covers_of_m4a_files() {
        let Some((ffmpeg, ffprobe)) = real_tools() else {
            eprintln!("SKIPPED real_ffmpeg_extracts_png_and_jpeg_covers_of_m4a_files: no ffmpeg");
            return;
        };
        let run = |args: &[&str]| {
            let out = Command::new(&ffmpeg)
                .args(["-hide_banner", "-v", "error", "-y"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let mut env = env(Fake::default());
        env.state = env
            .state
            .clone()
            .with_transcoding(crate::playback::Transcoding {
                ffmpeg: ffmpeg.clone(),
                ..crate::playback::Transcoding::default()
            });
        let books = env.library(1, "book");
        let scratch = tempfile::tempdir().unwrap();
        let png_cover = scratch.path().join("cover.png");
        run(&[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=300x300",
            "-frames:v",
            "1",
            png_cover.to_str().unwrap(),
        ]);
        for (id, video_codec, mime) in [(1, "copy", "image/png"), (2, "mjpeg", "image/jpeg")] {
            env.title(id, "book", &format!("B{id}"), "");
            let rel = format!("A/B{id}/book.m4a");
            env.media(1, &books, &rel, id);
            let target = books.join(&rel);
            run(&[
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:d=1",
                "-i",
                png_cover.to_str().unwrap(),
                "-map",
                "0:a",
                "-map",
                "1:v",
                "-c:a",
                "aac",
                "-c:v",
                video_codec,
                "-disposition:v",
                "attached_pic",
                target.to_str().unwrap(),
            ]);
            // The streams the scan stores: the picture is a video stream.
            let probe = crate::probe::run(&ffprobe, &target).unwrap();
            assert!(
                probe
                    .streams
                    .iter()
                    .any(|s| s.kind == crate::probe::StreamKind::Video),
                "{:?}",
                probe.streams
            );
            let streams = serde_json::to_string(&probe.streams).unwrap();
            env.sql(&format!(
                "UPDATE media_file SET streams = '{streams}' WHERE rel_path = '{rel}'"
            ));
            env.refresh(id, false);
            let art = env.art(id, ArtKind::Poster).unwrap();
            assert_eq!((art.source.as_str(), art.mime.as_str()), ("embedded", mime));
            assert_eq!(art.aspect, Some(1.0));
            assert!(sniff(&env.bytes_of(&art)).is_some());
        }
    }

    // ---- Title facts (TestFlight feedback AHi1pFYaVGBzld1zsBqCc-U) ----

    /// Wikidata with one film (Q478212): a genre, a director, a trailer and one actor with a
    /// character role and a Commons image. Counts the calls.
    struct Wikidata(std::sync::atomic::AtomicUsize);

    impl crate::metadata::Http for Wikidata {
        fn get_json(
            &self,
            _: &str,
            params: &[(&str, String)],
        ) -> Result<Option<Value>, crate::metadata::MetaError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let ids = params
                .iter()
                .find(|(k, _)| *k == "ids")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let item = |id: &str| json!({"mainsnak": {"datavalue": {"value": {"id": id}}}, "rank": "normal"});
            let label = |l: &str| json!({"labels": {"en": {"value": l}}});
            let mut entities = serde_json::Map::new();
            for id in ids.split('|') {
                let mut role = item("Q1");
                role["qualifiers"] = json!({"P453": [{"datavalue": {"value": {"id": "Q10"}}}]});
                let e = match id {
                    "Q478212" => json!({"labels": {"en": {"value": "Sunshine"}}, "claims": {
                        "P136": [item("Q471839")], "P161": [role], "P57": [item("Q20")],
                        "P1651": [{"rank": "normal", "mainsnak": {"datavalue": {"value": "KDiNiQQaUnU"}},
                            "qualifiers": {"P3831": [{"datavalue": {"value": {"id": "Q622550"}}}]}}]}}),
                    "Q1" => json!({"labels": {"en": {"value": "Cillian Murphy"}}, "claims": {
                        "P18": [{"rank": "normal", "mainsnak": {"datavalue": {"value": "Cillian Murphy 2014.jpg"}}}]}}),
                    "Q10" => label("Capa"),
                    "Q20" => label("Danny Boyle"),
                    "Q471839" => label("science fiction film"),
                    _ => json!({"missing": ""}),
                };
                entities.insert(id.to_owned(), e);
            }
            Ok(Some(json!({"entities": entities})))
        }
    }

    fn facts_env(wikidata: Arc<Wikidata>) -> Env {
        let mut env = env(Fake::default()
            .on(
                "Special:FilePath/Cillian_Murphy_2014.jpg",
                302,
                &[(
                    "location",
                    "https://upload.wikimedia.org/wikipedia/commons/thumb/a/ab/C.jpg/300px-C.jpg",
                )],
                b"",
            )
            .image("upload.wikimedia.org", &jpeg(70)));
        env.state = env.state.clone().with_metadata(wikidata);
        let movies = env.library(1, "movie");
        env.title(
            1,
            "movie",
            "Sunshine",
            "UPDATE title SET wikidata_id = 'Q478212' WHERE id = 1;",
        );
        env.media(1, &movies, "Sunshine/Sunshine.mkv", 1);
        env.title(2, "movie", "Ohne Wikidata", "");
        env.media(1, &movies, "Ohne/Ohne.mkv", 2);
        env
    }

    fn expected_facts() -> Value {
        json!({
            "genres": ["science fiction"],
            "scores": [],
            "cast": [{"name": "Cillian Murphy", "role": "Capa", "photo": "/api/v1/people/Q1/photo", "qid": "Q1"}],
            "directors": ["Danny Boyle"],
            "directed_by": [{"name": "Danny Boyle", "role": null, "photo": null, "qid": "Q20"}],
            "studios": [],
            "countries": [],
            "trailer": {"youtube_id": "KDiNiQQaUnU", "url": "https://www.youtube.com/watch?v=KDiNiQQaUnU"},
            "version": crate::metadata::facts::FACTS_VERSION,
        })
    }

    /// TestFlight feedback AFu-K1WS6sPFXbid5jze3LI: a Discover hit opens a preview with the same
    /// facts as a title page, fetched live, and its people's portraits can be served after.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_discover_preview_gets_the_facts_of_a_title_not_in_the_library() {
        let wikidata = Arc::new(Wikidata(Default::default()));
        let env = facts_env(wikidata.clone());
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let (status, body) = get(
            &app,
            "/api/v1/discover/facts?kind=movie&wikidata_id=Q478212",
            &owner,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["facts"], expected_facts());
        let portrait = env
            .state
            .with_store(|s| s.person_photo_file("Q1"))
            .unwrap()
            .unwrap();
        assert!(
            portrait.is_some(),
            "the portrait is known for the photo route"
        );
        for bad in [
            "kind=music&wikidata_id=Q1",
            "kind=movie&wikidata_id=tt0448134",
        ] {
            let (status, _) = get(&app, &format!("/api/v1/discover/facts?{bad}"), &owner).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_title_page_gets_wikidata_facts_once_and_portraits_for_people_only() {
        let wikidata = Arc::new(Wikidata(Default::default()));
        let env = facts_env(wikidata.clone());
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let calls = || wikidata.0.load(std::sync::atomic::Ordering::SeqCst);

        let (status, detail) = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["facts"], expected_facts());
        assert_eq!(calls(), 3, "the item, the labels, the cast");
        let (_, again) = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(again["facts"], expected_facts());
        assert_eq!(calls(), 3, "second view from the cache table");
        // Facts cached in an older shape (no version: before people carried their Wikidata id
        // and the reception) are fetched again once.
        env.state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE title_facts SET facts = json_remove(facts, '$.directed_by', '$.cast[0].qid', '$.version')",
                    [],
                )
            })
            .unwrap()
            .unwrap();
        let (_, upgraded) = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(upgraded["facts"], expected_facts());
        assert_eq!(calls(), 6, "old cache shape fetched again");
        let _ = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(calls(), 6, "and then cached again");
        let (_, plain) = get(&app, "/api/v1/titles/2", &owner).await;
        assert!(plain.get("facts").is_none(), "no Wikidata id, no facts");

        // Agents read the open facts but get no portrait links.
        let (_, key) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/agent-keys",
                Some(&owner),
                json!({"name": "Hermes"}),
            ),
        )
        .await;
        let agent = key["token"].as_str().unwrap().to_owned();
        let (status, seen) = get(&app, "/api/v1/titles/1", &agent).await;
        assert_eq!(status, StatusCode::OK, "{seen}");
        assert_eq!(seen["facts"]["cast"][0]["name"], "Cillian Murphy");
        assert_eq!(seen["facts"]["cast"][0]["photo"], Value::Null);

        let fetch = |path: &str, token: &str| {
            let request = request("GET", path, Some(token), Value::Null);
            let app = app.clone();
            async move {
                let response = send_raw(&app, request).await;
                let status = response.status();
                let mime = response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .map(|v| v.to_str().unwrap().to_owned());
                let body = http_body_util::BodyExt::collect(response.into_body())
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec();
                (status, mime, body)
            }
        };
        let (status, mime, body) = fetch("/api/v1/people/Q1/photo", &owner).await;
        assert_eq!(
            (status, mime.as_deref(), body),
            (StatusCode::OK, Some("image/jpeg"), jpeg(70))
        );
        let total = env.net.total();
        assert_eq!(
            fetch("/api/v1/people/Q1/photo", &owner).await.0,
            StatusCode::OK
        );
        assert_eq!(env.net.total(), total, "second view from the cache folder");
        let url = &env.net.requests("Special:FilePath")[0];
        assert!(url.url.ends_with("?width=300"), "{}", url.url);
        for path in [
            "/api/v1/people/Q2/photo",
            "/api/v1/people/Q1%2E./photo",
            "/api/v1/people/x/photo",
        ] {
            assert_eq!(fetch(path, &owner).await.0, StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(
            fetch("/api/v1/people/Q1/photo", &agent).await.0,
            StatusCode::NOT_FOUND,
            "images are for people only"
        );
    }

    /// TestFlight feedback APJBQ8xoiUg4pinZ3N1G4-s: a backfill job fetches the facts of titles
    /// never opened, and the title list carries their scores for the covers.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_backfill_fetches_facts_and_the_title_list_shows_their_scores() {
        let wikidata = Arc::new(Wikidata(Default::default()));
        let env = facts_env(wikidata.clone());
        crate::title_facts::enqueue_backfill(&env.state);
        settle(&env.state).await;
        assert_eq!(
            wikidata.0.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "only the title with a Wikidata id"
        );
        env.sql(
            "UPDATE title_facts SET facts = json_set(facts, '$.scores',
                 json('[{\"source\": \"rotten_tomatoes\", \"value\": \"76%\"}]'))",
        );
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let (status, list) = get(&app, "/api/v1/titles", &owner).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let scores = |id: i64| {
            list["titles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == id)
                .unwrap()
                .get("scores")
                .cloned()
        };
        assert_eq!(
            scores(1),
            Some(json!([{"source": "rotten_tomatoes", "value": "76%"}]))
        );
        assert_eq!(scores(2), None, "no facts, no scores");
        // Looked up once: a second backfill queues nothing.
        crate::title_facts::enqueue_backfill(&env.state);
        settle(&env.state).await;
        assert_eq!(wikidata.0.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    /// The source being unreachable (offline mode, tests) is no error: the page has no facts, the
    /// try is postponed, and facts already cached stay even when their time is up.
    #[tokio::test]
    async fn without_a_source_the_title_page_has_no_facts_and_keeps_old_ones() {
        let env = facts_env(Arc::new(Wikidata(Default::default())));
        let env = Env {
            state: env
                .state
                .clone()
                .with_metadata(Arc::new(crate::metadata::Offline)),
            ..env
        };
        let app = router(env.state.clone());
        let owner = owner_token(&app).await;
        let (status, detail) = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert!(detail.get("facts").is_none(), "{detail}");
        let (facts, refresh_at): (Option<String>, i64) = env
            .state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT facts, refresh_at FROM title_facts WHERE title_id = 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .unwrap()
            .unwrap();
        assert!(facts.is_none());
        assert!(
            refresh_at > crate::auth::now(),
            "try again later, not on every view"
        );

        env.sql(&format!(
            "UPDATE title_facts SET facts = '{}', refresh_at = 0 WHERE title_id = 1",
            json!({"genres": ["Drama"], "directors": ["Jane Doe"]})
        ));
        let (_, stale) = get(&app, "/api/v1/titles/1", &owner).await;
        assert_eq!(
            stale["facts"],
            json!({"genres": ["Drama"], "scores": [], "cast": [], "directors": ["Jane Doe"],
                "studios": [], "countries": [], "trailer": null, "version": 0}),
            "old facts survive a failed refresh, older servers' gaps read as empty"
        );
    }

    /// Live smoke against Commons; run by hand:
    /// `cargo test -p symmedia live_person_photo -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs network"]
    fn live_person_photo() {
        let net = crate::net::UreqNet::default();
        let url = format!(
            "https://commons.wikimedia.org/wiki/Special:FilePath/{}?width=300",
            commons_name("Chris Evans Red 2024.jpg")
        );
        let bytes = download(&net, Host::Commons, &url, &["wikimedia.org"])
            .ok()
            .flatten()
            .expect("a portrait");
        println!("portrait: {} bytes, {:?}", bytes.len(), sniff(&bytes));
        assert!(sniff(&bytes).is_some());
    }

    #[test]
    fn commons_names_are_path_segments() {
        assert_eq!(
            commons_name("Cillian Murphy 2014.jpg"),
            "Cillian_Murphy_2014.jpg"
        );
        assert_eq!(commons_name("Ä/ö ?#.png"), "%C3%84%2F%C3%B6_%3F%23.png");
    }
}
