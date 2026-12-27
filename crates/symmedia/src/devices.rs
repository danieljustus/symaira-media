//! Paired app devices (M3 phase 2, R44, D34). An app pairs with name and password (same rules as
//! the web sign-in, including the second factor) or with a one-time code from the web, and gets
//! a long-lived device token. Device tokens watch, request and manage their own account; all
//! management stays in the web (D34), like agent keys only propose (ADR 0003).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounts::{self, Caller};
use crate::api::{self, ApiError, JsonBody};
use crate::auth;
use crate::server::AppState;
use crate::store::{Store, StoreError};

/// Prefix that tells device tokens apart in logs and secret scanners.
pub const TOKEN_PREFIX: &str = "smd_";
/// A device stays signed in while it is used at least once a year.
pub const DEVICE_TTL_SECS: i64 = 365 * 24 * 3600;
/// Pairing codes are valid for five minutes (04a, module `discovery`).
pub const CODE_TTL_SECS: i64 = 300;
/// Wrong codes allowed per window before all open codes are dropped and pairing by code pauses.
pub const CODE_FAILURE_LIMIT: usize = 10;
pub const CODE_FAILURE_WINDOW_SECS: i64 = 300;
pub const PLATFORMS: &[&str] = &["macos", "ios", "ipados", "tvos"];

/// Crockford base32: no I, L, O, U; codes are typed by hand.
const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LEN: usize = 8;

/// Routes a device token may use besides public ones: watching, requesting, the own profiles,
/// signing out and deleting the own account (R54). Everything else answers 403 (D34).
pub const DEVICE_ROUTES: &[(&str, &str)] = &[
    ("GET", "/api/v1/me"),
    // Only `share_views` (D101); `selfservice::update_me` refuses the web's settings (#49).
    ("PATCH", "/api/v1/me"),
    ("DELETE", "/api/v1/me"),
    ("POST", "/api/v1/auth/logout"),
    ("GET", "/api/v1/profiles"),
    // Everyone sets up their own profiles in the app, within `profiles.manage` (D110); changing
    // and deleting them stays in the web.
    ("POST", "/api/v1/profiles"),
    ("POST", "/api/v1/profiles/{key}/switch"),
    ("GET", "/api/v1/titles"),
    ("GET", "/api/v1/titles/{key}"),
    ("GET", "/api/v1/people/{qid}/photo"),
    ("GET", "/api/v1/people/{qid}/titles"),
    ("GET", "/api/v1/titles/{key}/artwork/{kind}"),
    // Needs `library.delete` on top; the app shows it only to accounts that have it.
    ("POST", "/api/v1/titles/{key}/remove"),
    ("GET", "/api/v1/continue"),
    ("DELETE", "/api/v1/continue/{key}"),
    ("PUT", "/api/v1/files/{key}/watched"),
    ("DELETE", "/api/v1/files/{key}/watched"),
    ("POST", "/api/v1/playback"),
    ("DELETE", "/api/v1/playback/{key}"),
    ("PUT", "/api/v1/progress"),
    ("POST", "/api/v1/together"),
    ("DELETE", "/api/v1/together/{key}"),
    ("GET", "/api/v1/together/current"),
    ("POST", "/api/v1/watch-sessions"),
    ("POST", "/api/v1/watch-sessions/{key}/join"),
    ("GET", "/api/v1/watch-sessions/{key}"),
    ("PUT", "/api/v1/watch-sessions/{key}"),
    ("DELETE", "/api/v1/watch-sessions/{key}"),
    ("POST", "/api/v1/watch-sessions/{key}/guests"),
    ("GET", "/api/v1/watch-sessions/{key}/invite"),
    ("GET", "/api/v1/foreign-views"),
    ("POST", "/api/v1/foreign-views/{key}/resume"),
    ("POST", "/api/v1/files/{key}/open"),
    ("GET", "/api/v1/titles/{key}/reading"),
    ("PUT", "/api/v1/titles/{key}/reading"),
    // Marks, notes and bookmarks sync between the devices; adding a book sends the file (D91).
    ("GET", "/api/v1/titles/{key}/annotations"),
    ("PUT", "/api/v1/titles/{key}/annotations/{uuid}"),
    ("POST", "/api/v1/books"),
    // A cover for a book the app added (D91).
    ("PUT", "/api/v1/books/{key}/cover"),
    ("GET", "/api/v1/history"),
    ("PUT", "/api/v1/titles/{key}/stars"),
    ("DELETE", "/api/v1/titles/{key}/stars"),
    ("PUT", "/api/v1/titles/{key}/review"),
    ("GET", "/api/v1/watchlist"),
    ("PUT", "/api/v1/watchlist/{key}"),
    ("DELETE", "/api/v1/watchlist/{key}"),
    ("GET", "/api/v1/tonight"),
    ("GET", "/api/v1/areas/{key}"),
    ("POST", "/api/v1/history/imports"),
    ("GET", "/api/v1/history/providers"),
    ("GET", "/api/v1/history/unmatched"),
    ("POST", "/api/v1/history/unmatched/{key}/match"),
    ("POST", "/api/v1/history/manual"),
    ("DELETE", "/api/v1/history/manual/{key}"),
    ("GET", "/api/v1/discover"),
    ("GET", "/api/v1/discover/artwork/{kind}/{key}"),
    ("GET", "/api/v1/discover/facts"),
    ("GET", "/api/v1/trailer"),
    // The seasons and episodes a series request can pick from (TestFlight feedback
    // AL1zEqdri9XqtSJ7Fcw0LE8: without it the app's sheet said the account may not).
    ("GET", "/api/v1/series/{key}/episodes"),
    ("GET", "/api/v1/wanted"),
    ("POST", "/api/v1/wanted"),
    // Watch now (D108): wishing without approval plus "keep" and "remove" for the own wish.
    ("POST", "/api/v1/watch-now"),
    ("GET", "/api/v1/watch-now/{key}"),
    ("POST", "/api/v1/watch-now/{key}/keep"),
    ("DELETE", "/api/v1/watch-now/{key}"),
    ("GET", "/api/v1/requests"),
    ("GET", "/api/v1/activity"),
    // The owner's apps name a service that needs a look; keys stay in the web (D103, D34).
    ("GET", "/api/v1/services"),
];

