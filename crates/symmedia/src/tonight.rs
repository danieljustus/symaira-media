//! "Was gucken wir heute?" (M4 phase 3, R17): a deterministic list of candidates for a choice
//! of profiles of one account. Only titles from the caller's libraries that every chosen profile
//! may see and none of them has seen; nothing is invented. Every candidate names its reasons.

use axum::extract::{Query, State};
use axum::{Extension, Json};
use rusqlite::params_from_iter;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::PermissionSet;

use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::auth;
use crate::library::library_scope;
use crate::profiles::Profile;
use crate::ratings::age_scope;
use crate::server::AppState;
use crate::store::{Store, StoreError};

const LIMIT: i64 = 20;
const MAX_PROFILES: usize = 10;
/// Titles added in the last 30 days count as new.
const NEW_SECS: i64 = 30 * 24 * 3600;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reason {
    /// `watchlist`, `stars`, `new`, `unseen`, `history` or `popular`.
    pub code: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Candidate {
    pub title_id: i64,
    pub name: String,
    pub kind: String,
    pub year: Option<i64>,
    pub reasons: Vec<Reason>,
    /// Cover art like on the title list, for the TV's poster shelf.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<String>,
}

/// The strictest age limit of the chosen profiles and the caller's own limit.
pub fn combined_age(caller_limit: Option<u8>, profiles: &[Profile]) -> Option<u8> {
    caller_limit
        .into_iter()
        .chain(profiles.iter().filter_map(|p| p.max_age))
        .min()
}

impl Store {
    pub fn tonight(
        &self,
        rights: &PermissionSet,
        profiles: &[Profile],
        kind: Option<&str>,
    ) -> Result<Vec<Candidate>, StoreError> {
        let ids: Vec<String> = profiles.iter().map(|p| p.id.to_string()).collect();
        let list = ids.join(", ");
        // "Was gucken wir heute?" is about watching: books never count (Stufe 2).
        let kind_filter = kind
            .map(|k| format!(" AND t.kind = '{k}'"))
            .unwrap_or_else(|| " AND t.kind IN ('movie', 'series')".to_owned());
        let sql = format!(
            "SELECT t.id, t.name, t.kind, t.year, t.created_at,
                    (SELECT GROUP_CONCAT(w.profile_id) FROM watchlist w WHERE w.title_id = t.id AND w.profile_id IN ({list})),
                    (SELECT AVG(s.stars) FROM title_stars s WHERE s.title_id = t.id AND s.profile_id IN ({list})),
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster'),
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'backdrop')
             FROM title t
             WHERE EXISTS (SELECT 1 FROM media_file f WHERE f.title_id = t.id{libraries})
               AND NOT EXISTS (SELECT 1 FROM view_event v WHERE v.title_id = t.id
                                 AND v.profile_id IN ({list}) AND v.match_state = 'matched')
               AND NOT EXISTS (SELECT 1 FROM progress p JOIN media_file f ON f.id = p.file_id
                                 WHERE f.title_id = t.id AND p.profile_id IN ({list}) AND p.watched = 1){kind_filter}{age}
             ORDER BY (SELECT COUNT(*) FROM watchlist w WHERE w.title_id = t.id AND w.profile_id IN ({list})) DESC,
                      (SELECT AVG(s.stars) FROM title_stars s WHERE s.title_id = t.id AND s.profile_id IN ({list})) DESC NULLS LAST,
                      t.created_at DESC, t.name COLLATE NOCASE, t.id
             LIMIT {LIMIT}",
            libraries = library_scope(&rights.libraries, "f.library_id"),
            age = age_scope(combined_age(rights.max_age, profiles), "t.id"),
        );
        let now = auth::now();
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(std::iter::empty::<i64>()), |row| {
            let listed: Option<String> = row.get(5)?;
            let stars: Option<f64> = row.get(6)?;
            let created: i64 = row.get(4)?;
            let mut reasons = Vec::new();
            if let Some(listed) = listed {
                let names = listed
                    .split(',')
                    .filter_map(|id| id.parse::<i64>().ok())
                    .filter_map(|id| profiles.iter().find(|p| p.id == id))
                    .map(|p| p.name.clone())
                    .collect();
                reasons.push(Reason {
                    code: "watchlist",
                    profiles: names,
                    value: None,
                    genre: None,
                });
            }
            if let Some(stars) = stars {
                reasons.push(Reason {
                    code: "stars",
                    profiles: Vec::new(),
                    value: Some(stars),
                    genre: None,
                });
            }
            if now - created <= NEW_SECS {
                reasons.push(Reason {
                    code: "new",
                    profiles: Vec::new(),
                    value: None,
                    genre: None,
                });
            }
            if reasons.is_empty() {
                reasons.push(Reason {
                    code: "unseen",
                    profiles: Vec::new(),
                    value: None,
                    genre: None,
                });
            }
            let title_id: i64 = row.get(0)?;
            Ok(Candidate {
                title_id,
                name: row.get(1)?,
                kind: row.get(2)?,
                year: row.get(3)?,
                reasons,
                poster: crate::artwork::art_url(
                    title_id,
                    crate::artwork::ArtKind::Poster,
                    row.get(7)?,
                ),
                backdrop: crate::artwork::art_url(
                    title_id,
                    crate::artwork::ArtKind::Backdrop,
                    row.get(8)?,
                ),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Chosen profiles of the caller's account: a comma list of ids, by default the active one.
pub fn chosen_profiles(
    store: &Store,
    caller: &Caller,
    raw: Option<&str>,
) -> Result<Vec<Profile>, ApiError> {
    let own = store
        .list_profiles(caller.account.id)
        .map_err(ApiError::internal)?;
    let wanted: Vec<i64> = match raw.map(str::trim).filter(|r| !r.is_empty()) {
        Some(raw) => raw
            .split(',')
            .map(|id| id.trim().parse::<i64>())
            .collect::<Result<_, _>>()
            .map_err(|_| ApiError::invalid("profiles must be a comma list of profile ids"))?,
        None => vec![
            caller
                .profile
                .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))?,
        ],
    };
    if wanted.is_empty() || wanted.len() > MAX_PROFILES {
        return Err(ApiError::invalid("choose 1 to 10 profiles"));
    }
    let mut chosen = Vec::new();
    for id in wanted {
        let profile = own
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(ApiError::not_found)?;
        if !chosen.iter().any(|p: &Profile| p.id == id) {
            chosen.push(profile.clone());
        }
    }
    Ok(chosen)
}

pub fn parse_kind(raw: Option<&str>) -> Result<Option<&'static str>, ApiError> {
    match raw {
        None | Some("") => Ok(None),
        Some("movie") => Ok(Some("movie")),
        Some("series") => Ok(Some("series")),
        Some(_) => Err(ApiError::invalid("kind must be movie or series")),
    }
}

#[derive(Deserialize)]
pub(crate) struct TonightQuery {
    profiles: Option<String>,
    kind: Option<String>,
}

pub(crate) async fn get_tonight(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<TonightQuery>,
) -> Result<Json<Value>, ApiError> {
    let kind = parse_kind(query.kind.as_deref())?;
    let (profiles, candidates) = state.with_store(|s| -> Result<_, ApiError> {
        let profiles = chosen_profiles(s, &caller, query.profiles.as_deref())?;
        let candidates = s
            .tonight(&caller.effective, &profiles, kind)
            .map_err(ApiError::internal)?;
        Ok((profiles, candidates))
    })??;
    let ids: Vec<i64> = profiles.iter().map(|p| p.id).collect();
    Ok(api::ok(json!({
        "profiles": ids,
        "max_age": combined_age(caller.effective.max_age, &profiles),
        "candidates": candidates,
    })))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::server::testing::*;
    use crate::server::{AppState, router};

    async fn call(app: &Router, uri: &str, token: &str) -> (StatusCode, Value) {
        send(app, request("GET", uri, Some(token), json!(null))).await
    }

    async fn put(app: &Router, uri: &str, token: &str, body: Value) -> StatusCode {
        send(app, request("PUT", uri, Some(token), body)).await.0
    }

    /// Library: Urmel (FSK 0), Memento (FSK 16), Alt (FSK 0, added long ago), Serie (FSK 0);
    /// outside the library: Draußen (FSK 0).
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
        state
            .with_store(|s| {
                s.conn().execute_batch(&format!(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '{}', 0);
                     INSERT INTO title (id, kind, name, year, created_at, updated_at) VALUES
                       (1, 'movie', 'Urmel', 1996, {now}, 0), (2, 'movie', 'Memento', 2000, {now}, 0),
                       (3, 'movie', 'Alt', 1950, 0, 0), (4, 'series', 'Serie', 2020, {now}, 0),
                       (5, 'movie', 'Draußen', 2001, {now}, 0);
                     INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state) VALUES
                       (1, 1, 'u.mkv', 1, 0, 0, 1, 'matched'), (2, 1, 'm.mkv', 1, 0, 0, 2, 'matched'),
                       (3, 1, 'a.mkv', 1, 0, 0, 3, 'matched'), (4, 1, 's.mkv', 1, 0, 0, 4, 'matched');",
                    media.path().display()
                ))?;
                let rating = |age: u8| crate::ratings::Rating {
                    system: "fsk".into(),
                    country: Some("DE".into()),
                    value: Some("x".into()),
                    label: None,
                    min_age: age,
                };
                for (title, age) in [(1, 0), (2, 16), (3, 0), (4, 0), (5, 0)] {
                    s.replace_ratings(title, &[rating(age)])?;
                }
                Ok::<_, crate::store::StoreError>(())
            })
            .unwrap()
            .unwrap();
        (dir, media, state, app, owner)
    }

    fn names(body: &Value) -> Vec<String> {
        body["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn candidates_come_from_the_library_skip_seen_and_respect_the_youngest_profile() {
        let (_d, _m, state, app, owner) = fixture().await;
        let (_, me) = call(&app, "/api/v1/me", &owner).await;
        let daniel = me["profile_id"].as_i64().unwrap();
        let (_, kid) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&owner),
                json!({"name": "Ada", "is_child": true, "max_age": 6}),
            ),
        )
        .await;
        let ada = kid["id"].as_i64().unwrap();

        // Daniel alone: everything in the library, nothing from outside; new before old.
        let (status, body) = call(&app, "/api/v1/tonight", &owner).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(names(&body), vec!["Memento", "Serie", "Urmel", "Alt"]);
        assert_eq!(body["candidates"][3]["reasons"][0]["code"], "unseen");

        // Watchlist first with the profile named, stars next; Daniel has seen Memento.
        assert_eq!(
            put(&app, "/api/v1/watchlist/1", &owner, json!(null)).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            put(&app, "/api/v1/titles/3/stars", &owner, json!({"stars": 5})).await,
            StatusCode::NO_CONTENT
        );
        state
            .with_store(|s| s.save_progress(daniel, 2, 99.0, Some(100.0)))
            .unwrap()
            .unwrap();
        let (_, body) = call(&app, "/api/v1/tonight", &owner).await;
        assert_eq!(names(&body), vec!["Urmel", "Alt", "Serie"], "{body}");
        assert_eq!(
            body["candidates"][0]["reasons"][0],
            json!({"code": "watchlist", "profiles": ["Daniel"]})
        );
        assert_eq!(body["candidates"][1]["reasons"][0]["value"], 5.0);

        // Together with Ada (up to 6) and only films; Ada has seen Urmel.
        state
            .with_store(|s| s.record_local_view(ada, 1))
            .unwrap()
            .unwrap();
        let (_, body) = call(
            &app,
            &format!("/api/v1/tonight?profiles={daniel},{ada}&kind=movie"),
            &owner,
        )
        .await;
        assert_eq!(names(&body), vec!["Alt"], "{body}");
        assert_eq!(body["max_age"], 6);

        for (uri, expected) in [
            ("/api/v1/tonight?profiles=abc", StatusCode::BAD_REQUEST),
            ("/api/v1/tonight?profiles=999", StatusCode::NOT_FOUND),
            ("/api/v1/tonight?kind=music", StatusCode::BAD_REQUEST),
        ] {
            assert_eq!(call(&app, uri, &owner).await.0, expected, "{uri}");
        }
    }

    #[tokio::test]
    async fn profiles_of_another_account_are_not_choosable_and_the_page_renders() {
        let (_d, _m, state, app, owner) = fixture().await;
        let set = symmedia_domain::permissions::Template::WatchOnly.permission_set();
        let guest_profile = state
            .with_store(|s| -> Result<i64, crate::store::StoreError> {
                let guest =
                    s.create_account("Gast", crate::accounts::AccountKind::Guest, "x", &set)?;
                // A new account comes with a profile of its name.
                Ok(s.list_profiles(guest)?[0].id)
            })
            .unwrap()
            .unwrap();
        let (status, _) = call(
            &app,
            &format!("/api/v1/tonight?profiles={guest_profile}"),
            &owner,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, html) = page(&app, "/tonight", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains("Urmel") && !html.contains("Draußen"),
            "{html}"
        );
    }
}
