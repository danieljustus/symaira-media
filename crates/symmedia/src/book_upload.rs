//! Adding a book file from the app (Leser nativ, D91): `POST /api/v1/books`.
//!
//! The body is the file itself and is streamed into the library folder, never held in memory.
//! EPUB (readable, without DRM) and PDF (`%PDF-`) go to the book library, audio files (M4B, MP3,
//! … with an audio stream ffprobe reads) to the audiobook library (plan buch-zu-hoerbuch, phase
//! 7); everything else is a 422 with a reason. The file lands as `Author/Title/name` like an
//! imported one (PDFs without metadata under `Importiert/`), a byte-identical file already there
//! is reused instead of copied, and a different file with the same name gets a number. Then the
//! library scans and groups it like the import does, and the answer names work and file.

use std::io::Write;
use std::path::{Path, PathBuf};

use axum::Extension;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::auth;
use crate::books;
use crate::import::clean;
use crate::library::{self, LibraryKind};
use crate::server::AppState;
use crate::store::StoreError;

#[derive(Deserialize)]
pub(crate) struct UploadQuery {
    name: Option<String>,
}

/// The library a file goes to by its extension: e-books to books, audio to audiobooks.
fn upload_kind(ext: &str) -> Option<LibraryKind> {
    if books::EBOOK_EXTENSIONS.contains(&ext) {
        Some(LibraryKind::Book)
    } else if books::AUDIO_EXTENSIONS.contains(&ext) {
        Some(LibraryKind::Audiobook)
    } else {
        None
    }
}

/// The file name as stored: no folders, no `..`, a plain stem and the original extension.
fn upload_name(raw: &str) -> Result<(String, String, LibraryKind), ApiError> {
    let name = raw.trim();
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
    {
        return Err(ApiError::invalid("name must be a plain file name"));
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let Some(kind) = upload_kind(&ext) else {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unsupported_type",
            "only EPUB, PDF and audiobooks (M4B, MP3, …) can be added",
        ));
    };
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let stem = clean(stem);
    Ok((format!("{stem}.{ext}"), ext, kind))
}

fn sha256(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_vec())
}

/// What the block of file work decided: where the file went and whether it was already there.
struct Placement {
    rel: String,
    existing: bool,
}

/// Reads an audio upload like the scan does; a file without an audio stream is no audiobook.
fn read_audio(ffprobe: &Path, root: &Path, temp_rel: &str) -> Result<books::BookMeta, String> {
    let probe = crate::probe::run(ffprobe, &root.join(temp_rel)).map_err(|e| e.to_string())?;
    if !probe
        .streams
        .iter()
        .any(|s| matches!(s.kind, crate::probe::StreamKind::Audio))
    {
        return Err("the file has no audio stream".into());
    }
    Ok(books::from_audio(&probe, root, temp_rel))
}

