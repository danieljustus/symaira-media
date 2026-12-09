//! Library administration endpoints (phase 4). Only the library filter decides visibility (R51).

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::library::LibraryKind;
use crate::server::AppState;

pub(crate) async fn list_libraries(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let libraries = state
        .with_store(|s| s.list_libraries(&caller.effective.libraries))?
        .map_err(ApiError::internal)?;
    let libraries = state.with_store(|s| -> Result<Vec<Value>, ApiError> {
        libraries
            .into_iter()
            .map(|l| {
                let scan_key = crate::jobs::scan_key(l.id);
                let mut value = json!(l);
                value["scanning"] = json!(s.job_open(&scan_key).map_err(ApiError::internal)?);
                value["matching"] = json!(
                    s.job_open(&crate::jobs::match_key(l.id))
                        .map_err(ApiError::internal)?
                );
                // Report of the last finished scan, or why it failed for good.
                value["last_scan"] = match s.last_job_outcome(&scan_key).map_err(ApiError::internal)? {
                    Some(o) => json!({ "state": o.state, "report": o.result, "error": o.error, "at": o.updated_at }),
                    None => Value::Null,
                };
                Ok(value)
            })
            .collect()
    })??;
    Ok(api::ok(json!({ "libraries": libraries })))
}

#[derive(Deserialize)]
pub(crate) struct NewLibrary {
    name: String,
    kind: LibraryKind,
    path: String,
    #[serde(default)]
    required_languages: Vec<String>,
    #[serde(default)]
    preferred_languages: Vec<String>,
}

/// ISO 639-2 codes as ffprobe reports them (`ger`, `eng`).
fn valid_languages(languages: &[String]) -> bool {
    languages
        .iter()
        .all(|l| l.len() == 3 && l.bytes().all(|b| b.is_ascii_lowercase()))
}

/// Subfolders of the media folder per interface language (D76, Stufe 2).
pub(crate) fn default_folders(language: &str) -> [(LibraryKind, &'static str); 4] {
    if language == "de" {
        [
            (LibraryKind::Movie, "Filme"),
            (LibraryKind::Series, "Serien"),
            (LibraryKind::Book, "Bücher"),
            (LibraryKind::Audiobook, "Hörbücher"),
        ]
    } else {
        [
            (LibraryKind::Movie, "Movies"),
            (LibraryKind::Series, "TV Shows"),
            (LibraryKind::Book, "Books"),
            (LibraryKind::Audiobook, "Audiobooks"),
        ]
    }
}

/// One folder level, no hidden folder, nothing that leaves the media folder.
fn valid_folder_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
}

/// Creates the media folder with one subfolder per kind (D76). Existing folders are kept, never
/// moved or emptied (ADR 0004). Returns kind, library name and canonical path per subfolder.
pub(crate) fn prepare_media_folders(
    root: &std::path::Path,
    folders: &[(LibraryKind, &str)],
) -> Result<Vec<(LibraryKind, String, String)>, ApiError> {
    let unusable = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "media_folder_unusable",
            "the media folder cannot be created there",
        )
    };
    if !root.is_absolute() {
        return Err(unusable());
    }
    let names: Vec<&str> = folders.iter().map(|(_, n)| n.trim()).collect();
    let distinct: std::collections::HashSet<String> =
        names.iter().map(|n| n.to_lowercase()).collect();
    if !names.iter().all(|n| valid_folder_name(n)) || distinct.len() != names.len() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "folder_name_invalid",
            "folder names must be different, one level, 1 to 64 characters",
        ));
    }
    let mut out = Vec::new();
    for (&(kind, _), name) in folders.iter().zip(names) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).map_err(|_| unusable())?;
        let path = std::fs::canonicalize(&dir).map_err(|_| unusable())?;
        let path = path.to_str().ok_or_else(unusable)?.to_owned();
        out.push((kind, name.to_owned(), path));
    }
    Ok(out)
}

/// The setup's media folder for the kinds a server has no library of (D76): set up before D76
/// or before books (Stufe 2), or libraries removed since. Same folders and names as the setup,
/// then a scan each.
pub(crate) async fn create_media_folder(
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let root = state
        .media_root()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| ApiError::unavailable("this server has no media folder configured"))?;
    let language = state
        .with_store(|s| s.language())?
        .map_err(ApiError::internal)?;
    let present: Vec<LibraryKind> = state
        .with_store(|s| s.list_libraries(&symmedia_domain::permissions::Libraries::All))?
        .map_err(ApiError::internal)?
        .into_iter()
        .map(|l| l.kind)
        .collect();
    let missing: Vec<(LibraryKind, &str)> = default_folders(&language)
        .into_iter()
        .filter(|(kind, _)| !present.contains(kind))
        .collect();
    if missing.is_empty() {
        return Err(ApiError::conflict(
            "library_exists",
            "the server already has a library of every kind",
        ));
    }
    let folders = prepare_media_folders(&root, &missing)?;
    let ids = state.with_store(|s| -> Result<Vec<i64>, ApiError> {
        let mut ids = Vec::new();
        for (kind, name, path) in &folders {
            if let Ok(id) = s
                .create_library(name, *kind, path, &[], &[])
                .map_err(ApiError::internal)?
            {
                ids.push(id);
            }
        }
        Ok(ids)
    })??;
    for id in &ids {
        crate::jobs::enqueue_scan(&state, *id)?;
    }
    Ok((
        StatusCode::CREATED,
        api::ok(json!({ "ids": ids, "path": root.to_string_lossy() })),
    )
        .into_response())
}