pub fn device_may_use(method: &str, route: &str) -> bool {
    DEVICE_ROUTES
        .iter()
        .any(|(m, r)| *m == method && *r == route)
}

#[derive(Clone, Debug, Serialize)]
pub struct Device {
    pub id: i64,
    pub name: String,
    pub platform: String,
    pub created_at: i64,
    pub last_seen_at: i64,
}

/// Normalizes a typed code: case, spaces and dashes do not matter, O reads as 0, I and L as 1.
pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect()
}

pub(crate) fn random_code(len: usize) -> Result<String, StoreError> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).map_err(|e| StoreError::Key(format!("random source: {e}")))?;
    // 256 is a multiple of 32: the low five bits are uniform.
    Ok(bytes
        .into_iter()
        .map(|b| CODE_ALPHABET[usize::from(b & 31)] as char)
        .collect())
}

pub(crate) fn new_code() -> Result<String, StoreError> {
    random_code(CODE_LEN)
}

/// `ABCD-EFGH` for display.
pub fn display_code(code: &str) -> String {
    let (a, b) = code.split_at(code.len() / 2);
    format!("{a}-{b}")
}

impl Store {
    /// A fresh one-time code for the account; returns the code and its expiry.
    pub fn create_pairing_code(
        &self,
        account_id: i64,
        now: i64,
    ) -> Result<(String, i64), StoreError> {
        self.conn()
            .execute("DELETE FROM pairing_code WHERE expires_at <= ?1", [now])?;
        let code = new_code()?;
        let expires = now + CODE_TTL_SECS;
        self.conn().execute(
            "INSERT INTO pairing_code (code_hash, account_id, expires_at) VALUES (?1, ?2, ?3)",
            params![auth::token_hash(&code), account_id, expires],
        )?;
        Ok((code, expires))
    }