/// `Author/Title/name` like the import; PDFs without metadata go under `Importiert/`. A
/// byte-identical file at the target is reused, a different one with the same name gets a number.
fn place(
    root: &Path,
    temp: &Path,
    name: &str,
    ext: &str,
    ffprobe: &Path,
) -> Result<Placement, ApiError> {
    let temp_rel = temp
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ApiError::internal("temporary upload has no name"))?;
    let meta = if upload_kind(ext) == Some(LibraryKind::Audiobook) {
        read_audio(ffprobe, root, temp_rel)
    } else {
        books::read_ebook(root, temp_rel).map(|(_, meta)| meta)
    }
    .map_err(|e| {
        let code = if ext == "pdf" {
            "not_a_pdf"
        } else {
            "unreadable"
        };
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, code, e)
    })?;
    if ext == "epub" && meta.drm {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "drm_protected",
            "this book is copy protected and cannot be added",
        ));
    }
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_owned();
    let mut rel = if ext == "pdf" {
        // No title and no author in a PDF: it waits under a neutral folder.
        format!("Importiert/{name}")
    } else {
        let author = meta
            .authors
            .first()
            .map(|a| clean(a))
            .unwrap_or_else(|| "Unbekannt".to_owned());
        // The folder names only win when the file itself says nothing.
        let title = if meta.source == "folder" {
            clean(&stem)
        } else {
            clean(meta.title.as_deref().unwrap_or(&stem))
        };
        format!("{author}/{title}/{name}")
    };
    let mut target = root.join(&rel);
    if target.exists() {
        // Only two files that really read the same are the same book.
        if let (Ok(here), Ok(upload)) = (sha256(&target), sha256(temp))
            && here == upload
        {
            return Ok(Placement {
                rel,
                existing: true,
            });
        }
        let dir = target
            .parent()
            .ok_or_else(|| ApiError::internal("upload target has no folder"))?
            .to_path_buf();
        let mut n = 2u32;
        loop {
            let numbered = format!("{stem} ({n}).{ext}");
            let candidate_rel = match rel.rsplit_once('/') {
                Some((folder, _)) => format!("{folder}/{numbered}"),
                None => numbered.clone(),
            };
            let candidate = dir.join(&numbered);
            if !candidate.exists() {
                rel = candidate_rel;
                target = candidate;
                break;
            }
            n += 1;
        }
    }
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| ApiError::internal(format!("creating {}: {e}", dir.display())))?;
    }
    std::fs::rename(temp, &target).map_err(|e| {
        ApiError::internal(format!("moving the upload to {}: {e}", target.display()))
    })?;
    Ok(Placement {
        rel,
        existing: false,
    })
}

/// Writes the request body into `path`, frame by frame.
async fn write_body(path: &Path, body: Body) -> Result<(), ApiError> {
    let mut file = std::fs::File::create(path)
        .map_err(|e| ApiError::internal(format!("creating {}: {e}", path.display())))?;
    let mut body = body;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "body_unreadable",
                format!("the upload stopped: {e}"),
            )
        })?;
        if let Ok(bytes) = frame.into_data() {
            file.write_all(&bytes)
                .map_err(|e| ApiError::internal(format!("writing the upload: {e}")))?;
        }
    }
    file.sync_all()
        .map_err(|e| ApiError::internal(format!("writing the upload: {e}")))
}