pub(crate) async fn create_library(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<NewLibrary>,
) -> Result<Response, ApiError> {
    let name = body.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(ApiError::invalid("name must be 1 to 64 characters"));
    }
    if !valid_languages(&body.required_languages) || !valid_languages(&body.preferred_languages) {
        return Err(ApiError::invalid(
            "languages must be ISO 639-2 codes such as ger or eng",
        ));
    }
    let requested = PathBuf::from(&body.path);
    if !requested.is_absolute() {
        return Err(ApiError::invalid("path must be absolute"));
    }
    let path = std::fs::canonicalize(&requested)
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| ApiError::invalid("path is not a readable folder"))?;
    let path = path
        .to_str()
        .ok_or_else(|| ApiError::invalid("path must be valid UTF-8"))?
        .to_owned();
    let id = state
        .with_store(|s| {
            s.create_library(
                &name,
                body.kind,
                &path,
                &body.required_languages,
                &body.preferred_languages,
            )
        })?
        .map_err(ApiError::internal)?
        .map_err(|()| {
            ApiError::conflict("library_exists", "name or folder already used by a library")
        })?;
    Ok((
        StatusCode::CREATED,
        api::ok(json!({ "id": id, "path": path })),
    )
        .into_response())
}

pub(crate) async fn delete_library(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    state.with_store(|s| -> Result<(), ApiError> {
        s.library(id, &caller.effective.libraries)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        s.delete_library(id).map_err(ApiError::internal)?;
        Ok(())
    })??;
    Ok(StatusCode::NO_CONTENT)
}

/// Queues a scan job (a match run follows); progress shows in `GET /libraries`.
pub(crate) async fn scan_library(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    let library = state
        .with_store(|s| s.library(id, &caller.effective.libraries))?
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let job = crate::jobs::enqueue_scan(&state, library.id)?;
    Ok((
        StatusCode::ACCEPTED,
        api::ok(json!({ "job": job, "scanning": true })),
    )
        .into_response())
}

pub(crate) async fn library_files(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let scope = &caller.effective.libraries;
    let files = state.with_store(|s| -> Result<_, ApiError> {
        s.library(id, scope)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        s.files(scope, Some(id), false).map_err(ApiError::internal)
    })??;
    Ok(api::ok(json!({ "files": files })))
}

#[derive(Deserialize)]
pub(crate) struct DirQuery {
    path: Option<String>,
}

/// Most entries listed per folder; enough to pick media folders.
const DIRS_MAX: usize = 1000;

/// Where the folder picker starts: typical mount points first (Docker `/media`, macOS `/Volumes`).
fn default_root() -> PathBuf {
    ["/media", "/Volumes", "/mnt", "/srv"]
        .into_iter()
        .map(PathBuf::from)
        .chain(std::env::var_os("HOME").map(PathBuf::from))
        .find(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Subfolders of a server folder, for the media folder picker (R39). Names only, no files.
pub(crate) async fn list_dirs(
    axum::extract::Query(query): axum::extract::Query<DirQuery>,
) -> Result<Json<Value>, ApiError> {
    let requested = match query.path.as_deref().map(str::trim) {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => default_root(),
    };
    if !requested.is_absolute() {
        return Err(ApiError::invalid("path must be absolute"));
    }
    let listing = tokio::task::spawn_blocking(move || -> Option<(PathBuf, Vec<String>)> {
        let dir = std::fs::canonicalize(&requested)
            .ok()
            .filter(|p| p.is_dir())?;
        let mut dirs: Vec<String> = std::fs::read_dir(&dir)
            .ok()?
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.'))
            .collect();
        dirs.sort_by_key(|n| n.to_lowercase());
        dirs.truncate(DIRS_MAX);
        Some((dir, dirs))
    })
    .await
    .map_err(ApiError::internal)?;
    let (dir, dirs) = listing.ok_or_else(|| ApiError::invalid("path is not a readable folder"))?;
    Ok(api::ok(json!({
        "path": dir.to_string_lossy(),
        "parent": dir.parent().map(|p| p.to_string_lossy().into_owned()),
        "dirs": dirs,
    })))
}

pub(crate) async fn unmatched_files(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let files = state
        .with_store(|s| s.files(&caller.effective.libraries, None, true))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "files": files })))
}