    /// Uses up a code; returns its account when it was valid.
    pub fn redeem_pairing_code(&self, code: &str, now: i64) -> Result<Option<i64>, StoreError> {
        let hash = auth::token_hash(&normalize_code(code));
        let account: Option<(i64, i64)> = self
            .conn()
            .query_row(
                "DELETE FROM pairing_code WHERE code_hash = ?1 RETURNING account_id, expires_at",
                [hash],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(account
            .filter(|(_, expires)| *expires > now)
            .map(|(id, _)| id))
    }

    pub fn clear_pairing_codes(&self) -> Result<usize, StoreError> {
        Ok(self.conn().execute("DELETE FROM pairing_code", [])?)
    }

    /// Registers a device and its session token.
    pub fn create_device(
        &self,
        account_id: i64,
        name: &str,
        platform: &str,
        token: &str,
        now: i64,
    ) -> Result<Device, StoreError> {
        let profile: Option<i64> = self
            .conn()
            .query_row(
                "SELECT id FROM profile WHERE account_id = ?1 ORDER BY id LIMIT 1",
                [account_id],
                |row| row.get(0),
            )
            .optional()?;
        let id = self.conn().query_row(
            "INSERT INTO device (account_id, name, platform, created_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?4) RETURNING id",
            params![account_id, name, platform, now],
            |row| row.get(0),
        )?;
        self.conn().execute(
            "INSERT INTO session (token_hash, account_id, profile_id, created_at, expires_at, device_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![auth::token_hash(token), account_id, profile, now, now + DEVICE_TTL_SECS, id],
        )?;
        Ok(Device {
            id,
            name: name.to_owned(),
            platform: platform.to_owned(),
            created_at: now,
            last_seen_at: now,
        })
    }

    /// Registers a device with a fresh `smd_` token for the account. `None` (and no device) when
    /// the account cannot sign in, e.g. disabled or expired since the code was made.
    pub fn issue_device(
        &self,
        account_id: i64,
        name: &str,
        platform: &str,
        now: i64,
    ) -> Result<Option<(String, Device, Caller, String)>, StoreError> {
        let token = format!(
            "{TOKEN_PREFIX}{}",
            auth::new_token().map_err(|e| StoreError::Key(e.to_string()))?
        );
        let device = self.create_device(account_id, name, platform, &token, now)?;
        let Some(caller) = self.caller_for_token(&token, now)? else {
            self.delete_device(account_id, device.id)?;
            return Ok(None);
        };
        Ok(Some((token, device, caller, self.server_id()?)))
    }

    pub fn devices(&self, account_id: i64) -> Result<Vec<Device>, StoreError> {
        let mut statement = self.conn().prepare(
            "SELECT id, name, platform, created_at, last_seen_at FROM device
             WHERE account_id = ?1 ORDER BY last_seen_at DESC, id DESC",
        )?;
        let rows = statement.query_map([account_id], |row| {
            Ok(Device {
                id: row.get(0)?,
                name: row.get(1)?,
                platform: row.get(2)?,
                created_at: row.get(3)?,
                last_seen_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Removes the device and with it its session.
    pub fn delete_device(&self, account_id: i64, id: i64) -> Result<bool, StoreError> {
        Ok(self.conn().execute(
            "DELETE FROM device WHERE id = ?1 AND account_id = ?2",
            params![id, account_id],
        )? > 0)
    }

    /// Marks the device as seen and extends its session, at most once an hour.
    pub fn touch_device(&self, id: i64, now: i64) -> Result<(), StoreError> {
        let changed = self.conn().execute(
            "UPDATE device SET last_seen_at = ?2 WHERE id = ?1 AND last_seen_at <= ?2 - 3600",
            params![id, now],
        )?;
        if changed > 0 {
            self.conn().execute(
                "UPDATE session SET expires_at = ?2 WHERE device_id = ?1",
                params![id, now + DEVICE_TTL_SECS],
            )?;
        }
        Ok(())
    }
}

/// Wrong pairing codes in the last window (process memory; a restart forgets them, but every
/// open code is gone by then or soon after, `CODE_TTL_SECS`).
#[derive(Default)]
pub struct CodeFailures(Mutex<VecDeque<i64>>);

impl CodeFailures {
    pub(crate) fn blocked(&self, now: i64) -> bool {
        let mut times = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while times
            .front()
            .is_some_and(|t| *t <= now - CODE_FAILURE_WINDOW_SECS)
        {
            times.pop_front();
        }
        times.len() >= CODE_FAILURE_LIMIT
    }

    /// Records a failure; true when this one reached the limit.
    pub(crate) fn record(&self, now: i64) -> bool {
        let mut times = self.0.lock().unwrap_or_else(|e| e.into_inner());
        times.push_back(now);
        times.len() == CODE_FAILURE_LIMIT
    }
}

/// Tries to leave a child profile with a PIN or the password (D22): like at the sign-in
/// ([`accounts::MAX_FAILED_LOGINS`]) ten wrong ones in a quarter of an hour are enough. Counted
/// per session: a child has no way to a new one, and guessing on its device must not lock the
/// others of the account.
#[derive(Default)]
pub struct UnlockAttempts(Mutex<HashMap<String, VecDeque<i64>>>);

impl UnlockAttempts {
    /// Counts a try before it is checked, so tries that arrive at once count too; false when
    /// there were too many.
    pub(crate) fn take(&self, session: &str, now: i64) -> bool {
        let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, times| {
            times.retain(|t| *t > now - accounts::LOCK_SECS);
            !times.is_empty()
        });
        let times = sessions.entry(auth::token_hash(session)).or_default();
        if times.len() >= accounts::MAX_FAILED_LOGINS as usize {
            return false;
        }
        times.push_back(now);
        true
    }

    pub(crate) fn clear(&self, session: &str) {
        let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        sessions.remove(&auth::token_hash(session));
    }
}

/// `http(s)://host[:port]` as the browser sees this server, for links into the app.
pub fn request_origin(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(axum::http::header::HOST)?.to_str().ok()?;
    if host.is_empty() || host.contains(['/', '@', ' ', '?', '#']) {
        return None;
    }
    let https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"));
    Some(format!("{}://{host}", if https { "https" } else { "http" }))
}

/// `symmedia://<action>?server=...&<params>` (D74).
pub fn app_link(action: &str, origin: &str, params: &[(&str, &str)]) -> String {
    let mut link = format!(
        "symmedia://{action}?server={}",
        crate::access::encode_component(origin)
    );
    for (key, value) in params {
        link.push_str(&format!(
            "&{key}={}",
            crate::access::encode_component(value)
        ));
    }
    link
}

/// Trimmed device name after the checks every way of getting a device token shares.
pub(crate) fn validate_device<'a>(name: &'a str, platform: &str) -> Result<&'a str, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "device_name must have 1 to 64 characters",
        ));
    }
    if !PLATFORMS.contains(&platform) {
        return Err(ApiError::invalid(
            "platform must be macos, ios, ipados or tvos",
        ));
    }
    Ok(name)
}

