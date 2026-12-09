//! Device login by QR (M5 phase 1, shaped like RFC 8628). A device without a keyboard (Apple TV)
//! asks for a login, shows a short code as QR, and polls with a secret until a person approves in
//! the web. The approved poll hands out a normal device token (same device as `auth/pair`, D34)
//! exactly once. Code and secret rest only as hashes; the token is made at collection.

use axum::Extension;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::json;

use crate::accounts::Caller;
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::devices::{display_code, new_code, normalize_code, validate_device};
use crate::server::AppState;
use crate::store::{Store, StoreError};

pub const REQUEST_TTL_SECS: i64 = 600;
pub const POLL_INTERVAL_SECS: i64 = 3;
/// Open requests at once; the endpoint is public, so the table must not be floodable.
pub const MAX_OPEN_REQUESTS: i64 = 100;
/// The secret goes in a header, not the URL, so it stays out of access logs.
pub const SECRET_HEADER: &str = "x-device-secret";

/// What the `/link` page shows before a person decides.
pub struct OpenRequest {
    pub device_name: String,
    pub platform: String,
}

pub enum Poll {
    Missing,
    Pending,
    Denied,
    Expired,
    Approved(i64, String, String),
}

impl Store {
    /// Drops expired requests, then stores a new one; `None` when too many are open.
    pub fn create_device_request(
        &self,
        name: &str,
        platform: &str,
        code: &str,
        secret: &str,
        now: i64,
    ) -> Result<Option<i64>, StoreError> {
        let conn = self.conn();
        conn.execute("DELETE FROM device_request WHERE expires_at <= ?1", [now])?;
        let open: i64 = conn.query_row("SELECT COUNT(*) FROM device_request", [], |r| r.get(0))?;
        if open >= MAX_OPEN_REQUESTS {
            return Ok(None);
        }
        Ok(Some(conn.query_row(
            "INSERT INTO device_request (code_hash, secret_hash, device_name, platform, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
            params![
                auth::token_hash(&normalize_code(code)),
                auth::token_hash(secret),
                name,
                platform,
                now,
                now + REQUEST_TTL_SECS
            ],
            |row| row.get(0),
        )?))
    }

    /// The request a typed code belongs to, while it waits for a decision.
    pub fn open_device_request(
        &self,
        code: &str,
        now: i64,
    ) -> Result<Option<OpenRequest>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT device_name, platform FROM device_request
                 WHERE code_hash = ?1 AND state = 'pending' AND expires_at > ?2",
                params![auth::token_hash(&normalize_code(code)), now],
                |row| {
                    Ok(OpenRequest {
                        device_name: row.get(0)?,
                        platform: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// Approves or denies a waiting request; false when the code is unknown, used or expired.
    pub fn decide_device_request(
        &self,
        code: &str,
        account_id: i64,
        approve: bool,
        now: i64,
    ) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "UPDATE device_request SET state = ?3, account_id = ?2
             WHERE code_hash = ?1 AND state = 'pending' AND expires_at > ?4",
            params![
                auth::token_hash(&normalize_code(code)),
                account_id,
                if approve { "approved" } else { "denied" },
                now
            ],
        )? > 0)
    }

