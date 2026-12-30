//! Multi-device household watch sessions (issue #78).
//!
//! Devices in the same household account open a watch session for a file and join via a short-lived
//! single-use join code (stored only as a SHA-256 hash via `auth::token_hash`, 10-minute validity).
//! Position and play/pause synchronize via polling `GET /api/v1/watch-sessions/{key}` and
//! `PUT /api/v1/watch-sessions/{key}` (last-write-wins on `updated_at`), progress and watch history
//! are recorded for every participating profile, and all devices in one session share a single
//! stream slot against `streams_max`.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::access::SessionToken;
use crate::accounts::{AccountKind, Caller};
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::devices;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Join codes are valid for 10 minutes (issue #78).
pub const JOIN_CODE_TTL_SECS: i64 = 10 * 60;
/// Idle watch sessions expire after 6 hours.
pub const SESSION_TTL_SECS: i64 = 6 * 3600;
/// A member without a poll/update within 10 seconds is reported disconnected.
pub const DISCONNECT_SECS: i64 = 10;

const SHORT_CODE_LEN: usize = 6;

const SESSION_COLUMNS: &str = "id, account_id, file_id, title_id, episode_id, host_profile_id,
    host_device_id, join_code_hash, join_code_expires_at, join_code_used,
    guest_code_hash, guest_code_expires_at, guest_code_used,
    state, position, duration, playing, updated_at, expires_at";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WatchSessionMember {
    pub profile_id: i64,
    pub name: String,
    pub device_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    pub joined_at: i64,
    pub last_seen_at: i64,
    pub connected: bool,
    /// `household` or `guest` (issue #79).
    pub kind: String,
    /// True when a guest has not enabled `history_visible_to_admin` and is viewed by another account.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub anonymous: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WatchSessionView {
    pub id: i64,
    pub file_id: i64,
    pub title_id: i64,
    pub episode_id: Option<i64>,
    pub host_profile_id: i64,
    pub state: String,
    pub position: f64,
    pub duration: Option<f64>,
    pub playing: bool,
    pub updated_at: i64,
    /// Server clock when this snapshot was built so clients extrapolate playing position without skew.
    pub server_now: i64,
    pub expires_at: i64,
    pub members: Vec<WatchSessionMember>,
}

#[derive(Clone, Debug)]
pub(crate) struct RawSession {
    pub id: i64,
    pub account_id: i64,
    pub file_id: i64,
    pub title_id: i64,
    pub episode_id: Option<i64>,
    pub host_profile_id: i64,
    pub host_device_id: Option<i64>,
    pub join_code_hash: String,
    pub join_code_expires_at: i64,
    pub join_code_used: bool,
    pub guest_code_hash: Option<String>,
    pub guest_code_expires_at: Option<i64>,
    pub guest_code_used: bool,
    pub state: String,
    pub position: f64,
    pub duration: Option<f64>,
    pub playing: bool,
    pub updated_at: i64,
    pub expires_at: i64,
}

/// Ensures `caller` is an active member of `watch_session_id` for `file_id` before allowing
/// `POST /api/v1/playback` to share the watch session's single stream slot.
pub fn verify_member_for_playback(
    store: &Store,
    caller: &Caller,
    watch_session_id: i64,
    file_id: i64,
) -> Result<(), ApiError> {
    let now = auth::now();
    store
        .expire_watch_sessions(now)
        .map_err(ApiError::internal)?;
    let Some(session) = store
        .raw_watch_session(watch_session_id)
        .map_err(ApiError::internal)?
    else {
        return Err(ApiError::not_found());
    };
    if session.state == "ended" || session.expires_at < now || session.file_id != file_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "watch session is no longer active for this file",
        ));
    }
    let profile_id = caller.need_profile()?;
    let device_id = caller.device.unwrap_or(0);
    let member = store
        .is_watch_member(session.id, profile_id, device_id)
        .map_err(ApiError::internal)?;
    if !member {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "you have not joined this watch session",
        ));
    }
    Ok(())
}