#[derive(Deserialize)]
pub(crate) struct PairRequest {
    device_name: String,
    platform: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    totp: Option<String>,
}

/// `POST /api/v1/auth/pair`: one-time code or name and password; answers with the device token.
pub(crate) async fn pair(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<PairRequest>,
) -> Result<Response, ApiError> {
    let device_name = validate_device(&body.device_name, &body.platform)?;
    let now = auth::now();
    let account_id = match (&body.code, &body.name, &body.password) {
        (Some(code), None, None) => {
            if state.pairing_failures().blocked(now) {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too_many_attempts",
                    "too many wrong codes; create a new code in the web in a few minutes",
                ));
            }
            match state
                .with_store(|s| s.redeem_pairing_code(code, now))?
                .map_err(ApiError::internal)?
            {
                Some(id) => id,
                None => {
                    if state.pairing_failures().record(now) {
                        state
                            .with_store(|s| s.clear_pairing_codes())?
                            .map_err(ApiError::internal)?;
                        let _ = symaira_core_log::default_logger()
                            .warn("pairing: too many wrong codes, open codes dropped");
                    }
                    return Err(ApiError::new(
                        StatusCode::UNAUTHORIZED,
                        "pairing_code_invalid",
                        "the code is wrong, used or expired",
                    ));
                }
            }
        }
        (None, Some(name), Some(password)) => {
            let credentials = crate::server::Credentials {
                name: name.clone(),
                password: password.clone(),
                totp: body.totp.clone(),
            };
            crate::server::verify_credentials(&state, &credentials)
                .await?
                .id
        }
        _ => {
            return Err(ApiError::invalid("send either code, or name and password"));
        }
    };
    // A disabled or expired account cannot pair, also not with a code made before.
    let Some((token, device, caller, server_id)) = state
        .with_store(|s| s.issue_device(account_id, device_name, &body.platform, now))?
        .map_err(ApiError::internal)?
    else {
        return Err(ApiError::unauthenticated());
    };
    let _ = symaira_core_log::default_logger().info(format!(
        "pairing: device {} ({}) paired for account {}",
        device.id, device.platform, account_id
    ));
    Ok((
        StatusCode::CREATED,
        api::ok(json!({
            "token": token,
            "device": device,
            "server_id": server_id,
            "me": crate::server::me_payload(&caller),
        })),
    )
        .into_response())
}