    /// State for the device that holds the secret; an approved request is removed here, so the
    /// token leaves exactly once. A wrong secret looks like an unknown request.
    pub fn poll_device_request(&self, id: i64, secret: &str, now: i64) -> Result<Poll, StoreError> {
        let row: Option<(String, String, Option<i64>, String, String, i64)> = self
            .conn()
            .query_row(
                "SELECT secret_hash, state, account_id, device_name, platform, expires_at
                 FROM device_request WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((hash, state, account, name, platform, expires)) = row else {
            return Ok(Poll::Missing);
        };
        if hash != auth::token_hash(secret) {
            return Ok(Poll::Missing);
        }
        if expires <= now {
            return Ok(Poll::Expired);
        }
        Ok(match (state.as_str(), account) {
            ("approved", Some(account)) => {
                self.conn()
                    .execute("DELETE FROM device_request WHERE id = ?1", [id])?;
                Poll::Approved(account, name, platform)
            }
            ("denied", _) => Poll::Denied,
            _ => Poll::Pending,
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct CreateBody {
    device_name: String,
    platform: String,
}

/// `POST /api/v1/auth/device-requests`: a code to show, a secret to poll with.
pub(crate) async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<CreateBody>,
) -> Result<Response, ApiError> {
    let name = validate_device(&body.device_name, &body.platform)?;
    let code = new_code().map_err(ApiError::internal)?;
    let secret = auth::new_token().map_err(ApiError::internal)?;
    let now = auth::now();
    let id = state
        .with_store(|s| s.create_device_request(name, &body.platform, &code, &secret, now))?
        .map_err(ApiError::internal)?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_requests",
                "too many logins are waiting; try again in a few minutes",
            )
        })?;
    let code = display_code(&code);
    let origin = crate::devices::request_origin(&headers);
    let url = origin.as_ref().map(|o| format!("{o}/link"));
    let complete = origin.map(|o| format!("{o}/link?code={code}"));
    Ok((
        StatusCode::CREATED,
        api::ok(json!({
            "id": id,
            "code": code,
            "secret": secret,
            "verification_url": url,
            "verification_url_complete": complete,
            "expires_in": REQUEST_TTL_SECS,
            "interval": POLL_INTERVAL_SECS,
        })),
    )
        .into_response())
}

/// `GET /api/v1/auth/device-requests/{id}` with the secret in `x-device-secret`.
pub(crate) async fn poll(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let id = api::parse_id(&key)?;
    let secret = headers
        .get(SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(ApiError::not_found)?;
    let now = auth::now();
    // One closure: the store mutex makes collecting and issuing the device one step.
    let answer = state
        .with_store(|s| -> Result<_, StoreError> {
            Ok(match s.poll_device_request(id, secret, now)? {
                Poll::Missing => None,
                Poll::Pending => Some(json!({"state": "pending"})),
                Poll::Denied => Some(json!({"state": "denied"})),
                Poll::Expired => Some(json!({"state": "expired"})),
                Poll::Approved(account, name, platform) => {
                    Some(match s.issue_device(account, &name, &platform, now)? {
                        // The account was disabled after the approval.
                        None => json!({"state": "denied"}),
                        Some((token, device, caller, server_id)) => {
                            let _ = symaira_core_log::default_logger().info(format!(
                                "device login: device {} ({}) issued for account {}",
                                device.id, device.platform, account
                            ));
                            json!({
                                "state": "approved",
                                "token": token,
                                "device": device,
                                "server_id": server_id,
                                "me": crate::server::me_payload(&caller),
                            })
                        }
                    })
                }
            })
        })?
        .map_err(ApiError::internal)?;
    answer
        .map(|body| api::ok(body).into_response())
        .ok_or_else(ApiError::not_found)
}

#[derive(Deserialize)]
pub(crate) struct CodeBody {
    code: String,
}

/// Approving is an account action: a child profile cannot do it (R14).
pub(crate) fn in_child_profile(store: &Store, caller: &Caller) -> Result<bool, StoreError> {
    Ok(store
        .list_profiles(caller.account.id)?
        .iter()
        .any(|p| Some(p.id) == caller.profile && p.is_child))
}

pub(crate) fn too_many_attempts() -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_attempts",
        "too many wrong codes; try again in a few minutes",
    )
}

async fn decide(
    state: AppState,
    caller: Caller,
    code: String,
    approve: bool,
) -> Result<Response, ApiError> {
    let now = auth::now();
    if state
        .with_store(|s| in_child_profile(s, &caller))?
        .map_err(ApiError::internal)?
    {
        return Err(ApiError::forbidden());
    }
    if state.link_failures().blocked(now) {
        return Err(too_many_attempts());
    }
    let done = state
        .with_store(|s| s.decide_device_request(&code, caller.account.id, approve, now))?
        .map_err(ApiError::internal)?;
    if !done {
        if state.link_failures().record(now) {
            let _ = symaira_core_log::default_logger()
                .warn("device login: too many wrong codes, entry paused");
        }
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "device_code_invalid",
            "the code is wrong, used or expired",
        ));
    }
    Ok(api::ok(json!({"state": if approve { "approved" } else { "denied" }})).into_response())
}

/// `POST /api/v1/auth/device-requests/approve` {code}: web session of the account that gets the device.
pub(crate) async fn approve(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<CodeBody>,
) -> Result<Response, ApiError> {
    decide(state, caller, body.code, true).await
}

