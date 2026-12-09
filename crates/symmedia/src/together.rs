//! Watching together across multiple profiles of the same account on one device (issue #77).
//!
//! Progress and view events remain per profile; `together_view` and `together_member` record who
//! watched together. Effective rights stay `account ∩ profile ∩ server rules` (ADR 0011):
//! 1. Only profiles belonging to the caller's account may participate (otherwise `forbidden`).
//! 2. A child profile may only record for itself; an adult profile may include a child profile,
//!    whose `max_age` then restricts the shared view via `tonight::combined_age`.

use std::collections::HashSet;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::PermissionSet;

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::library::library_scope;
use crate::playback::PlayableFile;
use crate::profiles::Profile;
use crate::server::AppState;
use crate::store::{Store, StoreError};

const MAX_PROFILES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TogetherMember {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TogetherView {
    pub id: i64,
    pub file_id: i64,
    pub title_id: i64,
    pub episode_id: Option<i64>,
    pub host_profile_id: Option<i64>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub source: String,
    pub profiles: Vec<TogetherMember>,
}

/// Validates requested profiles for a shared view or shared progress write (ADR 0011, issue #77).
///
/// Always includes the caller's active profile. Rejects foreign-account profiles and attempts by a
/// child profile to write for any other profile with `403 forbidden`. Returns the deduplicated
/// profile list and the combined `PermissionSet` carrying the strictest `max_age`.
pub fn resolve_together_profiles(
    store: &Store,
    caller: &Caller,
    requested_ids: &[i64],
) -> Result<(Vec<Profile>, PermissionSet), ApiError> {
    if requested_ids.len() > MAX_PROFILES {
        return Err(ApiError::invalid("too many profiles"));
    }
    let active_id = caller
        .profile
        .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))?;
    let account_profiles = store
        .list_profiles(caller.account.id)
        .map_err(ApiError::internal)?;
    let active = account_profiles
        .iter()
        .find(|p| p.id == active_id)
        .cloned()
        .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))?;

    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    seen.insert(active.id);
    selected.push(active.clone());

    for &pid in requested_ids {
        let Some(profile) = account_profiles.iter().find(|p| p.id == pid) else {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "profile does not belong to this account",
            ));
        };
        if active.is_child && profile.id != active.id {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "a child profile cannot add other profiles",
            ));
        }
        if seen.insert(profile.id) {
            selected.push(profile.clone());
        }
    }

    let mut combined = caller.effective.clone();
    combined.max_age = crate::tonight::combined_age(caller.effective.max_age, &selected);
    Ok((selected, combined))
}

/// Verifies that `file_id` exists in the caller's libraries and passes the combined age limit.
///
/// Missing or out-of-library files answer `404 not_found`; files above the strictest watching
/// profile's age limit answer `403 forbidden` with a clear reason.
pub fn check_playable_with_age(
    store: &Store,
    file_id: i64,
    base_rights: &PermissionSet,
    combined_rights: &PermissionSet,
) -> Result<(PlayableFile, i64, Option<i64>), ApiError> {
    let meta = store
        .file_title_meta(file_id, base_rights)
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let file = store
        .playable_file(file_id, combined_rights)
        .map_err(ApiError::internal)?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "this title is above the age limit of one of the watching profiles",
            )
        })?;
    Ok((file, meta.0, meta.1))
}

