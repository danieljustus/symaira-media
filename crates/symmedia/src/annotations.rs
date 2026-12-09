//! Highlights, notes and bookmarks of the native reader (Leser nativ, D91).
//!
//! An annotation belongs to a profile and a work; its id is a lowercase UUID made by the device,
//! so the same annotation carries the same key on every device. Devices edit offline and sync
//! whole rows: the row with the newer `updated_at` wins, and every answer is the stored row, so
//! the losing device learns the winner. Deleting sets a tombstone (`deleted`), so other devices
//! drop it too. Only e-book files of the work are accepted; the library filter of `/reading`
//! applies (ADR 0011).

use axum::extract::{Path, State};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::books::Format;
use crate::reading;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Upper bound of the locator object, as agreed with the apps.
const MAX_LOCATOR: usize = 1024;
const MAX_QUOTE: usize = 4000;
const MAX_NOTE: usize = 10000;
const KINDS: [&str; 2] = ["highlight", "bookmark"];
const COLORS: [&str; 5] = ["yellow", "green", "blue", "pink", "purple"];

/// One annotation as the devices exchange it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Annotation {
    pub id: String,
    pub file_id: Option<i64>,
    pub kind: String,
    pub locator: Value,
    pub quote: Option<String>,
    pub note: Option<String>,
    pub color: Option<String>,
    pub chapter: Option<usize>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

fn annotation_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Annotation> {
    Ok(Annotation {
        id: r.get(0)?,
        file_id: r.get(1)?,
        kind: r.get(2)?,
        locator: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
        quote: r.get(4)?,
        note: r.get(5)?,
        color: r.get(6)?,
        chapter: r.get::<_, Option<i64>>(7)?.map(|c| c as usize),
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        deleted: r.get::<_, i64>(10)? == 1,
    })
}

const ANNOTATION_COLUMNS: &str =
    "id, file_id, kind, locator, quote, note, color, chapter, created_at, updated_at, deleted";

impl Store {
    /// Every annotation of the profile on the work, tombstones included.
    pub fn book_annotations(
        &self,
        profile_id: i64,
        title_id: i64,
    ) -> Result<Vec<Annotation>, StoreError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {ANNOTATION_COLUMNS} FROM book_annotation
             WHERE profile_id = ?1 AND title_id = ?2 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map(params![profile_id, title_id], annotation_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn stored_annotation(
        &self,
        profile_id: i64,
        id: &str,
    ) -> Result<Option<Annotation>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {ANNOTATION_COLUMNS} FROM book_annotation
                     WHERE profile_id = ?1 AND id = ?2"
                ),
                params![profile_id, id],
                annotation_from_row,
            )
            .optional()?)
    }

    /// Stores an annotation when it is new or newer than the stored one; returns the row that
    /// counts afterwards (the incoming one or the stored winner).
    pub fn save_book_annotation(
        &self,
        profile_id: i64,
        title_id: i64,
        annotation: &Annotation,
    ) -> Result<Annotation, StoreError> {
        let tx = self.conn().unchecked_transaction()?;
        if let Some(stored) = self.stored_annotation(profile_id, &annotation.id)?
            && annotation.updated_at <= stored.updated_at
        {
            return Ok(stored);
        }
        tx.execute(
            "INSERT INTO book_annotation (profile_id, id, title_id, file_id, kind, locator, quote,
                note, color, chapter, created_at, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (profile_id, id) DO UPDATE SET
                title_id = excluded.title_id, file_id = excluded.file_id, kind = excluded.kind,
                locator = excluded.locator, quote = excluded.quote, note = excluded.note,
                color = excluded.color, chapter = excluded.chapter,
                created_at = excluded.created_at, updated_at = excluded.updated_at,
                deleted = excluded.deleted",
            params![
                profile_id,
                annotation.id,
                title_id,
                annotation.file_id,
                annotation.kind,
                serde_json::to_string(&annotation.locator)?,
                annotation.quote,
                annotation.note,
                annotation.color,
                annotation.chapter.map(|c| c as i64),
                annotation.created_at,
                annotation.updated_at,
                i64::from(annotation.deleted)
            ],
        )?;
        tx.commit()?;
        Ok(annotation.clone())
    }
}

