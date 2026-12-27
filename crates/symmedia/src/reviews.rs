//! What a profile thinks of a title beyond its stars (D129): stars per aspect and a note, both
//! optional. Only the profile itself reads them: sharing (D101) passes on the stars, not the words,
//! and agents get neither.

use std::collections::BTreeMap;

use axum::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::Caller;
use crate::api::{ApiError, JsonBody};
use crate::auth;
use crate::history::{valid_rating, visible_title};
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub(crate) const MAX_NOTE: usize = 4000;

const SCREEN: [&str; 4] = ["story", "acting", "picture", "sound"];
/// The last one is for audiobooks.
const BOOK: [&str; 4] = ["story", "characters", "style", "narration"];

/// The aspects a title can get stars for, in the order to show them.
pub(crate) fn aspects(kind: &str, audiobook: bool) -> &'static [&'static str] {
    match (kind, audiobook) {
        ("book", true) => &BOOK,
        ("book", false) => &BOOK[..3],
        _ => &SCREEN,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Review {
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub aspects: BTreeMap<String, f64>,
}

impl Review {
    pub fn is_empty(&self) -> bool {
        self.note.is_empty() && self.aspects.is_empty()
    }

    /// For the title page, with the aspects this title can get stars for. A server that sends
    /// none of this knows no reviews.
    pub fn json(&self, offered: &[&str]) -> Value {
        json!({ "note": self.note, "aspects": self.aspects, "offered": offered })
    }
}

impl Store {
    pub(crate) fn review(&self, profile_id: i64, title_id: i64) -> Result<Review, StoreError> {
        let found: Option<(String, String)> = self
            .conn()
            .query_row(
                "SELECT note, aspects FROM title_review WHERE profile_id = ?1 AND title_id = ?2",
                params![profile_id, title_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(
            found.map_or_else(Review::default, |(note, aspects)| Review {
                note,
                aspects: serde_json::from_str(&aspects).unwrap_or_default(),
            }),
        )
    }

    /// Replaces the review; an empty one leaves no row.
    pub(crate) fn save_review(
        &self,
        profile_id: i64,
        title_id: i64,
        review: &Review,
    ) -> Result<(), StoreError> {
        if review.is_empty() {
            self.conn().execute(
                "DELETE FROM title_review WHERE profile_id = ?1 AND title_id = ?2",
                params![profile_id, title_id],
            )?;
            return Ok(());
        }
        self.conn().execute(
            "INSERT INTO title_review (profile_id, title_id, aspects, note, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (profile_id, title_id) DO UPDATE SET
                 aspects = excluded.aspects, note = excluded.note, updated_at = excluded.updated_at",
            params![profile_id, title_id, json!(review.aspects).to_string(), review.note, auth::now()],
        )?;
        Ok(())
    }

    fn title_kind(&self, title_id: i64) -> Result<String, StoreError> {
        Ok(self
            .conn()
            .query_row("SELECT kind FROM title WHERE id = ?1", [title_id], |row| {
                row.get(0)
            })?)
    }
}

/// `PUT /api/v1/titles/{key}/review`: the whole review; what is left out goes.
pub(crate) async fn put_review(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
    JsonBody(mut review): JsonBody<Review>,
) -> Result<StatusCode, ApiError> {
    let profile = caller.need_profile()?;
    let title = visible_title(&state, &caller, &key)?;
    review.note = review.note.trim().to_owned();
    if review.note.chars().count() > MAX_NOTE {
        return Err(ApiError::invalid(format!(
            "note must have at most {MAX_NOTE} characters"
        )));
    }
    if !review.aspects.values().all(|stars| valid_rating(*stars)) {
        return Err(ApiError::invalid("stars must be 0.5 to 5 in steps of 0.5"));
    }
    let kind = state
        .with_store(|s| s.title_kind(title))?
        .map_err(ApiError::internal)?;
    // With the narration: a book keeps those stars when its audiobook goes.
    let known = aspects(&kind, true);
    if !review.aspects.keys().all(|a| known.contains(&a.as_str())) {
        let known = known.join(", ");
        return Err(ApiError::invalid(format!("aspects must be of {known}")));
    }
    state
        .with_store(|s| s.save_review(profile, title, &review))?
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;

    use crate::server::router;
    use crate::server::testing::*;

    #[tokio::test]
    async fn a_review_belongs_to_the_profile_and_is_replaced_whole() {
        let (_dir, state) = state();
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO title (id, kind, name, created_at, updated_at) VALUES
                       (1, 'movie', 'Urmel', 0, 0), (2, 'book', 'Momo', 0, 0);
                     INSERT INTO library (id, name, kind, path, created_at) VALUES
                       (1, 'Filme', 'movie', '/filme', 0), (2, 'E-Books', 'book', '/buecher', 0);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state) VALUES
                       (1, 1, 'u.mkv', 1, 0, 0, 1, 'matched'), (2, 2, 'm.epub', 1, 0, 0, 2, 'matched');",
                )
            })
            .unwrap()
            .unwrap();
        let uri = "/api/v1/titles/1/review";
        let put = async |uri: &str, body| send(&app, request("PUT", uri, Some(&owner), body)).await;
        let review = async |title: i64| {
            let uri = format!("/api/v1/titles/{title}");
            let (_, detail) = send(&app, request("GET", &uri, Some(&owner), json!(null))).await;
            detail["review"].clone()
        };

        let offered = json!(["story", "acting", "picture", "sound"]);
        assert_eq!(
            review(1).await,
            json!({"note": "", "aspects": {}, "offered": offered})
        );
        assert_eq!(
            review(2).await["offered"],
            json!(["story", "characters", "style"]),
            "no narrator without an audiobook"
        );

        let body = json!({"note": "  Tolle Musik.\nEnde zu lang.  ", "aspects": {"sound": 5, "story": 2.5}});
        assert_eq!(put(uri, body).await.0, StatusCode::NO_CONTENT);
        assert_eq!(
            review(1).await,
            json!({"note": "Tolle Musik.\nEnde zu lang.", "aspects": {"sound": 5.0, "story": 2.5}, "offered": offered})
        );
        let narrated = json!({"aspects": {"narration": 4}});
        assert_eq!(
            put("/api/v1/titles/2/review", narrated.clone()).await.0,
            StatusCode::NO_CONTENT
        );

        for bad in [
            narrated,
            json!({"aspects": {"story": 5.5}}),
            json!({"aspects": {"story": 3.7}}),
            json!({"note": "x".repeat(super::MAX_NOTE + 1)}),
        ] {
            let (status, answer) = put(uri, bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        }
        assert_eq!(
            put("/api/v1/titles/99/review", json!({})).await.0,
            StatusCode::NOT_FOUND
        );

        // What is left out goes, and an empty review leaves nothing behind.
        assert_eq!(
            put(uri, json!({"note": "Kurz."})).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(review(1).await["aspects"], json!({}));
        assert_eq!(
            put(uri, json!({"note": " "})).await.0,
            StatusCode::NO_CONTENT
        );
        let rows: i64 = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT COUNT(*) FROM title_review WHERE title_id = 1",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(rows, 0);
    }
}