impl Store {
    pub(crate) fn expire_watch_sessions(&self, now: i64) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE watch_session SET state = 'ended', playing = 0
             WHERE state != 'ended' AND expires_at < ?1",
            [now],
        )?;
        Ok(())
    }

    pub(crate) fn invalidate_open_watch_codes(&self) -> Result<usize, StoreError> {
        Ok(self.conn().execute(
            "UPDATE watch_session SET join_code_used = 1, guest_code_used = 1
             WHERE state != 'ended' AND (join_code_used = 0 OR guest_code_used = 0)",
            [],
        )?)
    }

    pub(crate) fn raw_watch_session(&self, id: i64) -> Result<Option<RawSession>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM watch_session WHERE id = ?1"),
                [id],
                raw_from_row,
            )
            .optional()?)
    }

    /// Finds a session by the code of the household or, for `guest`, of a guest invite.
    fn raw_watch_session_by_code(
        &self,
        hash: &str,
        guest: bool,
    ) -> Result<Option<RawSession>, StoreError> {
        let column = if guest {
            "guest_code_hash"
        } else {
            "join_code_hash"
        };
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {SESSION_COLUMNS} FROM watch_session WHERE {column} = ?1 ORDER BY id DESC LIMIT 1"
                ),
                [hash],
                raw_from_row,
            )
            .optional()?)
    }

    pub(crate) fn is_watch_member(
        &self,
        session_id: i64,
        profile_id: i64,
        device_id: i64,
    ) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM watch_member
                 WHERE session_id = ?1 AND profile_id = ?2 AND device_id = ?3",
                params![session_id, profile_id, device_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Joins `caller` with a code: another device or profile of the household or, for `guest`, an
    /// account of somebody else (#79). `key` names the session or is `code`, to find it by the
    /// code. `None` when the code opens nothing, whatever the reason.
    fn join_watch_session(
        &self,
        caller: &Caller,
        profile_id: i64,
        key: &str,
        code_hash: &str,
        guest: bool,
        now: i64,
    ) -> Result<Option<Value>, ApiError> {
        self.expire_watch_sessions(now)
            .map_err(ApiError::internal)?;
        let session = match key {
            "code" => self.raw_watch_session_by_code(code_hash, guest),
            _ => key
                .parse()
                .map_or(Ok(None), |id| self.raw_watch_session(id)),
        };
        let Some(session) = session.map_err(ApiError::internal)? else {
            return Ok(None);
        };
        let same_account = session.account_id == caller.account.id;
        if guest && same_account {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "use household join for devices in the same account",
            ));
        }
        let (used, code_expires_at, hash) = if guest {
            let hash = session.guest_code_hash.as_deref();
            (session.guest_code_used, session.guest_code_expires_at, hash)
        } else {
            let hash = Some(session.join_code_hash.as_str());
            let expires_at = Some(session.join_code_expires_at);
            (session.join_code_used, expires_at, hash)
        };
        if !(guest || same_account)
            || session.state == "ended"
            || session.expires_at < now
            || used
            || code_expires_at.is_none_or(|at| at < now)
            || hash != Some(code_hash)
        {
            return Ok(None);
        }

        // Strictest age limit across all members plus the joining profile (ADR 0011).
        let mut profiles = self
            .session_member_profiles(session.id)
            .map_err(ApiError::internal)?;
        let joining = self
            .profile(caller.account.id, profile_id)
            .map_err(ApiError::internal)?;
        profiles.extend(joining.map(|(profile, _)| profile));
        let mut combined = caller.effective.clone();
        combined.max_age = crate::tonight::combined_age(caller.effective.max_age, &profiles);
        let (file, title_id, episode_id) = crate::together::check_playable_with_age(
            self,
            session.file_id,
            &caller.effective,
            &combined,
        )?;

        let join = || -> Result<Option<Value>, StoreError> {
            let (used, kind, host) = if guest {
                let host = (self.server_id()?, self.server_name()?);
                ("guest_code_used", "guest", Some(host))
            } else {
                ("join_code_used", "household", None)
            };
            let tx = self.conn().unchecked_transaction()?;
            tx.execute(
                &format!("UPDATE watch_session SET {used} = 1, expires_at = ?2 WHERE id = ?1"),
                params![session.id, now + SESSION_TTL_SECS],
            )?;
            tx.execute(
                "INSERT INTO watch_member (session_id, profile_id, device_id, joined_at, last_seen_at, kind, account_id)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)
                 ON CONFLICT (session_id, profile_id, device_id) DO UPDATE SET
                    last_seen_at = excluded.last_seen_at, kind = excluded.kind, account_id = excluded.account_id",
                params![
                    session.id,
                    profile_id,
                    caller.device.unwrap_or(0),
                    now,
                    kind,
                    caller.account.id
                ],
            )?;
            tx.commit()?;
            if let Some((host_id, host_label)) = &host {
                // The visit stays out of the guest's history on this server.
                self.upsert_foreign_view(
                    profile_id,
                    title_id,
                    episode_id,
                    Some(session.file_id),
                    Some(file.size as i64),
                    host_id,
                    host_label,
                    session.position,
                    session.duration.or(Some(file.duration)),
                    now,
                )?;
            } else {
                // The place of the session is the joining profile's too, so resume works at once.
                self.save_progress(
                    profile_id,
                    session.file_id,
                    session.position,
                    session.duration,
                )?;
            }
            let view = self.watch_session_view(session.id, caller.account.id, now)?;
            Ok(view.map(|view| match host {
                Some((_, label)) => json!({ "session": view, "host_label": label }),
                None => json!({ "session": view }),
            }))
        };
        let answer = join()
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        Ok(Some(answer))
    }

    pub(crate) fn watch_session_view(
        &self,
        session_id: i64,
        viewer_account_id: i64,
        now: i64,
    ) -> Result<Option<WatchSessionView>, StoreError> {
        let Some(raw) = self.raw_watch_session(session_id)? else {
            return Ok(None);
        };
        let mut stmt = self.conn().prepare(
            "SELECT m.profile_id, p.name, m.device_id, d.name, m.joined_at, m.last_seen_at,
                    m.kind, COALESCE(m.account_id, p.account_id), a.history_visible_to_admin
             FROM watch_member m
             JOIN profile p ON p.id = m.profile_id
             JOIN account a ON a.id = COALESCE(m.account_id, p.account_id)
             LEFT JOIN device d ON d.id = m.device_id AND m.device_id > 0
             WHERE m.session_id = ?1
             ORDER BY m.joined_at, m.profile_id",
        )?;
        let members = stmt
            .query_map([session_id], |r| {
                let last_seen_at: i64 = r.get(5)?;
                let kind: String = r.get(6)?;
                let member_account_id: i64 = r.get(7)?;
                let history_visible: bool = r.get::<_, i64>(8)? != 0;
                // Privacy (R55, issue #79): hide guest identity from other accounts; only the
                // host account sees a guest's identity when that guest opted into admin visibility.
                let visible_to_viewer = member_account_id == viewer_account_id
                    || (viewer_account_id == raw.account_id && history_visible);
                let anonymous = kind == "guest" && !visible_to_viewer;
                Ok(WatchSessionMember {
                    profile_id: if anonymous { 0 } else { r.get(0)? },
                    name: if anonymous {
                        "Guest".to_owned()
                    } else {
                        r.get(1)?
                    },
                    device_id: if anonymous { 0 } else { r.get(2)? },
                    device_name: if anonymous { None } else { r.get(3)? },
                    joined_at: r.get(4)?,
                    last_seen_at,
                    connected: now - last_seen_at <= DISCONNECT_SECS,
                    kind,
                    anonymous,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(WatchSessionView {
            id: raw.id,
            file_id: raw.file_id,
            title_id: raw.title_id,
            episode_id: raw.episode_id,
            host_profile_id: raw.host_profile_id,
            state: raw.state,
            position: raw.position,
            duration: raw.duration,
            playing: raw.playing,
            updated_at: raw.updated_at,
            server_now: now,
            expires_at: raw.expires_at,
            members,
        }))
    }

    fn session_member_profiles(
        &self,
        session_id: i64,
    ) -> Result<Vec<crate::profiles::Profile>, StoreError> {
        let mut stmt = self.conn().prepare(
            "SELECT DISTINCT p.id, p.name, p.is_child, p.max_age, p.pin_hash, p.languages, p.share_views
             FROM watch_member m JOIN profile p ON p.id = m.profile_id
             WHERE m.session_id = ?1",
        )?;
        let rows = stmt.query_map([session_id], |r| {
            let pin: Option<String> = r.get(4)?;
            Ok(crate::profiles::Profile {
                id: r.get(0)?,
                name: r.get(1)?,
                is_child: r.get::<_, i64>(2)? != 0,
                max_age: r.get(3)?,
                has_pin: pin.is_some(),
                languages: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                share_views: r.get::<_, i64>(6)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}

fn raw_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawSession> {
    Ok(RawSession {
        id: r.get(0)?,
        account_id: r.get(1)?,
        file_id: r.get(2)?,
        title_id: r.get(3)?,
        episode_id: r.get(4)?,
        host_profile_id: r.get(5)?,
        host_device_id: r.get(6)?,
        join_code_hash: r.get(7)?,
        join_code_expires_at: r.get(8)?,
        join_code_used: r.get::<_, i64>(9)? != 0,
        guest_code_hash: r.get(10)?,
        guest_code_expires_at: r.get(11)?,
        guest_code_used: r.get::<_, i64>(12)? != 0,
        state: r.get(13)?,
        position: r.get(14)?,
        duration: r.get(15)?,
        playing: r.get::<_, i64>(16)? != 0,
        updated_at: r.get(17)?,
        expires_at: r.get(18)?,
    })
}

#[derive(Deserialize)]
pub(crate) struct CreateSessionBody {
    file_id: i64,
    #[serde(default)]
    position: Option<f64>,
    #[serde(default)]
    duration: Option<f64>,
}

pub(crate) async fn create_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Extension(SessionToken(login)): Extension<SessionToken>,
    JsonBody(body): JsonBody<CreateSessionBody>,
) -> Result<Response, ApiError> {
    if caller.account.kind == AccountKind::Guest {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "guest accounts can join a watch session, not start one",
        ));
    }
    let position = body.position.unwrap_or(0.0);
    crate::playback::validate_position(position, body.duration)?;
    let profile_id = caller.need_profile()?;
    let device_id = caller.device.unwrap_or(0);
    let session_hash = auth::token_hash(&login);
    let now = auth::now();

    let (view, code) = state.with_store(|s| -> Result<_, ApiError> {
        s.expire_watch_sessions(now).map_err(ApiError::internal)?;
        let (file, title_id, episode_id) = crate::together::check_playable_with_age(
            s,
            body.file_id,
            &caller.effective,
            &caller.effective,
        )?;
        let code = devices::random_code(SHORT_CODE_LEN).map_err(ApiError::internal)?;
        let hash = auth::token_hash(&devices::normalize_code(&code));
        let dur = body.duration.or(if file.duration > 0.0 {
            Some(file.duration)
        } else {
            None
        });
        let tx = s
            .conn()
            .unchecked_transaction()
            .map_err(ApiError::internal)?;
        tx.execute(
            "INSERT INTO watch_session (account_id, file_id, title_id, episode_id, host_profile_id,
                host_device_id, join_code_hash, join_code_expires_at, join_code_used,
                state, position, duration, playing, updated_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 'open', ?9, ?10, 0, ?11, ?12)",
            params![
                caller.account.id,
                body.file_id,
                title_id,
                episode_id,
                profile_id,
                caller.device,
                hash,
                now + JOIN_CODE_TTL_SECS,
                position,
                dur,
                now,
                now + SESSION_TTL_SECS
            ],
        )
        .map_err(ApiError::internal)?;
        let session_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO watch_member (session_id, profile_id, device_id, joined_at, last_seen_at, kind, account_id)
             VALUES (?1, ?2, ?3, ?4, ?4, 'household', ?5)",
            params![session_id, profile_id, device_id, now, caller.account.id],
        )
        .map_err(ApiError::internal)?;
        // Attach the host's already-running playback for this file so all joined devices share
        // one stream slot against streams_max (issue #78).
        tx.execute(
            "UPDATE play_session SET watch_session_id = ?1
             WHERE session_hash = ?2 AND file_id = ?3 AND ended_at IS NULL",
            params![session_id, session_hash, body.file_id],
        )
        .map_err(ApiError::internal)?;
        tx.commit().map_err(ApiError::internal)?;
        let view = s
            .watch_session_view(session_id, caller.account.id, now)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        Ok((view, code))
    })??;

    Ok((
        StatusCode::CREATED,
        api::ok(json!({ "session": view, "join_code": code })),
    )
        .into_response())
}

fn invalid_join_code() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "forbidden",
        "join code is wrong, already used or expired",
    )
}

