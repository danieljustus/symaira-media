//! Guest watch visits (`foreign_view`, issue #79): tracks titles watched as a guest in another
//! household's watch session on this server, respects `history_visible_to_admin` (R55), and lets
//! the guest explicitly resume the position in their own library with version verification (file
//! size + duration) without ever copying files across servers (R35).

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symmedia_domain::permissions::{Permission, PermissionSet};

use crate::accounts::Caller;
use crate::api::{self, ApiError};
use crate::library::library_scope;
use crate::ratings::age_scope;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Tolerance in seconds when verifying whether two copies of a film/episode are the same cut.
const DURATION_TOLERANCE_SECS: f64 = 5.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ForeignView {
    pub id: i64,
    pub profile_id: i64,
    pub title_id: i64,
    pub name: String,
    pub kind: String,
    pub year: Option<i64>,
    pub episode_id: Option<i64>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub file_id: Option<i64>,
    pub file_size: Option<i64>,
    pub host_server_id: String,
    pub host_label: String,
    pub position: f64,
    pub duration: Option<f64>,
    pub watched_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    pub in_library: bool,
    pub version_mismatch: bool,
}

#[derive(Clone, Debug)]
struct LocalCandidate {
    file_id: i64,
    size: i64,
    duration: f64,
}

#[derive(Clone, Debug)]
struct ForeignViewRow {
    title_id: i64,
    episode_id: Option<i64>,
    episode_key: i64,
    file_size: Option<i64>,
    position: f64,
    duration: Option<f64>,
    host_label: String,
}