impl Store {
    /// Title and episode ids of a playable video file inside `rights.libraries` (without age check).
    pub(crate) fn file_title_meta(
        &self,
        file_id: i64,
        rights: &PermissionSet,
    ) -> Result<Option<(i64, Option<i64>)>, StoreError> {
        let sql = format!(
            "SELECT f.title_id, f.episode_id
             FROM media_file f JOIN library l ON l.id = f.library_id
             WHERE f.id = ?1 AND f.title_id IS NOT NULL AND f.probe_error IS NULL AND l.kind IN ('movie', 'series'){}",
            library_scope(&rights.libraries, "f.library_id"),
        );
        Ok(self
            .conn()
            .query_row(&sql, [file_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_together_view(
        &self,
        account_id: i64,
        file_id: i64,
        title_id: i64,
        episode_id: Option<i64>,
        host_profile_id: i64,
        profiles: &[Profile],
        source: &str,
    ) -> Result<TogetherView, StoreError> {
        let now = auth::now();
        let tx = self.conn().unchecked_transaction()?;
        tx.execute(
            "UPDATE together_view SET ended_at = ?3
             WHERE account_id = ?1 AND host_profile_id = ?2 AND ended_at IS NULL",
            params![account_id, host_profile_id, now],
        )?;
        tx.execute(
            "INSERT INTO together_view (account_id, file_id, title_id, episode_id, host_profile_id, started_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                account_id,
                file_id,
                title_id,
                episode_id,
                host_profile_id,
                now,
                source
            ],
        )?;
        let id = tx.last_insert_rowid();
        for profile in profiles {
            tx.execute(
                "INSERT OR IGNORE INTO together_member (view_id, profile_id) VALUES (?1, ?2)",
                params![id, profile.id],
            )?;
        }
        tx.commit()?;
        Ok(TogetherView {
            id,
            file_id,
            title_id,
            episode_id,
            host_profile_id: Some(host_profile_id),
            started_at: now,
            ended_at: None,
            source: source.to_owned(),
            profiles: profiles
                .iter()
                .map(|p| TogetherMember {
                    id: p.id,
                    name: p.name.clone(),
                })
                .collect(),
        })
    }

    pub fn end_together_view(
        &self,
        account_id: i64,
        view_id: i64,
        child_profile_id: Option<i64>,
    ) -> Result<Result<bool, ApiError>, StoreError> {
        let host: Option<Option<i64>> = self
            .conn()
            .query_row(
                "SELECT host_profile_id FROM together_view
                 WHERE id = ?1 AND account_id = ?2 AND ended_at IS NULL",
                params![view_id, account_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(host_profile_id) = host else {
            return Ok(Ok(false));
        };
        if let Some(child_id) = child_profile_id
            && host_profile_id != Some(child_id)
        {
            return Ok(Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "a child profile cannot end another profile's together view",
            )));
        }
        Ok(Ok(self.conn().execute(
            "UPDATE together_view SET ended_at = ?3
             WHERE id = ?1 AND account_id = ?2 AND ended_at IS NULL",
            params![view_id, account_id, auth::now()],
        )? == 1))
    }

    pub fn current_together_view(
        &self,
        account_id: i64,
        profile_id: Option<i64>,
        is_child: bool,
        rights: &PermissionSet,
    ) -> Result<Option<TogetherView>, StoreError> {
        let child_filter = if is_child {
            " AND EXISTS (SELECT 1 FROM together_member tm WHERE tm.view_id = tv.id AND tm.profile_id = ?2)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT tv.id, tv.file_id, tv.title_id, tv.episode_id, tv.host_profile_id,
                    tv.started_at, tv.ended_at, tv.source
             FROM together_view tv
             JOIN media_file f ON f.id = tv.file_id
             WHERE tv.account_id = ?1 AND tv.ended_at IS NULL{}{}{}
             ORDER BY tv.started_at DESC, tv.id DESC LIMIT 1",
            library_scope(&rights.libraries, "f.library_id"),
            crate::ratings::age_scope(rights.max_age, "tv.title_id"),
            child_filter,
        );
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<_> {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, String>(7)?,
            ))
        };
        let row = if is_child {
            let Some(pid) = profile_id else {
                return Ok(None);
            };
            self.conn()
                .query_row(&sql, params![account_id, pid], map_row)
                .optional()?
        } else {
            self.conn()
                .query_row(&sql, [account_id], map_row)
                .optional()?
        };
        let Some((
            id,
            file_id,
            title_id,
            episode_id,
            host_profile_id,
            started_at,
            ended_at,
            source,
        )) = row
        else {
            return Ok(None);
        };
        let mut stmt = self.conn().prepare(
            "SELECT p.id, p.name
             FROM together_member m JOIN profile p ON p.id = m.profile_id
             WHERE m.view_id = ?1 ORDER BY p.id",
        )?;
        let profiles = stmt
            .query_map([id], |r| {
                Ok(TogetherMember {
                    id: r.get(0)?,
                    name: r.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(TogetherView {
            id,
            file_id,
            title_id,
            episode_id,
            host_profile_id,
            started_at,
            ended_at,
            source,
            profiles,
        }))
    }
}

#[derive(Deserialize)]
pub(crate) struct StartTogether {
    file_id: i64,
    #[serde(default)]
    profile_ids: Vec<i64>,
    source: Option<String>,
}

pub(crate) async fn start_together(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<StartTogether>,
) -> Result<Response, ApiError> {
    let source = match body.source.as_deref() {
        None | Some("device") => "device",
        Some("together") => "together",
        Some(_) => return Err(ApiError::invalid("source must be 'device' or 'together'")),
    };
    let view = state.with_store(|s| -> Result<TogetherView, ApiError> {
        let (profiles, combined) = resolve_together_profiles(s, &caller, &body.profile_ids)?;
        let (_, title_id, episode_id) =
            check_playable_with_age(s, body.file_id, &caller.effective, &combined)?;
        let host_profile_id = profiles[0].id;
        s.create_together_view(
            caller.account.id,
            body.file_id,
            title_id,
            episode_id,
            host_profile_id,
            &profiles,
            source,
        )
        .map_err(ApiError::internal)
    })??;
    Ok((StatusCode::CREATED, api::ok(json!({ "view": view }))).into_response())
}

pub(crate) async fn end_together(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    let ended = state.with_store(|s| -> Result<bool, ApiError> {
        let child_id = match caller.profile {
            Some(pid) => match s
                .profile(caller.account.id, pid)
                .map_err(ApiError::internal)?
            {
                Some((p, _)) if p.is_child => Some(pid),
                _ => None,
            },
            None => None,
        };
        s.end_together_view(caller.account.id, id, child_id)
            .map_err(ApiError::internal)?
    })??;
    if ended {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

pub(crate) async fn current_together(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let view = state.with_store(|s| -> Result<Option<TogetherView>, ApiError> {
        let is_child = match caller.profile {
            Some(pid) => s
                .profile(caller.account.id, pid)
                .map_err(ApiError::internal)?
                .is_some_and(|(p, _)| p.is_child),
            None => false,
        };
        s.current_together_view(
            caller.account.id,
            caller.profile,
            is_child,
            &caller.effective,
        )
        .map_err(ApiError::internal)
    })??;
    Ok(api::ok(json!({ "view": view })))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;
    use symmedia_domain::permissions::Template;

    use crate::accounts::AccountKind;
    use crate::auth;
    use crate::server::testing::{request, send, state};

    fn seed_film(
        store: &crate::store::Store,
        lib_id: i64,
        title_id: i64,
        file_id: i64,
        name: &str,
        rel_path: &str,
        min_age: Option<u8>,
    ) {
        store
            .conn()
            .execute(
                "INSERT INTO title (id, kind, name, year, created_at, updated_at)
                 VALUES (?1, 'movie', ?2, 2020, 100, 100)",
                rusqlite::params![title_id, name],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state, container, duration, streams)
                 VALUES (?1, ?2, ?3, 1000, 100, 100, ?4, 'matched', 'mp4', 120.0, '[]')",
                rusqlite::params![file_id, lib_id, rel_path, title_id],
            )
            .unwrap();
        if let Some(age) = min_age {
            store
                .conn()
                .execute(
                    "INSERT INTO title_rating (title_id, system, country, value, min_age, updated_at)
                     VALUES (?1, 'FSK', 'DE', ?2, ?3, 100)",
                    rusqlite::params![title_id, format!("FSK {age}"), age],
                )
                .unwrap();
        }
    }

    #[tokio::test]
    async fn progress_writes_both_profiles_and_rejects_child_or_foreign_account() {
        let (_dir, st) = state();
        let app = crate::server::router(st.clone());

        let (
            owner_token,
            daniel_profile,
            wife_profile,
            child_profile,
            guest_profile,
            film_fsk0,
            film_fsk16,
        ) = st
            .with_store(|s| {
                let owner_set = Template::Owner.permission_set();
                let owner_id = s
                    .create_account("Daniel", AccountKind::Owner, "unused", &owner_set)
                    .unwrap();
                let guest_set = Template::WatchOnly.permission_set();
                let guest_id = s
                    .create_account("Friend", AccountKind::Guest, "unused", &guest_set)
                    .unwrap();
                let daniel_p = s.list_profiles(owner_id).unwrap()[0].id;
                let wife_p = s
                    .create_profile(owner_id, "Partner", false, None, None)
                    .unwrap()
                    .unwrap();
                let child_p = s
                    .create_profile(owner_id, "Kids", true, Some(6), None)
                    .unwrap()
                    .unwrap();
                let guest_p = s.list_profiles(guest_id).unwrap()[0].id;
                let owner_tok = auth::new_token().unwrap();
                s.create_session(owner_id, &owner_tok).unwrap();
                s.conn()
                    .execute(
                        "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '/tmp/films', 100)",
                        [],
                    )
                    .unwrap();
                seed_film(s, 1, 1, 10, "Family Movie", "fam.mp4", Some(0));
                seed_film(s, 1, 2, 11, "Adult Movie", "adult.mp4", Some(16));
                (owner_tok, daniel_p, wife_p, child_p, guest_p, 10i64, 11i64)
            })
            .unwrap();

        // Start a together view for two adult profiles on an adult film -> 201
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/together",
                Some(&owner_token),
                json!({ "file_id": film_fsk16, "profile_ids": [daniel_profile, wife_profile] }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let view_id = body["view"]["id"].as_i64().unwrap();
        assert_eq!(body["view"]["profiles"].as_array().unwrap().len(), 2);

        // GET /api/v1/together/current returns the open view
        let (status, cur) = send(
            &app,
            request(
                "GET",
                "/api/v1/together/current",
                Some(&owner_token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cur["view"]["id"].as_i64(), Some(view_id));

        // PUT /api/v1/progress with both profiles records progress & watched history for both!
        let (status, body) = send(
            &app,
            request(
                "PUT",
                "/api/v1/progress",
                Some(&owner_token),
                json!({
                    "file_id": film_fsk16,
                    "position": 115.0,
                    "duration": 120.0,
                    "profile_ids": [daniel_profile, wife_profile]
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

        st.with_store(|s| {
            let p1 = s.progress_for_files(daniel_profile, &[film_fsk16]).unwrap();
            let p2 = s.progress_for_files(wife_profile, &[film_fsk16]).unwrap();
            assert_eq!(p1.len(), 1);
            assert_eq!(p2.len(), 1);
            assert!(p1[0].watched);
            assert!(p2[0].watched);
            assert_eq!(p1[0].position, 115.0);
            assert_eq!(p2[0].position, 115.0);
            let h1 = s
                .history(daniel_profile, &Template::Owner.permission_set(), 20)
                .unwrap();
            let h2 = s
                .history(wife_profile, &Template::Owner.permission_set(), 20)
                .unwrap();
            assert_eq!(h1.len(), 1);
            assert_eq!(h2.len(), 1);
        })
        .unwrap();

        // Adult + child on FSK 16 film -> 403 forbidden (age limit of child applies!)
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/together",
                Some(&owner_token),
                json!({ "file_id": film_fsk16, "profile_ids": [daniel_profile, child_profile] }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        // Foreign account profile -> 403 forbidden
        let (status, body) = send(
            &app,
            request(
                "PUT",
                "/api/v1/progress",
                Some(&owner_token),
                json!({
                    "file_id": film_fsk0,
                    "position": 30.0,
                    "duration": 120.0,
                    "profile_ids": [daniel_profile, guest_profile]
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        // End together view -> 204, then current is null
        let (status, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/together/{view_id}"),
                Some(&owner_token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, cur) = send(
            &app,
            request(
                "GET",
                "/api/v1/together/current",
                Some(&owner_token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(cur["view"].is_null());

        // Switch owner session to child profile: child CANNOT write into adult profile!
        let (status, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{child_profile}/switch"),
                Some(&owner_token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, body) = send(
            &app,
            request(
                "PUT",
                "/api/v1/progress",
                Some(&owner_token),
                json!({
                    "file_id": film_fsk0,
                    "position": 40.0,
                    "duration": 120.0,
                    "profile_ids": [child_profile, daniel_profile]
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        // Child writing only itself on FSK 0 succeeds!
        let (status, body) = send(
            &app,
            request(
                "PUT",
                "/api/v1/progress",
                Some(&owner_token),
                json!({
                    "file_id": film_fsk0,
                    "position": 40.0,
                    "duration": 120.0,
                    "profile_ids": [child_profile]
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

        // Adult starts an FSK-16 together view -> child profile must NOT see or end it (ADR 0011).
        let adult_tok = st
            .with_store(|s| {
                let owner_id: i64 = s
                    .conn()
                    .query_row(
                        "SELECT account_id FROM profile WHERE id = ?1",
                        [daniel_profile],
                        |r| r.get(0),
                    )
                    .unwrap();
                let tok = auth::new_token().unwrap();
                s.create_session(owner_id, &tok).unwrap();
                tok
            })
            .unwrap();
        let (status, adult_view) = send(
            &app,
            request(
                "POST",
                "/api/v1/together",
                Some(&adult_tok),
                json!({ "file_id": film_fsk16, "profile_ids": [daniel_profile, wife_profile] }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{adult_view}");
        let adult_view_id = adult_view["view"]["id"].as_i64().unwrap();

        let (status, child_cur) = send(
            &app,
            request(
                "GET",
                "/api/v1/together/current",
                Some(&owner_token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            child_cur["view"].is_null(),
            "child must not see adult FSK-18 together view"
        );

        let (status, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/together/{adult_view_id}"),
                Some(&owner_token),
                json!({}),
            ),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "child must not end adult together view"
        );
    }
}