fn record_join_failure(state: &AppState, now: i64) -> Result<(), ApiError> {
    if state.watch_join_failures().record(now) {
        state
            .with_store(|s| s.invalidate_open_watch_codes())?
            .map_err(ApiError::internal)?;
        let _ = symaira_core_log::default_logger()
            .warn("watch-session: too many wrong join codes, open codes invalidated");
    }
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct JoinBody {
    join_code: String,
}

async fn join(
    state: AppState,
    caller: Caller,
    key: String,
    body: JoinBody,
    guest: bool,
) -> Result<Json<Value>, ApiError> {
    let profile_id = caller.need_profile()?;
    let now = auth::now();
    if state.watch_join_failures().blocked(now) {
        return Err(crate::device_login::too_many_attempts());
    }
    let code = devices::normalize_code(&body.join_code);
    let joined = if code.is_empty() {
        None
    } else {
        let hash = auth::token_hash(&code);
        state
            .with_store(|s| s.join_watch_session(&caller, profile_id, &key, &hash, guest, now))??
    };
    let Some(answer) = joined else {
        record_join_failure(&state, now)?;
        return Err(invalid_join_code());
    };
    Ok(api::ok(answer))
}

pub(crate) async fn join_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    JsonBody(body): JsonBody<JoinBody>,
) -> Result<Json<Value>, ApiError> {
    join(state, caller, key, body, false).await
}