/// `8-4-4-4-12` lowercase hex, as the apps make it (no uppercase, no braces).
fn is_uuid(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, len)| {
            g.len() == len
                && g.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn text_field(value: Option<String>, max: usize, name: &str) -> Result<Option<String>, ApiError> {
    match value {
        Some(t) if t.trim().is_empty() => Ok(None),
        Some(t) if t.chars().count() > max => Err(ApiError::invalid(format!(
            "{name} must be at most {max} characters"
        ))),
        other => Ok(other),
    }
}

#[derive(Deserialize)]
pub(crate) struct SaveAnnotation {
    file_id: i64,
    kind: String,
    locator: Value,
    #[serde(default)]
    quote: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    chapter: Option<usize>,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    deleted: bool,
}

/// `GET /api/v1/titles/{key}/annotations`: everything the profile has on the work.
pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let title_id = api::parse_id(&key)?;
    let profile = caller
        .profile
        .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))?;
    let annotations = state.with_store(|s| -> Result<_, ApiError> {
        reading::work(s, title_id, &caller.effective)?;
        s.book_annotations(profile, title_id)
            .map_err(ApiError::internal)
    })??;
    Ok(api::ok(json!({ "annotations": annotations })))
}

/// `PUT /api/v1/titles/{key}/annotations/{uuid}`: one annotation, newer wins, the answer is the
/// stored row (200) so the device learns which side won.
pub(crate) async fn put(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path((key, id)): Path<(String, String)>,
    JsonBody(body): JsonBody<SaveAnnotation>,
) -> Result<Json<Value>, ApiError> {
    let title_id = api::parse_id(&key)?;
    if !is_uuid(&id) {
        return Err(ApiError::invalid("id must be a lowercase UUID"));
    }
    if !KINDS.contains(&body.kind.as_str()) {
        return Err(ApiError::invalid("kind must be highlight or bookmark"));
    }
    if !body.locator.is_object() || body.locator.to_string().len() > MAX_LOCATOR {
        return Err(ApiError::invalid("locator must be a small JSON object"));
    }
    let color = match body.color.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(c) if COLORS.contains(&c) => Some(c.to_owned()),
        Some(_) => {
            return Err(ApiError::invalid(
                "color must be yellow, green, blue, pink or purple",
            ));
        }
    };
    let annotation = Annotation {
        id: id.clone(),
        file_id: Some(body.file_id),
        kind: body.kind.clone(),
        locator: body.locator.clone(),
        quote: text_field(body.quote.clone(), MAX_QUOTE, "quote")?,
        note: text_field(body.note.clone(), MAX_NOTE, "note")?,
        color,
        chapter: body.chapter,
        created_at: body.created_at,
        updated_at: body.updated_at,
        deleted: body.deleted,
    };
    let profile = caller
        .profile
        .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))?;
    let stored = state.with_store(|s| -> Result<_, ApiError> {
        let (formats, _) = reading::work(s, title_id, &caller.effective)?;
        let format = formats
            .iter()
            .find(|f| f.format == Format::Ebook && f.files.contains(&body.file_id))
            .ok_or_else(|| ApiError::invalid("file_id is not an e-book file of this title"))?;
        if annotation
            .chapter
            .is_some_and(|c| c >= format.chapters.len().max(1))
        {
            return Err(ApiError::invalid("chapter is out of range"));
        }
        s.save_book_annotation(profile, title_id, &annotation)
            .map_err(ApiError::internal)
    })??;
    Ok(api::ok(
        serde_json::to_value(stored).map_err(ApiError::internal)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_are_lowercase_and_grouped() {
        assert!(is_uuid("3f2504e0-4f89-11d3-9a0c-0305e82c3301"));
        assert!(
            !is_uuid("3F2504E0-4F89-11D3-9A0C-0305E82C3301"),
            "uppercase"
        );
        assert!(!is_uuid("3f2504e04f8911d39a0c0305e82c3301"), "no dashes");
        assert!(!is_uuid("3f2504e0-4f89-11d3-9a0c-0305e82c330"), "too short");
        assert!(!is_uuid("3f2504e0-4f89-11d3-9a0c-0305e82c330g"), "not hex");
        assert!(!is_uuid(""), "empty");
    }

    #[test]
    fn text_fields_drop_empty_and_limit_length() {
        assert_eq!(text_field(Some(" ".into()), 4, "quote").unwrap(), None);
        assert_eq!(
            text_field(Some("abcd".into()), 4, "quote").unwrap(),
            Some("abcd".to_owned())
        );
        assert!(text_field(Some("abcde".into()), 4, "quote").is_err());
        assert_eq!(text_field(None, 4, "quote").unwrap(), None);
    }
}

/// Highlights, notes and bookmarks against the real router: winner by `updated_at`, tombstones,
/// profiles and library filter, and the file of the work (D91).
#[cfg(all(test, unix))]
mod http_tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::server::router;
    use crate::server::testing::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        _media: tempfile::TempDir,
        state: crate::server::AppState,
        app: axum::Router,
        owner: String,
        title: i64,
        ebook: i64,
    }

    async fn fixture() -> Fixture {
        let (dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let books = media.path().join("Bücher");
        let path = books.join("Franz Kafka/Die Verwandlung/Die Verwandlung.epub");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, include_bytes!("../tests/fixtures/verwandlung.epub")).unwrap();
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
        scan(&app, &state, &owner, created["id"].as_i64().unwrap()).await;
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/titles?kind=book", Some(&owner), Value::Null),
        )
        .await;
        let title = list["titles"][0]["id"].as_i64().unwrap();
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
        Fixture {
            _dir: dir,
            _media: media,
            state,
            app,
            owner,
            title,
            ebook,
        }
    }

    const ID: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
    const OTHER: &str = "9a1c4a3e-1111-4c2b-8f0e-2f4b7d9c1e55";

    #[tokio::test]
    async fn newer_updated_at_wins_and_older_is_ignored() {
        let f = fixture().await;
        let uri = format!("/api/v1/titles/{}/annotations/{ID}", f.title);
        let (status, stored) = send(
            &f.app,
            request(
                "PUT",
                &uri,
                Some(&f.owner),
                json!({
                    "file_id": f.ebook, "kind": "highlight",
                    "locator": {"spine": 1, "start": 10, "end": 20},
                    "quote": "Gregor", "color": "yellow", "chapter": 1,
                    "created_at": 1000, "updated_at": 1000
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stored}");
        assert_eq!(stored["updated_at"], 1000);
        assert_eq!(stored["deleted"], false);
        assert_eq!(
            stored["locator"],
            json!({"spine": 1, "start": 10, "end": 20})
        );

        // The offline device with the older edit loses, and the answer tells it the winner.
        let (status, stored) = send(
            &f.app,
            request(
                "PUT",
                &uri,
                Some(&f.owner),
                json!({
                    "file_id": f.ebook, "kind": "highlight",
                    "locator": {"spine": 1, "start": 10, "end": 20},
                    "note": "alt", "created_at": 500, "updated_at": 500
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stored}");
        assert_eq!(stored["updated_at"], 1000);
        assert_eq!(stored["note"], Value::Null);

        // The newer edit of the other device wins.
        let (status, stored) = send(
            &f.app,
            request(
                "PUT",
                &uri,
                Some(&f.owner),
                json!({
                    "file_id": f.ebook, "kind": "highlight",
                    "locator": {"spine": 1, "start": 10, "end": 20},
                    "note": "neu", "created_at": 1000, "updated_at": 2000
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stored}");
        assert_eq!(stored["note"], "neu");
        assert_eq!(stored["updated_at"], 2000);
        assert_eq!(
            stored["color"],
            Value::Null,
            "a new row replaces the old one"
        );
    }

    #[tokio::test]
    async fn tombstones_are_listed() {
        let f = fixture().await;
        let base = format!("/api/v1/titles/{}/annotations", f.title);
        for (id, kind, updated_at) in [(ID, "bookmark", 10), (OTHER, "highlight", 20)] {
            send(
                &f.app,
                request(
                    "PUT",
                    &format!("{base}/{id}"),
                    Some(&f.owner),
                    json!({
                        "file_id": f.ebook, "kind": kind,
                        "locator": {"spine": 2, "offset": 5},
                        "created_at": updated_at, "updated_at": updated_at
                    }),
                ),
            )
            .await;
        }
        // Deleting is a tombstone: the row stays, so the other device drops it too.
        let (status, _) = send(
            &f.app,
            request(
                "PUT",
                &format!("{base}/{ID}"),
                Some(&f.owner),
                json!({
                    "file_id": f.ebook, "kind": "bookmark",
                    "locator": {"spine": 2, "offset": 5},
                    "created_at": 10, "updated_at": 30, "deleted": true
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = send(&f.app, request("GET", &base, Some(&f.owner), Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list = body["annotations"].as_array().unwrap();
        assert_eq!(list.len(), 2, "{body}");
        let deleted = list.iter().find(|a| a["id"] == ID).unwrap();
        assert_eq!(deleted["deleted"], true);
        assert_eq!(deleted["updated_at"], 30);
        assert_eq!(
            list.iter().find(|a| a["id"] == OTHER).unwrap()["deleted"],
            false
        );
    }

    #[tokio::test]
    async fn another_profile_sees_nothing_but_its_own() {
        let f = fixture().await;
        let base = format!("/api/v1/titles/{}/annotations", f.title);
        let (_, me) = send(
            &f.app,
            request("GET", "/api/v1/me", Some(&f.owner), Value::Null),
        )
        .await;
        let first = me["profile_id"].as_i64().unwrap();
        send(
            &f.app,
            request(
                "PUT",
                &format!("{base}/{ID}"),
                Some(&f.owner),
                json!({
                    "file_id": f.ebook, "kind": "highlight",
                    "locator": {"spine": 1, "start": 0, "end": 3},
                    "created_at": 1, "updated_at": 1
                }),
            ),
        )
        .await;
        let (status, created) = send(
            &f.app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&f.owner),
                json!({"name": "Zweit"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let second = created["id"].as_i64().unwrap();
        let (status, _) = send(
            &f.app,
            request(
                "POST",
                &format!("/api/v1/profiles/{second}/switch"),
                Some(&f.owner),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "switching to the second profile");
        let (_, body) = send(&f.app, request("GET", &base, Some(&f.owner), Value::Null)).await;
        assert_eq!(body["annotations"], json!([]), "{body}");
        // The own profile's list is complete again after switching back.
        let (status, _) = send(
            &f.app,
            request(
                "POST",
                &format!("/api/v1/profiles/{first}/switch"),
                Some(&f.owner),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "switching back");
        let (_, body) = send(&f.app, request("GET", &base, Some(&f.owner), Value::Null)).await;
        assert_eq!(body["annotations"].as_array().unwrap().len(), 1, "{body}");
    }

    #[tokio::test]
    async fn library_filter_hides_titles_and_their_annotations() {
        let f = fixture().await;
        let mut set = symmedia_domain::permissions::Template::WatchOnly.permission_set();
        set.libraries = symmedia_domain::permissions::Libraries::Only([999999].into());
        let id = f
            .state
            .with_store(|s| {
                s.create_account("Gast", crate::accounts::AccountKind::Guest, "x", &set)
            })
            .unwrap()
            .unwrap();
        let token = crate::auth::new_token().unwrap();
        f.state
            .with_store(|s| s.create_session(id, &token))
            .unwrap()
            .unwrap();
        for (method, uri) in [
            ("GET", format!("/api/v1/titles/{}/annotations", f.title)),
            (
                "PUT",
                format!("/api/v1/titles/{}/annotations/{ID}", f.title),
            ),
        ] {
            let (status, body) = send(
                &f.app,
                request(
                    method,
                    &uri,
                    Some(&token),
                    json!({
                        "file_id": f.ebook, "kind": "highlight",
                        "locator": {}, "created_at": 1, "updated_at": 1
                    }),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {body}");
        }
    }

    #[tokio::test]
    async fn bad_uuid_color_kind_locator_and_chapter_are_rejected() {
        let f = fixture().await;
        let base = format!("/api/v1/titles/{}/annotations", f.title);
        let body = json!({
            "file_id": f.ebook, "kind": "highlight",
            "locator": {"spine": 1, "start": 0, "end": 3},
            "created_at": 1, "updated_at": 1
        });
        let cases = [
            (
                format!("{base}/3F2504E0-4F89-11D3-9A0C-0305E82C3301"),
                body.clone(),
            ),
            (format!("{base}/keine-uuid"), body.clone()),
            (
                format!("{base}/{ID}"),
                json!({ "file_id": f.ebook, "kind": "note", "locator": {}, "created_at": 1, "updated_at": 1 }),
            ),
            (
                format!("{base}/{ID}"),
                json!({ "file_id": f.ebook, "kind": "highlight", "locator": {}, "color": "red", "created_at": 1, "updated_at": 1 }),
            ),
            (
                format!("{base}/{ID}"),
                json!({ "file_id": f.ebook, "kind": "highlight", "locator": [1, 2], "created_at": 1, "updated_at": 1 }),
            ),
            (
                format!("{base}/{ID}"),
                json!({ "file_id": f.ebook, "kind": "highlight", "locator": {}, "chapter": 99, "created_at": 1, "updated_at": 1 }),
            ),
            (
                format!("{base}/{ID}"),
                json!({ "file_id": f.ebook + 999, "kind": "highlight", "locator": {}, "created_at": 1, "updated_at": 1 }),
            ),
        ];
        for (uri, payload) in cases {
            let (status, body) = send(&f.app, request("PUT", &uri, Some(&f.owner), payload)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        }
        // Nothing of the rejected requests was stored.
        let (_, list) = send(&f.app, request("GET", &base, Some(&f.owner), Value::Null)).await;
        assert_eq!(list["annotations"], json!([]), "{list}");
    }
}