/// `POST /api/v1/me/pairing-codes`: a one-time code plus app link and QR for the signed-in person.
pub(crate) async fn create_code(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now = auth::now();
    let (code, expires_at, server_id) = state
        .with_store(|s| -> Result<_, StoreError> {
            let (code, expires) = s.create_pairing_code(caller.account.id, now)?;
            Ok((code, expires, s.server_id()?))
        })?
        .map_err(ApiError::internal)?;
    let link = request_origin(&headers)
        .map(|origin| app_link("pair", &origin, &[("id", &server_id), ("code", &code)]));
    let qr = link.as_deref().and_then(crate::qr::svg_data_url);
    Ok((
        StatusCode::CREATED,
        api::ok(json!({
            "code": display_code(&code),
            "expires_at": expires_at,
            "link": link,
            "qr": qr,
        })),
    )
        .into_response())
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let devices = state
        .with_store(|s| s.devices(caller.account.id))?
        .map_err(ApiError::internal)?;
    Ok(api::ok(json!({ "devices": devices })))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = api::parse_id(&key)?;
    if state
        .with_store(|s| s.delete_device(caller.account.id, id))?
        .map_err(ApiError::internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::testing::{owner_token, request, send, state};
    use axum::Router;

    async fn pair_with(app: &Router, body: Value) -> (StatusCode, Value) {
        send(app, request("POST", "/api/v1/auth/pair", None, body)).await
    }

    fn by_password() -> Value {
        json!({"device_name": "MacBook", "platform": "macos", "name": "Daniel", "password": "geheim123"})
    }

    async fn web_code(app: &Router, owner: &str) -> Value {
        let mut req = request("POST", "/api/v1/me/pairing-codes", Some(owner), json!(null));
        req.headers_mut()
            .insert("host", "192.168.1.10:8484".parse().unwrap());
        let (status, body) = send(app, req).await;
        assert_eq!(status, StatusCode::CREATED);
        body
    }

    /// Every `/api/v1` call in the app's package as (methods, path); a path that is not written
    /// next to its method has none.
    fn app_calls() -> Vec<(Vec<&'static str>, String)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apple/Sources/SymmediaKit");
        let mut calls = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            // The demo answers from the app itself.
            if path.extension().is_none_or(|e| e != "swift")
                || path.file_name().is_some_and(|n| n == "DemoService.swift")
            {
                continue;
            }
            let text = std::fs::read_to_string(path).unwrap();
            for (at, _) in text.match_indices("\"/api/v1/") {
                let literal = text[at + 1..].split('"').next().unwrap();
                let line = text[..at].trim_end();
                let line = &line[line.len().saturating_sub(40)..];
                let methods = if line.ends_with(".get(") {
                    vec!["GET"]
                } else if line.ends_with(".put(") {
                    vec!["PUT"]
                } else if line.ends_with(".upload(") {
                    vec!["POST"]
                } else {
                    // `send("POST", ` or `send(listed ? "PUT" : "DELETE", `.
                    let arguments = line.rsplit("send(").next().unwrap();
                    ["GET", "POST", "PUT", "PATCH", "DELETE"]
                        .into_iter()
                        .filter(|m| line.contains("send(") && arguments.contains(m))
                        .collect()
                };
                calls.push((methods, literal.to_owned()));
            }
        }
        calls
    }

    #[test]
    fn tries_to_unlock_count_per_session_and_come_back() {
        let tries = UnlockAttempts::default();
        assert!((0..10).all(|_| tries.take("tv", 1000)));
        assert!(!tries.take("tv", 999 + accounts::LOCK_SECS));
        assert!(tries.take("phone", 1000));
        assert!(tries.take("tv", 1000 + accounts::LOCK_SECS));
        assert_eq!(tries.0.lock().unwrap().len(), 1, "old ones go");
    }

    /// The app cannot call a route its device token is refused for (#49).
    #[test]
    fn the_app_calls_only_routes_a_device_may_use() {
        let fits = |route: &str, path: &str| {
            let (route, path): (Vec<_>, Vec<_>) =
                (route.split('/').collect(), path.split('/').collect());
            route.len() == path.len()
                && route
                    .iter()
                    .zip(&path)
                    .all(|(r, p)| r == p || (r.starts_with('{') && p.starts_with("\\(")))
        };
        let open = |method: Option<&str>, path: &str| {
            crate::access::ROUTES.iter().any(|(m, route, access)| {
                method.is_none_or(|method| method == *m)
                    && fits(route, path)
                    && (*access == crate::access::Access::Public || device_may_use(m, route))
            })
        };
        let calls = app_calls();
        assert!(calls.len() > 50, "found only {} calls", calls.len());
        let methods = calls.iter().filter(|(m, _)| !m.is_empty()).count();
        assert!(methods + 5 > calls.len(), "too many calls without a method");
        for (methods, path) in calls {
            if methods.is_empty() {
                assert!(open(None, &path), "{path} is not open to devices");
            }
            for method in methods {
                assert!(
                    open(Some(method), &path),
                    "{method} {path} is not open to devices"
                );
            }
        }
    }

    /// The sharing switch works from the app (D101); the web's settings stay in the web (#49).
    #[tokio::test]
    async fn a_device_changes_only_share_views_of_its_account() {
        let (_dir, state) = state();
        let app = crate::server::router(state);
        let owner = owner_token(&app).await;
        let (_, paired) = pair_with(&app, by_password()).await;
        let device = paired["token"].as_str().unwrap();
        let patch = |token: &str, body: Value| {
            let (app, req) = (
                app.clone(),
                request("PATCH", "/api/v1/me", Some(token), body),
            );
            async move { send(&app, req).await }
        };
        for on in [true, false, true] {
            let (status, body) = patch(device, json!({ "share_views": on })).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
            let (_, list) = send(
                &app,
                request("GET", "/api/v1/profiles", Some(device), json!(null)),
            )
            .await;
            assert_eq!(list["profiles"][0]["share_views"], on, "{list}");
        }
        for body in [
            json!({"advanced_ui": true}),
            json!({"history_visible_to_admin": true}),
            json!({"share_views": false, "advanced_ui": true}),
        ] {
            let (status, answer) = patch(device, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(answer["error"]["code"], "device_not_allowed");
        }
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/profiles", Some(device), json!(null)),
        )
        .await;
        assert_eq!(
            list["profiles"][0]["share_views"], true,
            "a refused call changes nothing"
        );
        let (status, _) = patch(&owner, json!({"advanced_ui": true})).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "the web still may");
    }

    #[test]
    fn codes_are_crockford_and_forgiving() {
        let code = new_code().unwrap();
        assert_eq!(code.len(), CODE_LEN);
        assert!(code.bytes().all(|b| CODE_ALPHABET.contains(&b)));
        assert_eq!(normalize_code(" abcd-efgo "), "ABCDEFG0");
        assert_eq!(normalize_code("il"), "11");
        assert_eq!(display_code("ABCDEFGH"), "ABCD-EFGH");
    }

    #[test]
    fn app_links_encode_the_server() {
        assert_eq!(
            app_link("pair", "http://192.168.1.10:8484", &[("code", "AB12")]),
            "symmedia://pair?server=http%3A//192.168.1.10%3A8484&code=AB12"
        );
        let mut headers = HeaderMap::new();
        headers.insert("host", "media.example.org".parse().unwrap());
        assert_eq!(
            request_origin(&headers).unwrap(),
            "http://media.example.org"
        );
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(
            request_origin(&headers).unwrap(),
            "https://media.example.org"
        );
        headers.insert("host", "evil/x".parse().unwrap());
        assert_eq!(request_origin(&headers), None);
    }

    #[tokio::test]
    async fn pair_by_password_gives_a_device_token_limited_to_watching() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let (status, body) = pair_with(&app, by_password()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let token = body["token"].as_str().unwrap().to_owned();
        assert!(token.starts_with(TOKEN_PREFIX));
        assert_eq!(body["device"]["platform"], "macos");
        assert_eq!(body["me"]["account"]["name"], "Daniel");
        assert_eq!(
            body["server_id"],
            state.with_store(|s| s.server_id()).unwrap().unwrap()
        );

        let (status, _) = send(
            &app,
            request("GET", "/api/v1/titles", Some(&token), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // The owner's device reads which service needs a look, but never the settings (D103).
        let (status, body) = send(
            &app,
            request("GET", "/api/v1/services", Some(&token), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["services"][0]["id"], "tmdb");
        // A new profile from the app (D110), with the account's `profiles.manage`.
        let (status, body) = send(
            &app,
            request(
                "POST",
                "/api/v1/profiles",
                Some(&token),
                json!({"name": "Ada", "is_child": true, "max_age": 6}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/profiles", Some(&token), json!(null)),
        )
        .await;
        assert!(
            list["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "Ada" && p["is_child"] == true)
        );
        // The owner may manage, the owner's device may not (D34).
        for (method, uri) in [
            ("DELETE", "/api/v1/profiles/1"),
            ("GET", "/api/v1/settings"),
            ("POST", "/api/v1/me/pairing-codes"),
            ("GET", "/api/v1/me/devices"),
            ("POST", "/api/v1/requests/1/approve"),
            ("GET", "/api/v1/queue"),
        ] {
            let (status, body) = send(&app, request(method, uri, Some(&token), json!({}))).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
            assert_eq!(body["error"]["code"], "device_not_allowed");
        }
        let (status, _) = send(
            &app,
            request("GET", "/api/v1/settings", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (_, list) = send(
            &app,
            request("GET", "/api/v1/me/devices", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(list["devices"][0]["name"], "MacBook");

        let mut wrong = by_password();
        wrong["password"] = json!("falsch123");
        let (status, body) = pair_with(&app, wrong).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "unauthenticated");
        let mut bad = by_password();
        bad["platform"] = json!("windows");
        assert_eq!(pair_with(&app, bad).await.0, StatusCode::BAD_REQUEST);
        let mut both = by_password();
        both["code"] = json!("ABCDEFGH");
        assert_eq!(pair_with(&app, both).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn codes_work_once_and_expire() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let created = web_code(&app, &owner).await;
        let code = created["code"].as_str().unwrap().to_owned();
        assert_eq!(code.len(), 9, "ABCD-EFGH");
        let link = created["link"].as_str().unwrap();
        assert!(link.starts_with("symmedia://pair?server=http%3A//192.168.1.10%3A8484&id="));
        assert!(link.ends_with(&format!("&code={}", normalize_code(&code))));
        assert!(
            created["qr"]
                .as_str()
                .unwrap()
                .starts_with("data:image/svg+xml,")
        );

        let typed = json!({"device_name": "Mac", "platform": "macos", "code": code.to_lowercase()});
        let (status, body) = pair_with(&app, typed.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = pair_with(&app, typed).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "pairing_code_invalid");

        let now = auth::now();
        let (late, _) = state
            .with_store(|s| s.create_pairing_code(1, now))
            .unwrap()
            .unwrap();
        let redeemed = state
            .with_store(|s| s.redeem_pairing_code(&late, now + CODE_TTL_SECS))
            .unwrap()
            .unwrap();
        assert_eq!(redeemed, None, "expired");
    }

    #[tokio::test]
    async fn guessing_codes_drops_open_codes_and_pauses() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let code = web_code(&app, &owner).await["code"]
            .as_str()
            .unwrap()
            .to_owned();
        for _ in 0..CODE_FAILURE_LIMIT {
            let guess = json!({"device_name": "x", "platform": "ios", "code": "ZZZZ-ZZZZ"});
            assert_eq!(pair_with(&app, guess).await.0, StatusCode::UNAUTHORIZED);
        }
        let real = json!({"device_name": "x", "platform": "ios", "code": code});
        let (status, body) = pair_with(&app, real).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body["error"]["code"], "too_many_attempts");
        let open: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM pairing_code", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(open, 0, "open codes dropped at the limit");
        // Pairing by password is not affected.
        assert_eq!(pair_with(&app, by_password()).await.0, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn removing_a_device_or_signing_out_ends_its_token() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        let (_, first) = pair_with(&app, by_password()).await;
        let (_, second) = pair_with(&app, by_password()).await;
        let first_token = first["token"].as_str().unwrap();
        let id = first["device"]["id"].as_i64().unwrap();
        let (status, _) = send(
            &app,
            request(
                "DELETE",
                &format!("/api/v1/me/devices/{id}"),
                Some(&owner),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = send(
            &app,
            request("GET", "/api/v1/me", Some(first_token), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let second_token = second["token"].as_str().unwrap();
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/auth/logout",
                Some(second_token),
                json!(null),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, list) = send(
            &app,
            request("GET", "/api/v1/me/devices", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(list["devices"], json!([]), "signing out removes the device");
    }

    #[tokio::test]
    async fn second_factor_applies_and_deleting_the_account_removes_devices() {
        let (_dir, state) = state();
        let app = crate::server::router(state.clone());
        let owner = owner_token(&app).await;
        // A guest pairs and deletes the own account from the app (R54).
        let (status, invite) = send(
            &app,
            request(
                "POST",
                "/api/v1/invitations",
                Some(&owner),
                json!({"template": "watch_only"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let token = invite["token"].as_str().unwrap();
        let (status, _) = send(
            &app,
            request(
                "POST",
                &format!("/api/v1/invitations/{token}/accept"),
                None,
                json!({"name": "Uschi", "password": "uschi1234"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let guest = json!({"device_name": "iPad", "platform": "ipados", "name": "Uschi", "password": "uschi1234"});
        let (_, paired) = pair_with(&app, guest).await;
        let device_token = paired["token"].as_str().unwrap();
        let (status, _) = send(
            &app,
            request("DELETE", "/api/v1/me", Some(device_token), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let left: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM device", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(left, 0);

        // With a second factor the app must send the code like the web sign-in.
        let (status, _) = send(
            &app,
            request("POST", "/api/v1/me/totp/setup", Some(&owner), json!(null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let pending = state
            .with_store(|s| s.totp_state(1))
            .unwrap()
            .unwrap()
            .pending
            .unwrap();
        let code = format!(
            "{:06}",
            symmedia_domain::totp::code_at(
                &pending,
                symmedia_domain::totp::step_at(auth::now()),
                symmedia_domain::totp::DIGITS
            )
        );
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/me/totp/confirm",
                Some(&owner),
                json!({"code": code}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, body) = pair_with(&app, by_password()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "second_factor_required");
    }
}