#[derive(Deserialize, Default)]
pub(crate) struct GetSessionQuery {
    #[serde(default)]
    new_code: Option<bool>,
}

pub(crate) async fn get_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    Query(query): Query<GetSessionQuery>,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let now = auth::now();
    let (view, new_code) = state.with_store(|s| -> Result<_, ApiError> {
        s.expire_watch_sessions(now).map_err(ApiError::internal)?;
        let Some(session) = s.raw_watch_session(id).map_err(ApiError::internal)? else {
            return Err(ApiError::not_found());
        };
        let profile_id = caller.profile.unwrap_or(0);
        let device_id = caller.device.unwrap_or(0);
        let is_member = profile_id > 0
            && s.is_watch_member(session.id, profile_id, device_id)
                .map_err(ApiError::internal)?;
        let is_host = session.account_id == caller.account.id
            && caller.profile == Some(session.host_profile_id)
            && session.host_device_id == caller.device;
        if !is_member && !is_host {
            return Err(ApiError::forbidden());
        }
        if is_member {
            s.conn()
                .execute(
                    "UPDATE watch_member SET last_seen_at = ?4
                     WHERE session_id = ?1 AND profile_id = ?2 AND device_id = ?3",
                    params![session.id, profile_id, device_id, now],
                )
                .map_err(ApiError::internal)?;
        }
        let mut minted = None;
        if query.new_code == Some(true)
            && is_host
            && caller.agent_key.is_none()
            && session.state != "ended"
        {
            let code = devices::random_code(SHORT_CODE_LEN).map_err(ApiError::internal)?;
            let hash = auth::token_hash(&devices::normalize_code(&code));
            s.conn()
                .execute(
                    "UPDATE watch_session
                     SET join_code_hash = ?2, join_code_expires_at = ?3, join_code_used = 0
                     WHERE id = ?1",
                    params![session.id, hash, now + JOIN_CODE_TTL_SECS],
                )
                .map_err(ApiError::internal)?;
            minted = Some(code);
        }
        let view = s
            .watch_session_view(session.id, caller.account.id, now)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        Ok((view, minted))
    })??;
    let mut payload = json!({ "session": view });
    if let Some(code) = new_code {
        payload["join_code"] = json!(code);
    }
    Ok(api::ok(payload))
}

#[derive(Deserialize)]
pub(crate) struct UpdateSessionBody {
    position: f64,
    #[serde(default)]
    duration: Option<f64>,
    playing: bool,
    #[serde(default)]
    updated_at: Option<i64>,
}