/// `POST /api/v1/books?name=`: a book file from the app into the first visible book library,
/// an audiobook into the first visible audiobook library.
pub(crate) async fn upload(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> Result<Response, ApiError> {
    // The route already rejects agent keys; adding books stays a human action (like `remove`).
    if caller.agent_key.is_some() {
        return Err(ApiError::forbidden());
    }
    let raw = query
        .name
        .ok_or_else(|| ApiError::invalid("name is required"))?;
    let (name, ext, kind) = upload_name(&raw)?;
    let library = state
        .with_store(|s| s.library_of_kind(kind, &caller.effective.libraries))?
        .map_err(ApiError::internal)?
        .ok_or_else(|| match kind {
            LibraryKind::Audiobook => ApiError::conflict(
                "no_audiobook_library",
                "no audiobook library is visible to this account",
            ),
            _ => ApiError::conflict(
                "no_book_library",
                "no book library is visible to this account",
            ),
        })?;
    let root = PathBuf::from(&library.path);
    // Hidden and with the real extension: the scan of a concurrent run skips it, the reader of
    // the file gets the extension it checks.
    let token = auth::new_token().map_err(ApiError::internal)?;
    let temp = root.join(format!(".symmedia-upload-{token}.{ext}"));
    if let Err(e) = write_body(&temp, body).await {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    // The same bytes anywhere in a visible library of the kind: that work opens, nothing is copied.
    let size = std::fs::metadata(&temp).map(|m| m.len()).unwrap_or(0);
    let candidates = state
        .with_store(|s| s.book_files_of_size(size, kind, &caller.effective.libraries))?
        .map_err(ApiError::internal)?;
    if !candidates.is_empty() {
        let probe = temp.clone();
        let same = tokio::task::spawn_blocking(move || {
            let upload = sha256(&probe).ok()?;
            candidates
                .into_iter()
                .find(|(_, _, path)| sha256(path).is_ok_and(|h| h == upload))
        })
        .await
        .map_err(ApiError::internal)?;
        if let Some((file_id, title_id, _)) = same {
            let _ = std::fs::remove_file(&temp);
            return Ok((
                StatusCode::CREATED,
                api::ok(json!({ "title_id": title_id, "file_id": file_id, "existing": true })),
            )
                .into_response());
        }
    }
    let (place_root, place_temp) = (root.clone(), temp.clone());
    let ffprobe = state.ffprobe().to_path_buf();
    let placed =
        tokio::task::spawn_blocking(move || place(&place_root, &place_temp, &name, &ext, &ffprobe))
            .await
            .map_err(ApiError::internal)?;
    // Renamed into place or still there on a rejection.
    let _ = std::fs::remove_file(&temp);
    let placed = placed?;

    // Same steps as the import: scan reads the file, grouping makes the work.
    library::scan(&state, &library, state.ffprobe().to_path_buf()).await?;
    crate::catalog_api::run_match(&state, library.id, kind, false);
    let row = state.with_store(|s| -> Result<Option<(i64, Option<i64>)>, StoreError> {
        Ok(s.conn()
            .query_row(
                "SELECT id, title_id FROM media_file WHERE library_id = ?1 AND rel_path = ?2",
                params![library.id, placed.rel],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    })?;
    let (file_id, title_id) = row
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::internal("the uploaded book did not reach the catalog"))?;
    let title_id = title_id
        .ok_or_else(|| ApiError::internal("the uploaded book did not get a work to belong to"))?;
    Ok((
        StatusCode::CREATED,
        api::ok(json!({
            "title_id": title_id,
            "file_id": file_id,
            "existing": placed.existing,
        })),
    )
        .into_response())
}

/// Largest cover the app may send.
const MAX_COVER: usize = 10 * 1024 * 1024;

/// The extension of a cover the app sent: JPEG (`FF D8 FF`) or PNG (`89 50 4E 47`).
fn cover_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("jpg"),
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        _ => None,
    }
}

/// `PUT /api/v1/books/{id}/cover`: a cover image beside one book file, never over an existing
/// image. Then the title's artwork is read from the files again (no network), so the new cover
/// shows on the title page and in the lists.
pub(crate) async fn cover(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(file_id): UrlPath<i64>,
    body: Body,
) -> Result<Response, ApiError> {
    // Like adding a book: a cover stays a human action.
    if caller.agent_key.is_some() {
        return Err(ApiError::forbidden());
    }
    let file = state
        .with_store(|s| s.book_file(file_id, &caller.effective))?
        .map_err(ApiError::internal)?
        .filter(|file| file.book.format == books::Format::Ebook)
        .ok_or_else(ApiError::not_found)?;
    let title_id = file.title_id.ok_or_else(ApiError::not_found)?;
    let bytes = axum::body::to_bytes(body, MAX_COVER).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "cover_too_large",
            "the cover is larger than 10 MiB",
        )
    })?;
    let Some(ext) = cover_extension(&bytes) else {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_an_image",
            "the cover must be a JPEG or PNG image",
        ));
    };
    let poster = crate::artwork::stem_poster(&file.root, &file.rel_path, ext)
        .ok_or_else(ApiError::not_found)?;
    // An image beside the file is the reader's: never replaced.
    let written = if crate::artwork::has_book_cover(&file.root, &file.rel_path) {
        false
    } else {
        let token = auth::new_token().map_err(ApiError::internal)?;
        let temp = poster.with_file_name(format!(".symmedia-cover-{token}"));
        let (temp_path, target) = (temp.clone(), poster.clone());
        let write = tokio::task::spawn_blocking(move || {
            std::fs::write(&temp_path, &bytes)?;
            std::fs::rename(&temp_path, &target)
        })
        .await
        .map_err(ApiError::internal)?;
        if let Err(e) = write {
            let _ = std::fs::remove_file(&temp);
            return Err(ApiError::internal(format!(
                "writing the cover to {}: {e}",
                poster.display()
            )));
        }
        true
    };
    if written {
        let worker = state.clone();
        tokio::task::spawn_blocking(move || {
            crate::artwork::refresh_title(&worker, title_id, false)
        })
        .await
        .map_err(ApiError::internal)?
        .map_err(|e| ApiError::internal(format!("reading the artwork: {e}")))?;
    }
    let poster = state
        .with_store(|s| s.artwork(title_id, crate::artwork::ArtKind::Poster))?
        .map_err(ApiError::internal)?
        .and_then(|art| {
            crate::artwork::art_url(title_id, crate::artwork::ArtKind::Poster, Some(art.version))
        });
    Ok((
        StatusCode::OK,
        api::ok(json!({ "written": written, "poster": poster })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_and_keep_their_extension() {
        assert_eq!(
            upload_name("Die Verwandlung.epub").unwrap(),
            (
                "Die Verwandlung.epub".into(),
                "epub".into(),
                LibraryKind::Book
            )
        );
        assert_eq!(
            upload_name("  Kafka: Ein Bericht?.PDF ").unwrap(),
            (
                "Kafka Ein Bericht.pdf".into(),
                "pdf".into(),
                LibraryKind::Book
            )
        );
        // Audiobooks go to the audiobook library.
        for (raw, ext) in [("Die Verwandlung.M4B", "m4b"), ("Teil 01.mp3", "mp3")] {
            let (_, got, kind) = upload_name(raw).unwrap();
            assert_eq!((got.as_str(), kind), (ext, LibraryKind::Audiobook), "{raw}");
        }
        for bad in ["../x.epub", "a/b.epub", "a\\b.epub", "", ".hidden.epub"] {
            assert!(upload_name(bad).is_err(), "{bad}");
        }
        assert_eq!(upload_name("x.txt").unwrap_err().code(), "unsupported_type");
        assert_eq!(upload_name("x.epub").unwrap().1, "epub");
    }
}

/// Adding books from the app against the real router (D91).
#[cfg(all(test, unix))]
mod http_tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::{Value, json};

    use crate::server::router;
    use crate::server::testing::*;

    const EPUB: &[u8] = include_bytes!("../tests/fixtures/verwandlung.epub");

    /// A server with an empty book library; the upload creates the titles.
    async fn fixture() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        crate::server::AppState,
        axum::Router,
        String,
        i64,
        std::path::PathBuf,
    ) {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let books = media.path().join("Bücher");
        std::fs::create_dir_all(&books).unwrap();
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
        (dir, media, state, app, owner, library, books)
    }

    fn upload_req_as(name: &str, bytes: &[u8], token: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder()
            .method("POST")
            .uri(format!("/api/v1/books?name={name}"))
            .header("content-type", "application/octet-stream");
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        builder.body(Body::from(bytes.to_vec())).unwrap()
    }

    /// A minimal EPUB whose content is encrypted (no font obfuscation).
    fn drm_epub() -> Vec<u8> {
        use std::io::Write;
        let container = r#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Gesperrt</dc:title></metadata><manifest/><spine/></package>"#;
        let enc = r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/></enc:EncryptedData></encryption>"#;
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, body) in [
                ("mimetype", "application/epub+zip"),
                ("META-INF/container.xml", container),
                ("content.opf", opf),
                ("META-INF/encryption.xml", enc),
            ] {
                zip.start_file(name, stored).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn upload_takes_an_epub_and_groups_it() {
        let (_dir, _media, _state, app, owner, _library, books) = fixture().await;
        let response = send_raw(&app, upload_req_as("verwandlung.epub", EPUB, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["existing"], false, "{body}");
        let title = body["title_id"].as_i64().unwrap();
        let file = body["file_id"].as_i64().unwrap();
        // Author/Title/name like the import, and the catalog groups it into a work.
        let placed = books.join("Franz Kafka/Die Verwandlung/verwandlung.epub");
        assert_eq!(std::fs::read(&placed).unwrap(), EPUB);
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
        assert_eq!(detail["title"]["name"], "Die Verwandlung");
        assert_eq!(detail["formats"][0]["files"][0], file);
        let (status, opened) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/files/{file}/open"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");

        // A PDF without metadata goes under Importiert/ and becomes its own work.
        let pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n";
        let response = send_raw(&app, upload_req_as("Bugreport.pdf", pdf, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["existing"], false, "{body}");
        assert_ne!(body["title_id"].as_i64().unwrap(), title);
        assert_eq!(
            std::fs::read(books.join("Importiert/Bugreport.pdf")).unwrap(),
            pdf.as_slice()
        );
        assert_eq!(
            send(
                &app,
                request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null),
            )
            .await
            .1["titles"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn upload_rejects_drm_unreadable_and_non_pdf() {
        let (_dir, _media, _state, app, owner, _library, books) = fixture().await;
        let cases: [(&str, Vec<u8>, &str); 4] = [
            ("gesperrt.epub", drm_epub(), "drm_protected"),
            ("kaputt.epub", b"not a zip".to_vec(), "unreadable"),
            (
                "angriff.pdf",
                b"<html>kein PDF</html>".to_vec(),
                "not_a_pdf",
            ),
            ("notiz.txt", b"text".to_vec(), "unsupported_type"),
        ];
        for (name, bytes, code) in cases {
            let response = send_raw(&app, upload_req_as(name, &bytes, Some(&owner))).await;
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{name}"
            );
            let body = crate::server::testing::json_body(response).await;
            assert_eq!(body["error"]["code"], code, "{name}: {body}");
        }
        // Paths never reach the file system.
        let response = send_raw(
            &app,
            upload_req_as("..%2Fausbruch.epub", EPUB, Some(&owner)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Nothing of the rejected uploads stayed behind.
        let left: Vec<_> = std::fs::read_dir(&books)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn uploading_the_same_file_again_reuses_it() {
        let (_dir, _media, _state, app, owner, _library, books) = fixture().await;
        let response = send_raw(&app, upload_req_as("verwandlung.epub", EPUB, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let first = crate::server::testing::json_body(response).await;
        let response = send_raw(&app, upload_req_as("verwandlung.epub", EPUB, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let again = crate::server::testing::json_body(response).await;
        assert_eq!(again["existing"], true, "{again}");
        assert_eq!(again["title_id"], first["title_id"]);
        assert_eq!(again["file_id"], first["file_id"]);
        assert!(
            !books
                .join("Franz Kafka/Die Verwandlung/verwandlung (2).epub")
                .exists()
        );

        // The same name with other bytes keeps both books.
        let mut changed = EPUB.to_vec();
        changed.extend_from_slice(b"\n");
        let response = send_raw(
            &app,
            upload_req_as("verwandlung.epub", &changed, Some(&owner)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let different = crate::server::testing::json_body(response).await;
        assert_eq!(different["existing"], false, "{different}");
        assert_ne!(different["file_id"], first["file_id"]);
        assert!(
            books
                .join("Franz Kafka/Die Verwandlung/verwandlung (2).epub")
                .exists()
        );
        assert_eq!(
            send(
                &app,
                request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null)
            )
            .await
            .1["titles"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "the numbered copy joins the same work"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_book_already_in_another_library_opens_instead_of_a_copy() {
        let (_dir, media, state, app, owner, _library, books) = fixture().await;
        // The same EPUB under another name in a second book library (a Calibre folder).
        let calibre = media
            .path()
            .join("Calibre/Franz Kafka/Die Verwandlung (12)");
        std::fs::create_dir_all(&calibre).unwrap();
        std::fs::write(calibre.join("Die Verwandlung - Franz Kafka.epub"), EPUB).unwrap();
        let (_, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Calibre", "kind": "book", "path": media.path().join("Calibre")}),
            ),
        )
        .await;
        let second = created["id"].as_i64().unwrap();
        let library = state
            .with_store(|s| s.library(second, &symmedia_domain::permissions::Libraries::All))
            .unwrap()
            .unwrap()
            .unwrap();
        crate::library::scan(&state, &library, state.ffprobe().to_path_buf())
            .await
            .unwrap();
        crate::catalog_api::run_match(&state, library.id, crate::library::LibraryKind::Book, false);
        let known = state
            .with_store(|s| {
                s.book_files_of_size(
                    EPUB.len() as u64,
                    crate::library::LibraryKind::Book,
                    &symmedia_domain::permissions::Libraries::All,
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(known.len(), 1, "{known:?}");

        let response = send_raw(&app, upload_req_as("verwandlung.epub", EPUB, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["existing"], true, "{body}");
        assert_eq!(body["file_id"], known[0].0);
        assert_eq!(body["title_id"], known[0].1);
        assert!(!books.join("Franz Kafka").exists(), "nothing was copied");
    }

    /// Plan buch-zu-hoerbuch, phase 7: an M4B from the app lands in the audiobook library and
    /// becomes the audiobook format of the work the e-book already made.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_audiobook_becomes_a_format_of_the_work() {
        const M4B: &[u8] = include_bytes!("../tests/fixtures/verwandlung.m4b");
        let (_dir, media, state, _app, owner, _library, _books) = fixture().await;
        // The scan reads audio with the real ffprobe, like `books::scan_reads_books_and_audiobooks`.
        let app = router(state.with_ffprobe("ffprobe".into()));
        let audio = media.path().join("Hörbücher");

        // Without an audiobook library the M4B has nowhere to go.
        let response = send_raw(&app, upload_req_as("verwandlung.m4b", M4B, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["error"]["code"], "no_audiobook_library", "{body}");

        std::fs::create_dir_all(&audio).unwrap();
        let (status, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Hörbücher", "kind": "audiobook", "path": audio}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        let response = send_raw(&app, upload_req_as("verwandlung.epub", EPUB, Some(&owner))).await;
        let book = crate::server::testing::json_body(response).await;
        let response = send_raw(&app, upload_req_as("verwandlung.m4b", M4B, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let heard = crate::server::testing::json_body(response).await;
        assert_eq!(heard["existing"], false, "{heard}");
        // Author and title from the tags, like the import.
        assert_eq!(
            std::fs::read(audio.join("Franz Kafka/Die Verwandlung/verwandlung.m4b")).unwrap(),
            M4B
        );
        assert_eq!(heard["title_id"], book["title_id"], "one work, two formats");
        let (_, detail) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/titles/{}", heard["title_id"]),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        let formats: Vec<&str> = detail["formats"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["format"].as_str().unwrap())
            .collect();
        assert_eq!(formats, ["ebook", "audiobook"], "{detail}");
        assert_eq!(detail["formats"][1]["files"][0], heard["file_id"]);

        // The same file again opens the work, no copy.
        let response = send_raw(&app, upload_req_as("verwandlung.m4b", M4B, Some(&owner))).await;
        let again = crate::server::testing::json_body(response).await;
        assert_eq!(again["existing"], true, "{again}");
        assert_eq!(again["file_id"], heard["file_id"]);

        // A file that only says it is audio is turned away and leaves nothing behind.
        let response = send_raw(
            &app,
            upload_req_as("kaputt.m4b", b"kein Hoerbuch", Some(&owner)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["error"]["code"], "unreadable", "{body}");
        let left: Vec<_> = std::fs::read_dir(&audio)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["Franz Kafka"], "{left:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_key_may_not_add_books() {
        let (_dir, _media, state, app, _owner, _library, books) = fixture().await;
        let (_, key) = state
            .with_store(|s| s.create_agent_key(1, "bot"))
            .unwrap()
            .unwrap()
            .unwrap();
        let response = send_raw(&app, upload_req_as("verwandlung.epub", EPUB, Some(&key))).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["error"]["code"], "agent_not_allowed", "{body}");
        assert!(std::fs::read_dir(&books).unwrap().next().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_book_library_the_upload_is_a_conflict() {
        let (_dir, state) = crate::server::testing::state();
        let app = router(state);
        let owner = owner_token(&app).await;
        let response = send_raw(&app, upload_req_as("verwandlung.epub", EPUB, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["error"]["code"], "no_book_library", "{body}");
    }

    fn cover_req(file: i64, bytes: &[u8], token: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder()
            .method("PUT")
            .uri(format!("/api/v1/books/{file}/cover"))
            .header("content-type", "image/jpeg");
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        builder.body(Body::from(bytes.to_vec())).unwrap()
    }

    /// A few bytes with a JPEG head: enough for the server to know the image kind.
    fn jpeg(tag: u8) -> Vec<u8> {
        let jfif = b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0";
        [&[0xFF, 0xD8, 0xFF, 0xE0, 0, 16][..], jfif, &[tag; 8]].concat()
    }

    fn png(tag: u8) -> Vec<u8> {
        [
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..],
            &[0, 0, 0, 13],
            b"IHDR",
            &[0, 0, 0, 10, 0, 0, 0, 15],
            &[tag; 8],
        ]
        .concat()
    }

    /// D91: a cover the app sends lands beside the book file under the name the local artwork
    /// reads, shows on the title at once, and never replaces an image that is already there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cover_beside_a_book_shows_and_is_never_replaced() {
        let (dir, _media, state, _app, owner, _library, books) = fixture().await;
        // The artwork copies live in the data folder; the fixture server has none.
        let app = router(state.with_data_dir(dir.path().to_path_buf()));
        let pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n";
        let response = send_raw(&app, upload_req_as("Bugreport.pdf", pdf, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let uploaded = crate::server::testing::json_body(response).await;
        let file = uploaded["file_id"].as_i64().unwrap();
        let title = uploaded["title_id"].as_i64().unwrap();
        let (_, before) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/titles/{title}"),
                Some(&owner),
                Value::Null,
            ),
        )
        .await;
        assert!(before["title"]["poster"].is_null(), "{before}");

        let image = jpeg(1);
        let response = send_raw(&app, cover_req(file, &image, Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["written"], true, "{body}");
        let poster = body["poster"].as_str().expect("a poster").to_owned();
        assert!(
            poster.starts_with(&format!("/api/v1/titles/{title}/artwork/poster?v=")),
            "{poster}"
        );
        let placed = books.join("Importiert/Bugreport-poster.jpg");
        assert_eq!(std::fs::read(&placed).unwrap(), image);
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
        assert_eq!(detail["title"]["poster"], poster.as_str(), "{detail}");

        // Other bytes do not replace it, and no number is made up.
        let response = send_raw(&app, cover_req(file, &jpeg(2), Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["written"], false, "{body}");
        assert_eq!(body["poster"], poster);
        assert_eq!(std::fs::read(&placed).unwrap(), image);

        // A PNG keeps its own extension.
        let response = send_raw(
            &app,
            cover_req(file, b"<html>kein Bild</html>", Some(&owner)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["error"]["code"], "not_an_image", "{body}");

        let other = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer\n<<>>\n%%EOF\n";
        let response = send_raw(&app, upload_req_as("Notizen.pdf", other, Some(&owner))).await;
        let second = crate::server::testing::json_body(response).await;
        assert_ne!(second["existing"], true, "{second}");
        let file = second["file_id"].as_i64().unwrap();
        let response = send_raw(&app, cover_req(file, &png(3), Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["written"], true, "{body}");
        assert!(
            books.join("Importiert/Notizen-poster.png").exists(),
            "{body}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cover_needs_a_book_file_and_no_agent_key() {
        let (_dir, _media, state, app, owner, _library, _books) = fixture().await;
        let response = send_raw(&app, cover_req(9999, &jpeg(1), Some(&owner))).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let (_, key) = state
            .with_store(|s| s.create_agent_key(1, "bot"))
            .unwrap()
            .unwrap()
            .unwrap();
        let response = send_raw(&app, cover_req(9999, &jpeg(1), Some(&key))).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = crate::server::testing::json_body(response).await;
        assert_eq!(body["error"]["code"], "agent_not_allowed", "{body}");
    }
}