/// `POST /api/v1/auth/device-requests/deny` {code}
pub(crate) async fn deny(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    JsonBody(body): JsonBody<CodeBody>,
) -> Result<Response, ApiError> {
    decide(state, caller, body.code, false).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{CODE_FAILURE_LIMIT, TOKEN_PREFIX};
    use crate::server::testing::{owner_token, request, send, state};
    use axum::Router;
    use serde_json::Value;

    const REQ: &str = "/api/v1/auth/device-requests";

    async fn ask(app: &Router) -> Value {
        let mut req = request(
            "POST",
            REQ,
            None,
            json!({"device_name": "Wohnzimmer", "platform": "tvos"}),
        );
        req.headers_mut()
            .insert("host", "192.168.1.10:8484".parse().unwrap());
        let (status, body) = send(app, req).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }

    async fn poll_with(app: &Router, created: &Value, secret: &str) -> (StatusCode, Value) {
        let mut req = request(
            "GET",
            &format!("{REQ}/{}", created["id"]),
            None,
            Value::Null,
        );
        req.headers_mut()
            .insert(SECRET_HEADER, secret.parse().unwrap());
        send(app, req).await
    }

    async fn decide_as(app: &Router, token: &str, what: &str, code: &str) -> (StatusCode, Value) {
        send(
            app,
            request(
                "POST",
                &format!("{REQ}/{what}"),
                Some(token),
                json!({"code": code}),
            ),
        )
        .await
    }

    #[tokio::test]
    async fn creating_gives_code_secret_and_links() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let created = ask(&app).await;
        let code = created["code"].as_str().unwrap();
        assert_eq!(code.len(), 9, "ABCD-EFGH");
        assert_eq!(code.as_bytes()[4], b'-');
        assert_eq!(created["verification_url"], "http://192.168.1.10:8484/link");
        assert_eq!(
            created["verification_url_complete"],
            format!("http://192.168.1.10:8484/link?code={code}")
        );
        assert_eq!(created["expires_in"], 600);
        assert_eq!(created["interval"], 3);
        // Only hashes rest in the database.
        let secret = created["secret"].as_str().unwrap().to_owned();
        let dump: String = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT code_hash || secret_hash FROM device_request",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap()
            .unwrap();
        assert!(!dump.contains(&secret) && !dump.contains(&normalize_code(code)));

        for bad in [
            json!({"device_name": "", "platform": "tvos"}),
            json!({"device_name": "x", "platform": "windows"}),
        ] {
            let (status, _) = send(&app, request("POST", REQ, None, bad)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn approval_hands_out_the_token_exactly_once() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let created = ask(&app).await;
        let secret = created["secret"].as_str().unwrap().to_owned();
        let code = created["code"].as_str().unwrap().to_lowercase();

        let (status, body) = poll_with(&app, &created, &secret).await;
        assert_eq!(
            (status, &body["state"]),
            (StatusCode::OK, &json!("pending"))
        );
        // Wrong or missing secret looks like an unknown request.
        assert_eq!(
            poll_with(&app, &created, "nope").await.0,
            StatusCode::NOT_FOUND
        );
        let (status, _) = send(
            &app,
            request(
                "GET",
                &format!("{REQ}/{}", created["id"]),
                None,
                Value::Null,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, body) = decide_as(&app, &owner, "approve", &code).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // A decided code cannot be decided again.
        assert_eq!(
            decide_as(&app, &owner, "deny", &code).await.0,
            StatusCode::NOT_FOUND
        );

        let (status, body) = poll_with(&app, &created, &secret).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "approved");
        let token = body["token"].as_str().unwrap().to_owned();
        assert!(token.starts_with(TOKEN_PREFIX));
        assert_eq!(body["device"]["name"], "Wohnzimmer");
        assert_eq!(body["device"]["platform"], "tvos");
        assert_eq!(body["me"]["account"]["name"], "Daniel");
        assert!(body["server_id"].is_string());
        // Second poll: gone.
        assert_eq!(
            poll_with(&app, &created, &secret).await.0,
            StatusCode::NOT_FOUND
        );

        // The token is a device token: it may use device routes, nothing else (D34).
        let (status, me) = send(
            &app,
            request("GET", "/api/v1/me", Some(&token), Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(me["account"]["name"], "Daniel");
        let (status, body) = send(
            &app,
            request("GET", "/api/v1/settings", Some(&token), Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "device_not_allowed");
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/me/devices", Some(&owner), Value::Null),
        )
        .await;
        assert_eq!(list["devices"][0]["name"], "Wohnzimmer");
    }

    #[tokio::test]
    async fn denied_and_expired_requests_say_so() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let denied = ask(&app).await;
        let secret = denied["secret"].as_str().unwrap().to_owned();
        let (status, _) = decide_as(&app, &owner, "deny", denied["code"].as_str().unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        let (_, body) = poll_with(&app, &denied, &secret).await;
        assert_eq!(body["state"], "denied");
        assert!(body.get("token").is_none());

        // Expiry: the code stops working and the poll says expired; the row goes with the next request.
        let waiting = ask(&app).await;
        let code = waiting["code"].as_str().unwrap().to_owned();
        state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE device_request SET expires_at = ?1",
                    [auth::now() - 1],
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            decide_as(&app, &owner, "approve", &code).await.0,
            StatusCode::NOT_FOUND
        );
        let (status, body) = poll_with(&app, &waiting, waiting["secret"].as_str().unwrap()).await;
        assert_eq!(
            (status, &body["state"]),
            (StatusCode::OK, &json!("expired"))
        );
        ask(&app).await;
        assert_eq!(
            poll_with(&app, &waiting, waiting["secret"].as_str().unwrap())
                .await
                .0,
            StatusCode::NOT_FOUND,
            "expired rows are removed lazily"
        );
    }

    #[tokio::test]
    async fn only_a_web_session_approves_and_children_cannot() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let created = ask(&app).await;
        let code = created["code"].as_str().unwrap().to_owned();

        // No session, agent key and device token: nothing.
        let (status, _) = send(
            &app,
            request(
                "POST",
                &format!("{REQ}/approve"),
                None,
                json!({"code": code}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (_, agent) = state
            .with_store(|s| s.create_agent_key(1, "tv"))
            .unwrap()
            .unwrap()
            .unwrap();
        let (status, body) = decide_as(&app, &agent, "approve", &code).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "agent_not_allowed");
        let device_token = format!("{TOKEN_PREFIX}{}", auth::new_token().unwrap());
        state
            .with_store(|s| s.create_device(1, "Mac", "macos", &device_token, auth::now()))
            .unwrap()
            .unwrap();
        for what in ["approve", "deny"] {
            let (status, body) = decide_as(&app, &device_token, what, &code).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{what}");
            assert_eq!(body["error"]["code"], "device_not_allowed");
        }
        assert!(
            state
                .with_store(|s| s.open_device_request(&code, auth::now()))
                .unwrap()
                .unwrap()
                .is_some(),
            "still waiting"
        );

        // The kids profile of the account may not approve; the adult profile may.
        let (_, adult) = send(
            &app,
            request("GET", "/api/v1/profiles", Some(&owner), Value::Null),
        )
        .await;
        let adult = adult["profiles"][0]["id"].as_i64().unwrap();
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
        let kid = kid["id"].as_i64().unwrap();
        let switch = |id: i64| format!("/api/v1/profiles/{id}/switch");
        send(&app, request("POST", &switch(kid), Some(&owner), json!({}))).await;
        let (status, _) = decide_as(&app, &owner, "approve", &code).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "child profile");
        let (status, _) = crate::server::testing::page(&app, "/link", Some(&owner)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "page for a child profile");
        send(
            &app,
            request(
                "POST",
                &switch(adult),
                Some(&owner),
                json!({"password": "geheim123"}),
            ),
        )
        .await;
        assert_eq!(
            decide_as(&app, &owner, "approve", &code).await.0,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn wrong_codes_pause_entry() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let created = ask(&app).await;
        for _ in 0..CODE_FAILURE_LIMIT {
            let (status, body) = decide_as(&app, &owner, "approve", "ZZZZ-ZZZZ").await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["error"]["code"], "device_code_invalid");
        }
        let (status, body) =
            decide_as(&app, &owner, "approve", created["code"].as_str().unwrap()).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body["error"]["code"], "too_many_attempts");
        // The page is paused too, and pairing by code is a separate counter.
        let (status, _) =
            crate::server::testing::page(&app, "/link?code=ZZZZ-ZZZZ", Some(&owner)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(!state.pairing_failures().blocked(auth::now()));
    }

    #[tokio::test]
    async fn too_many_open_requests_are_refused() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let now = auth::now();
        state
            .with_store(|s| {
                for i in 0..MAX_OPEN_REQUESTS {
                    s.create_device_request("t", "tvos", &format!("{i:08}"), "s", now)
                        .unwrap();
                }
            })
            .unwrap();
        let (status, body) = send(
            &app,
            request(
                "POST",
                REQ,
                None,
                json!({"device_name": "x", "platform": "tvos"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body["error"]["code"], "too_many_requests");
    }

    #[tokio::test]
    async fn link_page_shows_device_and_account_then_the_result() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let created = ask(&app).await;
        let code = created["code"].as_str().unwrap();

        let (status, text) = crate::server::testing::page(&app, "/link", None).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(text, "/login?next=/link");
        let (status, text) =
            crate::server::testing::page(&app, &format!("/link?code={code}"), Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains("Wohnzimmer") && text.contains("tvOS") && text.contains("Daniel"));
        assert!(text.contains("/api/v1/auth/device-requests/approve"));
        let (status, text) =
            crate::server::testing::page(&app, "/link?code=ZZZZ-ZZZZ", Some(&owner)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(text.contains("name=\"code\""), "entry form again");
        let (status, _) =
            crate::server::testing::page(&app, "/link?result=approved", Some(&owner)).await;
        assert_eq!(status, StatusCode::OK);
    }
}