pub(crate) async fn update_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    JsonBody(body): JsonBody<UpdateSessionBody>,
) -> Result<Json<Value>, ApiError> {
    crate::playback::validate_position(body.position, body.duration)?;
    let id = api::parse_id(&key)?;
    let profile_id = caller.need_profile()?;
    let device_id = caller.device.unwrap_or(0);
    let now = auth::now();
    // Last-write-wins by updated_at. A device whose clock is ahead counts as now: a later change
    // of another one would be ignored until the server's clock gets there.
    let incoming_at = body.updated_at.unwrap_or(now).min(now);

    let view = state.with_store(|s| -> Result<WatchSessionView, ApiError> {
        s.expire_watch_sessions(now).map_err(ApiError::internal)?;
        let Some(session) = s.raw_watch_session(id).map_err(ApiError::internal)? else {
            return Err(ApiError::not_found());
        };
        if !s
            .is_watch_member(session.id, profile_id, device_id)
            .map_err(ApiError::internal)?
        {
            return Err(ApiError::forbidden());
        }
        if session.state == "ended" {
            return Err(ApiError::conflict(
                "session_ended",
                "this watch session has ended",
            ));
        }

        s.conn()
            .execute(
                "UPDATE watch_member SET last_seen_at = ?4
                 WHERE session_id = ?1 AND profile_id = ?2 AND device_id = ?3",
                params![session.id, profile_id, device_id, now],
            )
            .map_err(ApiError::internal)?;

        let (auth_pos, auth_dur) = if incoming_at >= session.updated_at {
            let new_state = if body.playing { "playing" } else { "paused" };
            // Keep the authoritative server/file duration so a member cannot shrink duration to
            // falsely mark the title watched.
            let dur = session.duration.or(body.duration);
            s.conn()
                .execute(
                    "UPDATE watch_session
                     SET position = ?2, duration = ?3, playing = ?4, state = ?5,
                         updated_at = ?6, expires_at = ?7
                     WHERE id = ?1",
                    params![
                        session.id,
                        body.position,
                        dur,
                        i64::from(body.playing),
                        new_state,
                        incoming_at,
                        now + SESSION_TTL_SECS
                    ],
                )
                .map_err(ApiError::internal)?;
            (body.position, dur)
        } else {
            (session.position, session.duration)
        };

        // Household members update their own progress/view_event; guests update only their
        // foreign_view so host history and guest visits stay separated (issues #78, #79).
        let member_rows: Vec<(i64, String)> = {
            let mut stmt = s
                .conn()
                .prepare("SELECT DISTINCT profile_id, kind FROM watch_member WHERE session_id = ?1")
                .map_err(ApiError::internal)?;
            stmt.query_map([session.id], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(ApiError::internal)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(ApiError::internal)?
        };
        let host_server_id = s.server_id().map_err(ApiError::internal)?;
        let host_label = s.server_name().map_err(ApiError::internal)?;
        let file_size: Option<i64> = s
            .conn()
            .query_row(
                "SELECT size FROM media_file WHERE id = ?1",
                [session.file_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(ApiError::internal)?;
        for (pid, kind) in member_rows {
            if kind == "guest" {
                s.upsert_foreign_view(
                    pid,
                    session.title_id,
                    session.episode_id,
                    Some(session.file_id),
                    file_size,
                    &host_server_id,
                    &host_label,
                    auth_pos,
                    auth_dur,
                    now,
                )
                .map_err(ApiError::internal)?;
            } else {
                s.save_progress(pid, session.file_id, auth_pos, auth_dur)
                    .map_err(ApiError::internal)?;
            }
        }

        s.watch_session_view(session.id, caller.account.id, now)
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)
    })??;

    Ok(api::ok(json!({ "session": view })))
}

pub(crate) async fn leave_session(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    let profile_id = caller.need_profile()?;
    let device_id = caller.device.unwrap_or(0);
    let now = auth::now();

    state.with_store(|s| -> Result<(), ApiError> {
        let Some(session) = s.raw_watch_session(id).map_err(ApiError::internal)? else {
            return Err(ApiError::not_found());
        };
        let is_host = session.account_id == caller.account.id
            && session.host_profile_id == profile_id
            && session.host_device_id == caller.device;
        if is_host {
            s.conn()
                .execute(
                    "UPDATE watch_session SET state = 'ended', playing = 0, updated_at = ?2 WHERE id = ?1",
                    params![session.id, now],
                )
                .map_err(ApiError::internal)?;
            return Ok(());
        }
        let deleted = s
            .conn()
            .execute(
                "DELETE FROM watch_member
                 WHERE session_id = ?1 AND profile_id = ?2 AND device_id = ?3",
                params![session.id, profile_id, device_id],
            )
            .map_err(ApiError::internal)?;
        if deleted == 0 {
            return Err(ApiError::forbidden());
        }
        Ok(())
    })??;
    Ok(StatusCode::NO_CONTENT)
}

/// Generates a 10-minute single-use guest invite QR/code for an active watch session (issue #79).
/// Child profiles and guest accounts cannot invite guests; agent keys are blocked at middleware.
pub(crate) async fn guest_invite(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let id = api::parse_id(&key)?;
    let profile_id = caller.need_profile()?;
    let now = auth::now();
    let (code, expires_at, host_label, host_server_id, session_id) =
        state.with_store(|s| -> Result<_, ApiError> {
            s.expire_watch_sessions(now).map_err(ApiError::internal)?;
            let Some(session) = s.raw_watch_session(id).map_err(ApiError::internal)? else {
                return Err(ApiError::not_found());
            };
            if caller.account.kind == AccountKind::Guest
                || session.account_id != caller.account.id
                || session.host_profile_id != profile_id
            {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "only the session host can invite guests",
                ));
            }
            if let Some((active, _)) = s
                .profile(caller.account.id, profile_id)
                .map_err(ApiError::internal)?
                && active.is_child
            {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "a child profile cannot invite guests",
                ));
            }
            if session.state == "ended" {
                return Err(ApiError::conflict(
                    "session_ended",
                    "this watch session has ended",
                ));
            }
            let code = devices::random_code(SHORT_CODE_LEN).map_err(ApiError::internal)?;
            let hash = auth::token_hash(&devices::normalize_code(&code));
            let expires = now + JOIN_CODE_TTL_SECS;
            s.conn()
                .execute(
                    "UPDATE watch_session
                     SET guest_code_hash = ?2, guest_code_expires_at = ?3, guest_code_used = 0
                     WHERE id = ?1",
                    params![session.id, hash, expires],
                )
                .map_err(ApiError::internal)?;
            let host_label = s.server_name().map_err(ApiError::internal)?;
            let host_server_id = s.server_id().map_err(ApiError::internal)?;
            Ok((code, expires, host_label, host_server_id, session.id))
        })??;

    let sid = session_id.to_string();
    let qr_content = match devices::request_origin(&headers) {
        Some(origin) => devices::app_link(
            "watch",
            &origin,
            &[("session", &sid), ("code", &code), ("guest", "1")],
        ),
        None => code.clone(),
    };
    Ok(api::ok(json!({
        "session_id": session_id,
        "code": code,
        "expires_at": expires_at,
        "host_label": host_label,
        "host_server_id": host_server_id,
        "qr_content": qr_content,
        "notice": "Your watch history stays on this server.",
    })))
}