impl Store {
    /// Upserts one guest visit grouped by `(profile_id, title_id, episode_id, host_server_id,
    /// host_label)` so repeated visits keep one entry with the latest position and date (Q2).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_foreign_view(
        &self,
        profile_id: i64,
        title_id: i64,
        episode_id: Option<i64>,
        file_id: Option<i64>,
        file_size: Option<i64>,
        host_server_id: &str,
        host_label: &str,
        position: f64,
        duration: Option<f64>,
        watched_at: i64,
    ) -> Result<i64, StoreError> {
        let episode_key = episode_id.unwrap_or(0);
        self.conn().execute(
            "INSERT INTO foreign_view (profile_id, title_id, episode_id, episode_key, file_id,
                file_size, host_server_id, host_label, position, duration, watched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (profile_id, title_id, episode_key, host_server_id, host_label)
             DO UPDATE SET
                file_id = COALESCE(excluded.file_id, file_id),
                file_size = COALESCE(excluded.file_size, file_size),
                position = excluded.position,
                duration = COALESCE(excluded.duration, duration),
                watched_at = excluded.watched_at",
            params![
                profile_id,
                title_id,
                episode_id,
                episode_key,
                file_id,
                file_size,
                host_server_id,
                host_label,
                position,
                duration,
                watched_at
            ],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    pub fn foreign_views(
        &self,
        profile_id: i64,
        rights: &PermissionSet,
    ) -> Result<Vec<ForeignView>, StoreError> {
        let sql = format!(
            "SELECT fv.id, fv.profile_id, fv.title_id, t.name, t.kind, t.year,
                    fv.episode_id, fv.episode_key, e.season, e.number, fv.file_id, fv.file_size,
                    fv.host_server_id, fv.host_label, fv.position, fv.duration, fv.watched_at,
                    (SELECT version FROM artwork a WHERE a.title_id = t.id AND a.kind = 'poster')
             FROM foreign_view fv
             JOIN title t ON t.id = fv.title_id
             LEFT JOIN episode e ON e.id = fv.episode_id
             WHERE fv.profile_id = ?1{}
             ORDER BY fv.watched_at DESC, fv.id DESC",
            age_scope(rights.max_age, "t.id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map([profile_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, Option<u32>>(8)?,
                r.get::<_, Option<u32>>(9)?,
                r.get::<_, Option<i64>>(10)?,
                r.get::<_, Option<i64>>(11)?,
                r.get::<_, String>(12)?,
                r.get::<_, String>(13)?,
                r.get::<_, f64>(14)?,
                r.get::<_, Option<f64>>(15)?,
                r.get::<_, i64>(16)?,
                r.get::<_, Option<String>>(17)?,
            ))
        })?;
        let raw_list = rows.collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(raw_list.len());
        for (
            id,
            pid,
            title_id,
            name,
            kind,
            year,
            episode_id,
            episode_key,
            season,
            episode,
            file_id,
            file_size,
            host_server_id,
            host_label,
            position,
            duration,
            watched_at,
            poster_ver,
        ) in raw_list
        {
            let local = self.local_match_candidates(title_id, episode_id, episode_key, rights)?;
            let in_library = !local.is_empty();
            let version_mismatch =
                in_library && pick_matching_file(&local, file_size, duration).is_none();
            out.push(ForeignView {
                id,
                profile_id: pid,
                title_id,
                name,
                kind,
                year,
                episode_id,
                season,
                episode,
                file_id,
                file_size,
                host_server_id,
                host_label,
                position,
                duration,
                watched_at,
                poster: crate::artwork::art_url(
                    title_id,
                    crate::artwork::ArtKind::Poster,
                    poster_ver,
                ),
                in_library,
                version_mismatch,
            });
        }
        Ok(out)
    }

    fn foreign_view_by_id(
        &self,
        id: i64,
        profile_id: i64,
        rights: &PermissionSet,
    ) -> Result<Option<ForeignViewRow>, StoreError> {
        let sql = format!(
            "SELECT fv.title_id, fv.episode_id, fv.episode_key, fv.file_size,
                    fv.position, fv.duration, fv.host_label
             FROM foreign_view fv
             WHERE fv.id = ?1 AND fv.profile_id = ?2{}",
            age_scope(rights.max_age, "fv.title_id"),
        );
        Ok(self
            .conn()
            .query_row(&sql, params![id, profile_id], |r| {
                Ok(ForeignViewRow {
                    title_id: r.get(0)?,
                    episode_id: r.get(1)?,
                    episode_key: r.get(2)?,
                    file_size: r.get(3)?,
                    position: r.get(4)?,
                    duration: r.get(5)?,
                    host_label: r.get(6)?,
                })
            })
            .optional()?)
    }

    fn local_match_candidates(
        &self,
        title_id: i64,
        episode_id: Option<i64>,
        episode_key: i64,
        rights: &PermissionSet,
    ) -> Result<Vec<LocalCandidate>, StoreError> {
        // If an episode row was deleted (episode_id became NULL while episode_key != 0),
        // never match a different episode of the same series.
        if episode_key != 0 && episode_id.is_none() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT f.id, f.size, COALESCE(f.duration, 0.0)
             FROM media_file f JOIN library l ON l.id = f.library_id
             WHERE f.title_id = ?1
               AND (?2 IS NULL OR f.episode_id = ?2)
               AND f.probe_error IS NULL AND l.kind IN ('movie', 'series'){}{}",
            library_scope(&rights.libraries, "f.library_id"),
            age_scope(rights.max_age, "f.title_id")
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(params![title_id, episode_id], |r| {
            Ok(LocalCandidate {
                file_id: r.get(0)?,
                size: r.get(1)?,
                duration: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Whether `account_id` has opted into admin history visibility (`history_visible_to_admin`).
    pub(crate) fn account_history_visible_to_admin(
        &self,
        account_id: i64,
    ) -> Result<Option<bool>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT history_visible_to_admin FROM account WHERE id = ?1",
                [account_id],
                |r| Ok(r.get::<_, i64>(0)? != 0),
            )
            .optional()?)
    }
}

/// Picks the best local file matching the guest visit's cut (exact size or duration within 5 s).
/// Returns `None` when the local copy is a clearly different cut (both size and duration mismatch).
fn pick_matching_file(
    candidates: &[LocalCandidate],
    foreign_size: Option<i64>,
    foreign_duration: Option<f64>,
) -> Option<&LocalCandidate> {
    if candidates.is_empty() {
        return None;
    }
    if let Some(size) = foreign_size
        && let Some(exact) = candidates.iter().find(|c| c.size == size)
    {
        return Some(exact);
    }
    if let Some(dur) = foreign_duration
        && dur > 0.0
    {
        if let Some(near) = candidates
            .iter()
            .find(|c| c.duration > 0.0 && (c.duration - dur).abs() <= DURATION_TOLERANCE_SECS)
        {
            return Some(near);
        }
        // Only fall back to a copy whose duration is unknown (<= 0.0); never return a copy whose
        // known positive duration mismatches the foreign cut (issue #79).
        return candidates.iter().find(|c| c.duration <= 0.0);
    }
    candidates.first()
}

#[derive(Deserialize, Default)]
pub(crate) struct ForeignViewsQuery {
    #[serde(default)]
    account_id: Option<i64>,
}

pub(crate) async fn list_foreign_views(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ForeignViewsQuery>,
) -> Result<Json<Value>, ApiError> {
    let items = state.with_store(|s| -> Result<Vec<ForeignView>, ApiError> {
        // Optional admin inspection of another account's guest visits strictly requires web
        // session (D34), `users.manage`, AND target account's `history_visible_to_admin = true` (R55).
        if let Some(target_account_id) = query.account_id
            && target_account_id != caller.account.id
        {
            if caller.device.is_some() || !caller.effective.has(Permission::UsersManage) {
                return Err(ApiError::forbidden());
            }
            let Some(visible) = s
                .account_history_visible_to_admin(target_account_id)
                .map_err(ApiError::internal)?
            else {
                return Err(ApiError::not_found());
            };
            if !visible {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "this account has not shared its watch history with admins",
                ));
            }
            let profiles = s
                .list_profiles(target_account_id)
                .map_err(ApiError::internal)?;
            let mut all = Vec::new();
            for p in profiles {
                all.extend(
                    s.foreign_views(p.id, &caller.effective)
                        .map_err(ApiError::internal)?,
                );
            }
            all.sort_by(|a, b| {
                b.watched_at
                    .cmp(&a.watched_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            return Ok(all);
        }

        let Some(profile_id) = caller.profile else {
            return Ok(Vec::new());
        };
        s.foreign_views(profile_id, &caller.effective)
            .map_err(ApiError::internal)
    })??;
    Ok(api::ok(json!({ "items": items })))
}

pub(crate) async fn resume_foreign_view(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let profile_id = caller
        .profile
        .ok_or_else(|| ApiError::conflict("no_profile", "select a profile first"))?;

    let payload = state.with_store(|s| -> Result<Value, ApiError> {
        let Some(ForeignViewRow {
            title_id,
            episode_id,
            episode_key,
            file_size,
            position,
            duration,
            host_label,
        }) = s
            .foreign_view_by_id(id, profile_id, &caller.effective)
            .map_err(ApiError::internal)?
        else {
            return Err(ApiError::not_found());
        };
        let candidates = s
            .local_match_candidates(title_id, episode_id, episode_key, &caller.effective)
            .map_err(ApiError::internal)?;
        if candidates.is_empty() {
            let can_request = caller.effective.has(Permission::RequestMovie)
                || caller.effective.has(Permission::RequestSeries);
            return Ok(json!({
                "status": "not_in_library",
                "title_id": title_id,
                "position": position,
                "duration": duration,
                "host_label": host_label,
                "can_request": can_request,
            }));
        }
        let Some(matched) = pick_matching_file(&candidates, file_size, duration) else {
            return Ok(json!({
                "status": "version_mismatch",
                "title_id": title_id,
                "file_id": candidates[0].file_id,
                "position": position,
                "foreign_duration": duration,
                "local_duration": candidates[0].duration,
                "host_label": host_label,
            }));
        };
        let effective_duration = duration.or(Some(matched.duration));
        s.save_progress(profile_id, matched.file_id, position, effective_duration)
            .map_err(ApiError::internal)?;
        Ok(json!({
            "status": "resumed",
            "title_id": title_id,
            "file_id": matched.file_id,
            "position": position,
            "duration": effective_duration,
            "host_label": host_label,
        }))
    })??;
    Ok(api::ok(payload))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use axum::http::StatusCode;
    use serde_json::json;
    use symmedia_domain::permissions::{Libraries, Template};

    use crate::accounts::AccountKind;
    use crate::auth;
    use crate::devices;
    use crate::server::testing::{request, send, state};

    #[allow(clippy::too_many_arguments)]
    fn seed_movie(
        store: &crate::store::Store,
        lib_id: i64,
        title_id: i64,
        file_id: i64,
        name: &str,
        size: i64,
        duration: f64,
        age: u8,
    ) {
        store
            .conn()
            .execute(
                "INSERT INTO title (id, kind, name, year, created_at, updated_at)
                 VALUES (?1, 'movie', ?2, 2022, 100, 100)",
                rusqlite::params![title_id, name],
            )
            .unwrap();
        let streams = json!([
            { "index": 0, "kind": "video", "codec": "h264", "default": true, "width": 1920, "height": 1080 },
            { "index": 1, "kind": "audio", "codec": "aac", "language": "ger", "channels": 2, "default": true, "sample_rate": 48000 }
        ])
        .to_string();
        store
            .conn()
            .execute(
                "INSERT INTO media_file (id, library_id, rel_path, size, mtime, scanned_at, title_id, match_state, container, duration, streams)
                 VALUES (?1, ?2, ?3, ?4, 100, 100, ?5, 'matched', 'mp4', ?6, ?7)",
                rusqlite::params![file_id, lib_id, format!("m{file_id}.mp4"), size, title_id, duration, streams],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO title_rating (title_id, system, country, value, min_age, updated_at)
                 VALUES (?1, 'FSK', 'DE', ?2, ?3, 100)",
                rusqlite::params![title_id, format!("FSK {age}"), age],
            )
            .unwrap();
    }

    #[tokio::test]
    async fn guest_qr_join_privacy_foreign_history_and_resume_with_version_check() {
        let (_dir, st) = state();
        let app = crate::server::router(st.clone());

        let (owner_dev, guest_dev, kid_guest_dev, guest_id, guest_profile, owner_profile) = st
            .with_store(|s| {
                s.set_setting("server_name", "Familie Justus").unwrap();
                let owner_set = Template::Owner.permission_set();
                let owner_id = s
                    .create_account("Daniel", AccountKind::Owner, "unused", &owner_set)
                    .unwrap();
                let owner_p = s.list_profiles(owner_id).unwrap()[0].id;
                let od = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(owner_id, "Apple TV", "tvos", &od, auth::now())
                    .unwrap();

                let mut guest_set = Template::WatchAndRequest.permission_set();
                guest_set.libraries = Libraries::Only(BTreeSet::from([1]));
                let guest_id = s
                    .create_account("Alex", AccountKind::Guest, "unused", &guest_set)
                    .unwrap();
                let guest_p = s.list_profiles(guest_id).unwrap()[0].id;
                let gd = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(guest_id, "Alex iPhone", "ios", &gd, auth::now())
                    .unwrap();

                let mut kid_set = Template::WatchOnly.permission_set();
                kid_set.max_age = Some(6);
                let kid_id = s
                    .create_account("YoungGuest", AccountKind::Guest, "unused", &kid_set)
                    .unwrap();
                let kd = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(kid_id, "Kid iPad", "ipados", &kd, auth::now())
                    .unwrap();

                s.conn()
                    .execute(
                        "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '/tmp/films', 100)",
                        [],
                    )
                    .unwrap();
                s.conn()
                    .execute(
                        "INSERT INTO library (id, name, kind, path, created_at) VALUES (2, 'Privat', 'movie', '/tmp/private', 100)",
                        [],
                    )
                    .unwrap();
                seed_movie(s, 1, 1, 10, "Shared Film", 5000, 1200.0, 12);
                seed_movie(s, 2, 2, 20, "Host Only Film", 6000, 1400.0, 12);
                (od, gd, kd, guest_id, guest_p, owner_p)
            })
            .unwrap();

        // Owner opens a watch session at 450 s and requests a guest invite
        let (s, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions",
                Some(&owner_dev),
                json!({ "file_id": 10, "position": 450.0, "duration": 1200.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{created}");
        let sid = created["session"]["id"].as_i64().unwrap();

        let (s, invite) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/watch-sessions/{sid}/invite"),
                Some(&owner_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{invite}");
        let code = invite["code"].as_str().unwrap().to_owned();
        assert_eq!(invite["host_label"], "Familie Justus");

        // Underage guest (max_age 6) trying to join FSK 12 session -> 403 forbidden
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/guests"),
                Some(&kid_guest_dev),
                json!({ "join_code": code }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Adult guest joins via /guests -> 200
        let (s, joined) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/guests"),
                Some(&guest_dev),
                json!({ "join_code": code }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{joined}");
        assert_eq!(joined["host_label"], "Familie Justus");

        // Privacy (R55): host sees guest as anonymous "Guest" until guest enables history_visible_to_admin
        let (s, host_view) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&owner_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let guest_member = host_view["session"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["kind"] == "guest")
            .unwrap();
        assert_eq!(guest_member["name"], "Guest");
        assert_eq!(guest_member["anonymous"], true);

        // Admin cannot inspect guest's foreign_views before guest opts in -> 403
        let (s, _) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/foreign-views?account_id={guest_id}"),
                Some(&owner_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Update session position to 612 s (unfinished): guest's foreign_view updates, host history
        // stays untouched (no guest entry in host history, guest history shows source "together").
        let (s, _) = send(
            &app,
            request(
                "PUT",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&owner_dev),
                json!({ "position": 612.0, "duration": 1200.0, "playing": false }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        let (s, guest_hist) = send(
            &app,
            request("GET", "/api/v1/history", Some(&guest_dev), json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let g_items = guest_hist["items"].as_array().unwrap();
        assert_eq!(g_items.len(), 1);
        assert_eq!(g_items[0]["sources"], json!(["together"]));
        assert_eq!(g_items[0]["host_label"], "Familie Justus");

        let (s, host_hist) = send(
            &app,
            request("GET", "/api/v1/history", Some(&owner_dev), json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(host_hist["items"].as_array().unwrap().is_empty());

        // Guest lists own foreign views and resumes into own progress
        let (s, fv_list) = send(
            &app,
            request("GET", "/api/v1/foreign-views", Some(&guest_dev), json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{fv_list}");
        let fv_id = fv_list["items"][0]["id"].as_i64().unwrap();
        assert_eq!(fv_list["items"][0]["position"].as_f64(), Some(612.0));
        assert_eq!(fv_list["items"][0]["in_library"], true);
        assert_eq!(fv_list["items"][0]["version_mismatch"], false);

        let (s, resumed) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/foreign-views/{fv_id}/resume"),
                Some(&guest_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{resumed}");
        assert_eq!(resumed["status"], "resumed");
        assert_eq!(resumed["position"].as_f64(), Some(612.0));

        // Verify progress is now written for the guest profile
        st.with_store(|s| {
            let p = s.progress_for_files(guest_profile, &[10]).unwrap();
            assert_eq!(p.len(), 1);
            assert_eq!(p[0].position, 612.0);
        })
        .unwrap();

        // Version mismatch case: change local file's size & duration -> refuses overwrite cleanly
        st.with_store(|s| {
            s.conn()
                .execute(
                    "UPDATE media_file SET size = 9999, duration = 1800.0 WHERE id = 10",
                    [],
                )
                .unwrap();
        })
        .unwrap();
        let (s, mismatch) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/foreign-views/{fv_id}/resume"),
                Some(&guest_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{mismatch}");
        assert_eq!(mismatch["status"], "version_mismatch");

        // Missing title in guest's visible library -> returns not_in_library with can_request = true
        let missing_fv_id = st
            .with_store(|s| {
                s.upsert_foreign_view(
                    guest_profile,
                    2,
                    None,
                    Some(20),
                    Some(6000),
                    "srv",
                    "Familie Justus",
                    300.0,
                    Some(1400.0),
                    auth::now(),
                )
                .unwrap()
            })
            .unwrap();
        let (s, missing) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/foreign-views/{missing_fv_id}/resume"),
                Some(&guest_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{missing}");
        assert_eq!(missing["status"], "not_in_library");
        assert_eq!(missing["can_request"], true);

        // Once guest opts into history_visible_to_admin, admin web session CAN see visits,
        // while a paired device token stays denied (D34).
        let owner_web = st
            .with_store(|s| {
                s.set_history_visible(guest_id, true).unwrap();
                let owner_id: i64 = s
                    .conn()
                    .query_row(
                        "SELECT account_id FROM profile WHERE id = ?1",
                        [owner_profile],
                        |r| r.get(0),
                    )
                    .unwrap();
                let tok = auth::new_token().unwrap();
                s.create_session(owner_id, &tok).unwrap();
                tok
            })
            .unwrap();
        let (s, _) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/foreign-views?account_id={guest_id}"),
                Some(&owner_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::FORBIDDEN,
            "paired device must not inspect foreign accounts (D34)"
        );
        let (s, admin_fv) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/foreign-views?account_id={guest_id}"),
                Some(&owner_web),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{admin_fv}");
        assert_eq!(admin_fv["items"].as_array().unwrap().len(), 2);
    }
}