/// Lets a guest account on this server join an active watch session using a single-use guest code
/// (issue #79). Enforces the guest's library rights and strictest combined age limit (ADR 0011)
/// and records the visit in `foreign_view` without writing into the host profile's history.
pub(crate) async fn join_guest(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(key): UrlPath<String>,
    JsonBody(body): JsonBody<JoinBody>,
) -> Result<Json<Value>, ApiError> {
    join(state, caller, key, body, true).await
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;
    use symmedia_domain::permissions::Template;

    use crate::accounts::AccountKind;
    use crate::auth;
    use crate::devices;
    use crate::server::testing::{request, send, state};

    fn seed_mp4(store: &crate::store::Store, title_id: i64, file_id: i64, path: &str, age: u8) {
        store
            .conn()
            .execute(
                "INSERT INTO title (id, kind, name, year, created_at, updated_at)
                 VALUES (?1, 'movie', ?2, 2021, 100, 100)",
                rusqlite::params![title_id, format!("Film {title_id}")],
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
                 VALUES (?1, 1, ?2, 1000, 100, 100, ?3, 'matched', 'mp4', 120.0, ?4)",
                rusqlite::params![file_id, path, title_id, streams],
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
    async fn multi_device_session_syncs_profiles_enforces_codes_and_counts_one_stream() {
        let (_dir, st) = state();
        let app = crate::server::router(st.clone());

        let (dev1, dev2, dev3, child_dev, guest_dev, p1, p2, child_p) = st
            .with_store(|s| {
                // Account with streams_max = 1 to prove 3 devices in one watch session use 1 stream!
                let mut set = Template::Owner.permission_set();
                set.streams_max = Some(1);
                let owner_id = s
                    .create_account("Daniel", AccountKind::Owner, "unused", &set)
                    .unwrap();
                let p1 = s.list_profiles(owner_id).unwrap()[0].id;
                let p2 = s
                    .create_profile(owner_id, "Partner", false, None, None)
                    .unwrap()
                    .unwrap();
                let child_p = s
                    .create_profile(owner_id, "Kids", true, Some(6), None)
                    .unwrap()
                    .unwrap();
                let d1 = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                let d2 = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                let d3 = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                let d_child = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(owner_id, "Apple TV", "tvos", &d1, auth::now())
                    .unwrap();
                s.create_device(owner_id, "iPhone", "ios", &d2, auth::now())
                    .unwrap();
                s.create_device(owner_id, "Mac", "macos", &d3, auth::now())
                    .unwrap();
                s.create_device(owner_id, "KidsPad", "ipados", &d_child, auth::now())
                    .unwrap();

                let guest_set = Template::WatchOnly.permission_set();
                let guest_id = s
                    .create_account("Friend", AccountKind::Guest, "unused", &guest_set)
                    .unwrap();
                let gd = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(guest_id, "FriendPhone", "ios", &gd, auth::now())
                    .unwrap();

                s.conn()
                    .execute(
                        "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '/tmp/films', 100)",
                        [],
                    )
                    .unwrap();
                seed_mp4(s, 1, 10, "a.mp4", 12);
                seed_mp4(s, 2, 11, "b.mp4", 0);
                (d1, d2, d3, d_child, gd, p1, p2, child_p)
            })
            .unwrap();

        // Switch device 2 to Partner profile
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{p2}/switch"),
                Some(&dev2),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        // Guest cannot start a watch session
        let (s, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions",
                Some(&guest_dev),
                json!({ "file_id": 10 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Device 1 starts session on film 10 (FSK 12)
        let (s, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions",
                Some(&dev1),
                json!({ "file_id": 10, "position": 15.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{created}");
        let sid = created["session"]["id"].as_i64().unwrap();
        let code1 = created["join_code"].as_str().unwrap().to_owned();

        // Wrong code -> 403
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/join"),
                Some(&dev2),
                json!({ "join_code": "ZZZZZZ" }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Foreign account with right code -> 403 (household join is same-account only)
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/join"),
                Some(&guest_dev),
                json!({ "join_code": code1 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Device 2 joins using code via /code/join -> 200
        let (s, joined) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions/code/join",
                Some(&dev2),
                json!({ "join_code": code1 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{joined}");
        assert_eq!(joined["session"]["members"].as_array().unwrap().len(), 2);

        // Reusing code1 -> 403 (single-use!)
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/join"),
                Some(&dev3),
                json!({ "join_code": code1 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Host rotates a fresh single-use code for device 3
        let (s, rotated) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/watch-sessions/{sid}?new_code=true"),
                Some(&dev1),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{rotated}");
        let code2 = rotated["join_code"].as_str().unwrap().to_owned();

        // Child profile (FSK 6) joining FSK 12 session is refused (403)!
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/profiles/{child_p}/switch"),
                Some(&child_dev),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/join"),
                Some(&child_dev),
                json!({ "join_code": code2 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);

        // Device 3 on p1 joins with code2 -> 200 (3 devices in one session!)
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/join"),
                Some(&dev3),
                json!({ "join_code": code2 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        // All 3 devices start playback with watch_session_id -> ALL SUCCEED even with streams_max = 1!
        let caps = json!({ "containers": ["mp4"], "video": ["h264"], "audio": ["aac"] });
        for tok in [&dev1, &dev2, &dev3] {
            let (s, body) = send(
                &app,
                request(
                    "POST",
                    "/api/v1/playback",
                    Some(tok),
                    json!({ "file_id": 10, "capabilities": caps, "watch_session_id": sid }),
                ),
            )
            .await;
            assert_eq!(
                s,
                StatusCode::CREATED,
                "device in session must share stream slot: {body}"
            );
        }

        // Meanwhile starting an UNRELATED film on device 3 without watch_session_id hits stream_limit_reached!
        let (s, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/playback",
                Some(&dev3),
                json!({ "file_id": 11, "capabilities": caps }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "stream_limit_reached");

        // Update position & pause to near end -> both p1 and p2 get progress + history!
        let (s, updated) = send(
            &app,
            request(
                "PUT",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&dev1),
                json!({ "position": 115.0, "duration": 120.0, "playing": false }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{updated}");
        assert_eq!(updated["session"]["playing"], false);
        assert_eq!(updated["session"]["state"], "paused");

        // Older updated_at does not overwrite newer position (last-write-wins)
        let newer_ts = updated["session"]["updated_at"].as_i64().unwrap();
        let (s, stale) = send(
            &app,
            request(
                "PUT",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&dev2),
                json!({ "position": 10.0, "playing": true, "updated_at": newer_ts - 5 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(stale["session"]["position"].as_f64(), Some(115.0));

        // Verify both p1 and p2 have watched history & progress
        st.with_store(|s| {
            assert!(s.progress_for_files(p1, &[10]).unwrap()[0].watched);
            assert!(s.progress_for_files(p2, &[10]).unwrap()[0].watched);
            assert_eq!(
                s.history(p1, &Template::Owner.permission_set(), 10)
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                s.history(p2, &Template::Owner.permission_set(), 10)
                    .unwrap()
                    .len(),
                1
            );
        })
        .unwrap();

        // A device whose clock is ahead does not make the next change of another one stale.
        let ahead = auth::now() + 5;
        for (device, position, at) in [(&dev2, 100.0, Some(ahead)), (&dev1, 50.0, None)] {
            let mut body = json!({ "position": position, "playing": false });
            if let Some(at) = at {
                body["updated_at"] = json!(at);
            }
            let uri = format!("/api/v1/watch-sessions/{sid}");
            let (_, moved) = send(&app, request("PUT", &uri, Some(device), body)).await;
            assert_eq!(moved["session"]["position"].as_f64(), Some(position));
        }

        // Same-profile second device (dev3 on p1) leaving does NOT end the host's (dev1) session.
        let (s, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&dev3),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, still_open) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&dev1),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_ne!(still_open["session"]["state"], "ended");
        assert!(still_open["session"]["server_now"].as_i64().is_some());

        // Host leaves -> session ends for everyone
        let (s, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&dev1),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, after) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/watch-sessions/{sid}"),
                Some(&dev2),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(after["session"]["state"], "ended");
    }

    #[tokio::test]
    async fn active_host_playback_attaches_to_watch_session_and_web_session_does_not_leak_membership()
     {
        let (_dir, st) = state();
        let app = crate::server::router(st.clone());
        let (web_tok, dev1, dev2, file_id) = st
            .with_store(|s| {
                let mut rights = Template::Owner.permission_set();
                rights.streams_max = Some(1);
                let owner = s
                    .create_account("host", AccountKind::Owner, "unused", &rights)
                    .unwrap();
                let web_tok = auth::new_token().unwrap();
                s.create_session(owner, &web_tok).unwrap();
                let d1 = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                let d2 = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(owner, "Mac", "macos", &d1, auth::now())
                    .unwrap();
                s.create_device(owner, "iPad", "ios", &d2, auth::now())
                    .unwrap();
                s.conn()
                    .execute(
                        "INSERT INTO library (id, name, kind, path, created_at)
                         VALUES (1, 'Movies', 'movie', '/tmp/movies', 100)",
                        [],
                    )
                    .unwrap();
                seed_mp4(s, 20, 20, "dune.mp4", 12);
                (web_tok, d1, d2, 20)
            })
            .unwrap();
        let caps = json!({ "containers": ["mp4"], "video": ["h264"], "audio": ["aac"] });

        // Host starts playback BEFORE creating the watch session (as in PlayerWindow).
        let (s, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/playback",
                Some(&dev1),
                json!({ "file_id": file_id, "capabilities": caps }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);

        let (s, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions",
                Some(&dev1),
                json!({ "file_id": file_id, "position": 10.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{created}");
        let sid = created["session"]["id"].as_i64().unwrap();
        let code = created["join_code"].as_str().unwrap().to_owned();

        // Second device joins and starts playback -> succeeds even with streams_max = 1!
        let (s, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/join"),
                Some(&dev2),
                json!({ "join_code": code }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/playback",
                Some(&dev2),
                json!({ "file_id": file_id, "capabilities": caps, "watch_session_id": sid }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::CREATED,
            "active host stream must attach: {body}"
        );

        // Web-started session (device_id = 0) must NOT grant unjoined paired dev2 access.
        let (s, web_ws) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions",
                Some(&web_tok),
                json!({ "file_id": file_id, "position": 0.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{web_ws}");
        let web_sid = web_ws["session"]["id"].as_i64().unwrap();
        let (s, _) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/watch-sessions/{web_sid}"),
                Some(&dev2),
                json!({}),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::FORBIDDEN,
            "unjoined paired device must not inherit web membership"
        );
    }

    #[tokio::test]
    async fn join_codes_rate_limit_brute_force_and_do_not_enumerate_foreign_sessions() {
        let (_dir, st) = state();
        let app = crate::server::router(st.clone());
        let (dev1, guest_dev) = st
            .with_store(|s| {
                let owner_id = s
                    .create_account(
                        "Daniel",
                        AccountKind::Owner,
                        "unused",
                        &Template::Owner.permission_set(),
                    )
                    .unwrap();
                let d1 = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(owner_id, "Apple TV", "tvos", &d1, auth::now())
                    .unwrap();
                let guest_id = s
                    .create_account(
                        "Friend",
                        AccountKind::Guest,
                        "unused",
                        &Template::WatchOnly.permission_set(),
                    )
                    .unwrap();
                let gd = format!("{}{}", devices::TOKEN_PREFIX, auth::new_token().unwrap());
                s.create_device(guest_id, "FriendPhone", "ios", &gd, auth::now())
                    .unwrap();
                s.conn()
                    .execute(
                        "INSERT INTO library (id, name, kind, path, created_at) VALUES (1, 'Filme', 'movie', '/tmp/films', 100)",
                        [],
                    )
                    .unwrap();
                seed_mp4(s, 30, 30, "c.mp4", 0);
                (d1, gd)
            })
            .unwrap();

        let (s, created) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions",
                Some(&dev1),
                json!({ "file_id": 30 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let sid = created["session"]["id"].as_i64().unwrap();

        let (s, inv) = send(
            &app,
            request(
                "GET",
                &format!("/api/v1/watch-sessions/{sid}/invite"),
                Some(&dev1),
                json!({}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let valid_guest_code = inv["code"].as_str().unwrap().to_owned();

        // Missing session id and foreign session id must answer identically (no ID oracle).
        let (s_missing, b_missing) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions/999999/join",
                Some(&guest_dev),
                json!({ "join_code": "AAAAAA" }),
            ),
        )
        .await;
        let (s_foreign, b_foreign) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/watch-sessions/{sid}/join"),
                Some(&guest_dev),
                json!({ "join_code": "AAAAAA" }),
            ),
        )
        .await;
        assert_eq!(s_missing, StatusCode::FORBIDDEN);
        assert_eq!(s_foreign, StatusCode::FORBIDDEN);
        assert_eq!(b_missing["error"]["message"], b_foreign["error"]["message"]);

        // Repeated wrong codes trip the failure window and invalidate open join/guest codes.
        for _ in 0..(devices::CODE_FAILURE_LIMIT - 2) {
            let (s, _) = send(
                &app,
                request(
                    "POST",
                    "/api/v1/watch-sessions/code/guests",
                    Some(&guest_dev),
                    json!({ "join_code": "ZZZZZZ" }),
                ),
            )
            .await;
            assert_eq!(s, StatusCode::FORBIDDEN);
        }

        // Next attempt (even with the real guest code) is rate-limited with 429 and open codes dropped.
        let (s, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/watch-sessions/code/guests",
                Some(&guest_dev),
                json!({ "join_code": valid_guest_code }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{body}");
        assert_eq!(body["error"]["code"], "too_many_attempts");
        let codes_used: (i64, i64) = st
            .with_store(|s| {
                s.conn()
                    .query_row(
                        "SELECT join_code_used, guest_code_used FROM watch_session WHERE id = ?1",
                        [sid],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap()
            })
            .unwrap();
        assert_eq!(
            codes_used,
            (1, 1),
            "open codes must be invalidated on lockout"
        );
    }
}
